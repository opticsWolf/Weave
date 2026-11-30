# Weave: Rust core and GPUI migration review

**Reviewed:** `c48a93d` (`dev_gui`), 2026-11-16  
**Scope:** `weave-core`, the Python bridge, the Qt canvas on the Rust engine, the GPUI front end, the node/declaration model, and packaging.  
**Question answered:** how close is Weave to a Rust core and a Rust GUI; can Python nodes keep running; how many nodes need reimplementation; and what is already GUI-neutral.

> **Partly superseded (2026-11-19) by [`RUST_APP_PLAN.md`](RUST_APP_PLAN.md).** The custom-widget gap in §6.2 and §7.2 is mostly closed by Lace-gpui 0.0.3 (`ItemView` tree/table/list) and gpui-component 0.8.1 (editor, diff, markdown, plot). The order in §9 is replaced by the plan's M0–M9: Rust is the host, and Python nodes run as workers on a bundled runtime instead of from a Python server. Weave's GPUI shell now pins `lace-gpui` `v0.0.3`, not `964b024`.

---

## Executive summary

Weave is well past the prototype stage. The Rust engine, document model, undo history, bindings, control API and a usable GPUI shell all exist and are tested. The remaining work is not primarily engine design. It is **rollout, node coverage and GPUI parity**.

The important distinction is that “fully switch” means three different things:

| Goal | Status | Real remaining work |
|---|---|---|
| **Rust engine under the current Python/Qt app** | Mechanism is essentially complete, but opt-in | Build/ship `weave_rs`, flip `WEAVE_RUST_CANVAS`/`WEAVE_RUST_UNDO`, benchmark and package |
| **Rust GPUI front end, Python still underneath** | A real, usable editor already | File lifecycle, custom widgets, group dialog, ghost bodies, final canvas polish |
| **Rust-only app, no Python and no Qt** | Engine ready; node ecosystem sparse | Convert/declare nodes, package Python workers, or port nodes to Rust/WASM; embedded Python is not implemented |

The engine is **not** the bottleneck now. The bottleneck is the node library: only 13 of 128 registered classes are declarative today. A V6 class can already be probed into a declaration, but its `compute` and custom widgets still belong to Qt.

In one sentence:

> The core switch is mostly a rollout problem, the GUI switch is a parity problem, and the Python-free switch is a node-porting problem.

---

## 1. Evidence snapshot

| Measure | Current tree |
|---|---|
| Rust core (`weave-core`) | ~11.3k lines, ~132 tests |
| Toolkit-free view (`weave-view`) | ~7.4k lines, ~50 tests |
| GPUI shell (`weave-gpui`, including tests) | ~6.9k lines, ~11 shell tests |
| Rust test functions in the `rust/` tree | ~298 |
| Python test functions in `tests/` | ~1,472 |
| Registered node classes in the state manifest | 128 |
| Declarative `NodeDef` nodes | 13 (six static, seven dynamic) |
| Silk classes in the manifest | 40 |
| Core native Rust kernels | 4 (`constant`, `busy` demo, `arithmetic`, `unary`) plus optional `veil.solve` |
| Python files importing PySide6 (non-Silk) | ~159 of 266 files, ~66.6k of ~85.8k lines |

The Qt dominance is still visible: roughly two thirds of the Python package imports PySide6.

### Verification note

This is a static review of the current tree plus targeted checks, not a full test run:

- Rust test counts are counts of test functions in source, not a recorded pass/fail run.
- Python test counts are counts of `def test_` functions in `tests/`.
- `weave_rs` is not installed in this checkout's `.venv`, and there are no built wheels under `rust/target/wheels/`, so the Rust canvas paths cannot be exercised here without building the extension first.
- `pytest` is not installed in this checkout's `.venv`, so the Python suite was not run for this review.
- A prebuilt `rust/apps/weave-gpui/target/release/weave-gpui.exe` exists and was checked with `--help`; no windowed session was run.

The architectural conclusions come from the code in the referenced modules and from the project's own recorded results in `RUST_CORE_DRAFT.md` and `RUST_UNTANGLE_PLAN.md`.

---

## 2. What is already implemented

### 2.1 Rust engine: graph, evaluation, state, errors

`weave-core` is a genuine standalone engine with no Python or GUI dependency:

- [`rust/crates/weave-core/src/engine.rs`](../rust/crates/weave-core/src/engine.rs) — nodes, wires, parameters, dirty propagation, lazy pull, jobs, events, parallel evaluation.
- [`rust/crates/weave-core/src/node.rs`](../rust/crates/weave-core/src/node.rs) — `NodeSpec` (ports/parameters), `Kernel` (`compute`), `Hooks` (`Action`, `on_finished`, dynamic shape), `NodeState`, `Role`.
- [`rust/crates/weave-core/src/topo.rs`](../rust/crates/weave-core/src/topo.rs) — closure, topological order, pull planning.
- [`rust/crates/weave-core/src/serial.rs`](../rust/crates/weave-core/src/serial.rs) — `weave-headless-1.0` graph files.
- [`rust/crates/weave-core/src/kernels/`](../rust/crates/weave-core/src/kernels/) — native kernels and catalog.

The engine fixes real problems in the Python engine, including the deep-lazy-pull recursion bug documented in [`RUST_CORE_DRAFT.md`](RUST_CORE_DRAFT.md).

### 2.2 Document, history, bindings and fence

The things that make an editor shareable by multiple front ends are in the core:

- [`rust/crates/weave-core/src/document.rs`](../rust/crates/weave-core/src/document.rs) — edits as operations with inverses, by stable uid.
- [`rust/crates/weave-core/src/history.rs`](../rust/crates/weave-core/src/history.rs) — macro closing, merge windows, restore settling, revision and clean mark.
- [`rust/crates/weave-core/src/fence.rs`](../rust/crates/weave-core/src/fence.rs) — evaluation tokens that release on drop.
- `bindings` — surfaces, host-recorded writes, display/stream fan-out.

The canvas already has a Rust-backed undo manager and document path:

- [`weave/canvas/rust_undo_manager.py`](../weave/canvas/rust_undo_manager.py)
- [`weave/canvas/rust_bindings.py`](../weave/canvas/rust_bindings.py)
- [`weave/engine/rust_document.py`](../weave/engine/rust_document.py)

This is covered in detail in [`RUST_UNTANGLE_PLAN.md`](RUST_UNTANGLE_PLAN.md), especially R3–R5d, C1 and C2.

### 2.3 Python bridge

[`rust/crates/weave-py`](../rust/crates/weave-py) builds `weave_rs`.

- [`rust/crates/weave-py/src/lib.rs`](../rust/crates/weave-py/src/lib.rs) exposes `Engine`, `Job`, `History`, `Document`, `Bindings`, `ComputeContext`, `NodeUI`, `run_kernel`, and the Python-kernel bridge.
- `PyKernel` implements the Rust `Kernel` trait by calling a Python object’s `compute(inputs, ctx)`.
- [`weave/engine/rust_backend.py`](../weave/engine/rust_backend.py) provides `RustGraph`, `RustNode`, and the definition-to-engine recipe.
- [`weave/engine/rust_document.py`](../weave/engine/rust_document.py) provides `RustDocument`, `RustBindings`, and `Surface`.

Values are native where Rust must read them (`None`, `bool`, `int`, `float`, `str`) and opaque otherwise. Lists, dicts, NumPy arrays and arbitrary Python objects can travel between Python nodes as the same object, without copying. Native kernels can convert them on demand.

### 2.4 The canvas on the Rust engine

The integration exists but is **opt-in**:

- [`weave/canvas/rust_canvas.py`](../weave/canvas/rust_canvas.py) — `CanvasEngine` links canvas nodes to engine nodes.
- [`weave/canvas/core.py`](../weave/canvas/core.py) — constructs `CanvasEngine` when the flag is set.
- `WEAVE_RUST_CANVAS` defaults to `0` in [`weave/canvas/rust_canvas.py`](../weave/canvas/rust_canvas.py).
- `WEAVE_RUST_UNDO` defaults to `0` in [`weave/canvas/undo_manager.py`](../weave/canvas/undo_manager.py).

With both flags on, evaluations are engine jobs, caches and dataflow flags live in the engine, and undo goes through the document history. The working demo is [`weave_gui_rust_example_app.py`](../weave_gui_rust_example_app.py).

The docs claim the canvas and undo suites are at parity with the flags on. The Rust-core acceptance is recorded in [`RUST_UNTANGLE_PLAN.md`](RUST_UNTANGLE_PLAN.md).

### 2.5 Control API and plugin host

- [`rust/crates/weave-control`](../rust/crates/weave-control) — JSON-RPC-style control API, TCP/stdio, MCP adapter, document ops, `graph.kinds`, `node.form`, `node.timing`, `session.save/load`.
- [`rust/crates/weave-plugin`](../rust/crates/weave-plugin) and [`rust/crates/weave-provider`](../rust/crates/weave-provider) — plugin manifests, capabilities, grants, namespaces, WASM/library/process providers, hot reload.
- [`rust/crates/weave-contracts`](../rust/crates/weave-contracts) — frozen contract revisions.
- [`weave/control`](../weave/control) — Python hosts and clients.

This is what lets a GPUI window, a Qt canvas, an agent harness and a headless server all edit the same graph through the same undoable operations.

### 2.6 GPUI front end

[`rust/apps/weave-gpui`](../rust/apps/weave-gpui) is a real shell over [`weave-view`](../rust/crates/weave-view), not a mock:

- [`rust/apps/weave-gpui/src/main.rs`](../rust/apps/weave-gpui/src/main.rs) — `--connect`, `--session`, `--theme`, `--plugins`.
- [`rust/apps/weave-gpui/src/lib.rs`](../rust/apps/weave-gpui/src/lib.rs) — window, canvas painting, node chrome, forms, inspector, forms for standard controls.
- [`rust/apps/weave-gpui/src/menu.rs`](../rust/apps/weave-gpui/src/menu.rs) — background/node/port/wire menus, searchable catalog, themes, panels, layouts.
- [`rust/apps/weave-gpui/src/dock.rs`](../rust/apps/weave-gpui/src/dock.rs) — inspectors and mirrors on the kit dock.
- [`rust/apps/weave-gpui/src/map.rs`](../rust/apps/weave-gpui/src/map.rs) — minimap.
- [`rust/crates/weave-view/src/actions.rs`](../rust/crates/weave-view/src/actions.rs) — stable command ids and key bindings.
- [`rust/crates/weave-view/src/canvas.rs`](../rust/crates/weave-view/src/canvas.rs) — gestures, wire pick-up, snapping, selection, copy/paste.
- [`rust/crates/weave-view/src/form.rs`](../rust/crates/weave-view/src/form.rs) — toolkit-free forms from declaration rows.

Recent commits after the P9 survey added keybindings, context menus, a searchable catalog, minimap, themes, panels, layouts, resize/rename, pulse and state tints. Some rows in [`P9_GPUI_PARITY_SURVEY.md`](P9_GPUI_PARITY_SURVEY.md) are therefore historical rather than current.

### 2.7 Node model, declarations and SDKs

- [`weave/spec/definition.py`](../weave/spec/definition.py) — `NodeDef`, `ComputeContext`, `Execution`.
- [`weave/spec/fields.py`](../weave/spec/fields.py) — `Input`, `Output`, `Float`, `Int`, `Bool`, `Choice`, `Text`, `Display`, `Progress`, `Action`, separators and headings.
- [`weave/spec/declaration.py`](../weave/spec/declaration.py) — `weave-declaration-1`, `declare`, `control_schema`, `probe`, `form_schema`, `lint`.
- [`weave/widgetcore/spec_render.py`](../weave/widgetcore/spec_render.py) — the Qt renderer. Its docstring says it is the only module that knows which Qt widget stands for which control kind.
- [`rust/crates/weave-view/src/form.rs`](../rust/crates/weave-view/src/form.rs) — the non-Qt renderer built from the same rows.
- [`weave/sdk`](../weave/sdk) — Python `@node`/`NodeDef` authoring, worker protocol, component build, Rust scaffold.
- [`rust/sdk/weave-node`](../rust/sdk/weave-node) — Rust guest SDK: one `#[derive(Node)]` struct, exported to native library, WASM, child process, or compiled-in.
- [`weave_lint/node_state_manifest.json`](../weave_lint/node_state_manifest.json) — the recorded declarations/signatures for the node set.

This is the most important achievement for a GUI-neutral node model. A node’s ports, controls, defaults, ranges, visibility rules and metadata can be read as data by the core, the palette, the linter, an agent and any renderer.

---

## 3. How far along is the switch?

### 3.1 Rust engine under the current app: mechanism done, rollout not

The engine, document, history, bindings and canvas integration exist. The flags are the remaining product decision:

```text
WEAVE_RUST_CANVAS=1
WEAVE_RUST_UNDO=1
```

Both default to off. A fresh checkout without `weave_rs` runs pure Python; if a flag is set but the extension is missing, the canvas warns and falls back. In this checkout, `.venv` does not contain `weave_rs`, and there is no wheel in `rust/target/wheels/`, so the Rust paths are not the default experience yet.

The extension is built with:

```bash
cd rust/crates/weave-py
maturin build --release
pip install ../../target/wheels/weave_rs-*.whl
```

**Assessment:** the mechanism is essentially complete; the product rollout is not. This is the shortest path to a Rust core, because it does not require any node rewrite.

### 3.2 Rust GPUI over Python: usable today, with gaps

GPUI can run in two ways:

- **Remote:** `weave-gpui --connect HOST:PORT` talks to a Python Weave serving the control API. The Python side can be a headless document or a Qt canvas.
- **Local:** without `--connect`, it starts `Local::native()` and opens a native document in the Rust process.

The local default is important: [`rust/crates/weave-view/src/client.rs`](../rust/crates/weave-view/src/client.rs) builds `NativeSession::with_catalog()`, whose catalog is the four core kernels. Without `--plugins`, a local GPUI window has a very small node palette. To see the real node library, either connect to a Python host or build with `--features plugins` and load plugin sets.

In the existing code, the full legacy library is available over the control API only from a **live Qt canvas**. A headless Python document registers only `NodeDef` definitions:

- [`weave/control/__init__.py`](../weave/control/__init__.py) `headless_document` registers classes with a `node_definition` or `NodeDef` subclass.
- The Qt canvas path, as used by [`weave_gui_rust_example_app.py`](../weave_gui_rust_example_app.py), runs the full V6 node set and serves it over the API.

So:

```text
GPUI + headless Python document  -> declarative nodes + native/plugin kinds
GPUI + live Qt canvas            -> the full legacy Qt node library
GPUI + Rust-only + plugins       -> native/WASM/process component kinds
```

**Assessment:** GPUI is usable today as a second front end over a Python/Qt document. It is not yet a drop-in replacement for the Qt application.

### 3.3 Rust-only GPUI: engine ready, ecosystem sparse

A Rust-only Weave has no in-process Python. It can still load:

- native Rust libraries,
- WASM components,
- child-process components, including Python `.py` workers.

The Rust-only plugin host is [`rust/crates/weave-control/src/native_plugins.rs`](../rust/crates/weave-control/src/native_plugins.rs). It explicitly refuses `provider = "python"` components because those are the Python host’s. It accepts `process`, `native` and, with the feature, `wasm`.

**Assessment:** the engine is ready; the node ecosystem is not. A Rust-only app today is viable for a graph built from native kernels and packaged plugin sets, not for the existing 100+ Qt node classes.

---

## 4. Python on the Rust core

### 4.1 Python-hosted Rust core: works today

This is the current, working path:

```text
Python process
  └─ weave_rs.Engine / Document
       └─ PyKernel.compute(inputs, ctx)
            └─ Python NodeDef or V6 compute
```

`PyKernel` in [`rust/crates/weave-py/src/lib.rs`](../rust/crates/weave-py/src/lib.rs) implements the Rust `Kernel` trait by calling Python. The bridge in [`weave/engine/rust_backend.py`](../weave/engine/rust_backend.py) builds the node’s declaration, kernel, ports, parameters and dynamic structure.

Consequences:

- Existing `NodeDef` nodes work under the Rust engine.
- Existing V6 canvas nodes work through the canvas engine.
- NumPy arrays, dicts, lists and arbitrary objects pass through as opaque values, preserving identity.
- A native kernel may convert an opaque value to native data on demand.

This is why “do I need to rewrite all nodes?” is **no** if you keep Python as the host.

### 4.2 Rust-only, Python out-of-process: works

A Rust-only host can start Python node files as child processes. An artefact whose path ends in `.py` is treated as a Python node file:

- [`rust/crates/weave-provider/src/process.rs`](../rust/crates/weave-provider/src/process.rs) starts `python -m weave.sdk.worker FILE`.
- [`weave/sdk/worker.py`](../weave/sdk/worker.py) speaks the `weave-node 1.1` process binding.
- Arrays cross through shared memory; each compute gets a fresh node instance with saved state restored.
- A crash takes down the worker, not Weave.
- A reload restarts the worker on the current file.

This supports NumPy, SciPy, Polars or any C extension the worker interpreter can import. The interpreter is `$WEAVE_PYTHON` in Rust-only mode, else `python3`; the worker needs the `weave` package importable.

The manifest shape is a normal plugin set:

```toml
[[component]]
id = "my.nodes"
provider = "process"
path = "nodes/nodes.py"
contract = "weave-node 1.1"
```

The node file must expose `@node` functions or `NodeDef` subclasses. The worker does not discover legacy V6 Qt classes.

### 4.3 Rust-only, Python in-process: not implemented

There is no embedded CPython in a standalone Rust Weave. The core has no pyo3 dependency; `weave-py` is a Python extension module, not an embedding layer.

The target architecture in [`RUST_UNTANGLE_PLAN.md`](RUST_UNTANGLE_PLAN.md) mentions an embedded interpreter as a possibility, but the current code does not implement it. If a single Rust process must import arbitrary Python modules directly, that is a new embedding crate and a new lifecycle/state design.

### 4.4 Practical rule

| What you want | What works now |
|---|---|
| Python app, Rust engine | Yes: `weave_rs`, `RustGraph`, `RustDocument`, `WEAVE_RUST_CANVAS=1` |
| Rust GUI, Python node library | Yes: GPUI over a Python/Qt canvas’s control API |
| Rust GUI, headless Python definitions | Yes for declarative nodes; V6 nodes need a Qt canvas |
| Rust-only, Python compute | Yes, through `process` components and `weave.sdk.worker` |
| Rust-only, arbitrary Python imported in-process | No, not implemented |
| Rust-only, existing Qt node classes | No; they must be converted, wrapped or kept under Qt |

---

## 5. Do you need to reimplement all nodes?

No. The decision is about **where each node runs**, not about rewriting the entire library.

### 5.1 Current coverage

From the declaration manifest and the tree:

- **13** nodes are fully declarative (`NodeDef` / generated hosts). The docs describe them as six static and seven dynamic.
- **128** classes are registered in the state manifest.
- **40** of those are Silk classes.
- The remaining **~115** are hand-written or probed legacy classes.

Examples of declarative nodes:

- [`weave/library/python_math.py`](../weave/library/python_math.py)
- [`weave/library/advanced_paths.py`](../weave/library/advanced_paths.py)
- [`weave/library/countdown_timer.py`](../weave/library/countdown_timer.py)
- [`weave/library/type_adapter.py`](../weave/library/type_adapter.py)
- [`weave/library/multi_output.py`](../weave/library/multi_output.py)
- [`weave/plugins/numpy/nodes/arithmetic.py`](../weave/plugins/numpy/nodes/arithmetic.py)
- [`weave/plugins/numpy/nodes/range.py`](../weave/plugins/numpy/nodes/range.py)
- [`weave/plugins/numpy/nodes/slicer.py`](../weave/plugins/numpy/nodes/slicer.py)

Most other nodes still subclass `ActiveNode`, `ManualNode`, `ThreadedNode`, `ThreadedManualNode`, or a CompositeValueWidget/WidgetCore-driven class. Their logic and their Qt form are coupled.

### 5.2 What a node conversion actually means

There are four separate concerns:

1. **Declaration** — ports, controls, defaults, roles, execution mode, dynamic structure.
2. **Compute** — the pure logic in `compute(inputs, ctx)`.
3. **Presentation** — how a control is drawn and edited.
4. **Session/state** — what the node saves and restores.

The declaration and session layers are already language-neutral. The compute layer is neutral for `NodeDef`/`@node`, and can remain Python in a worker. The presentation layer is the hard part.

A legacy V6 class can already be probed into a declaration (`probe` in [`weave/spec/declaration.py`](../weave/spec/declaration.py)). That means a GPUI palette and form can be generated for it. But:

- its `compute` still lives on a `QGraphicsObject`;
- its custom widgets appear as `Widget::Opaque` in the GPUI form;
- its `ui` hooks and Qt-specific state still need a non-Qt host.

So the conversion is usually:

```text
V6 class
  -> NodeDef with ports/controls
  -> compute() kept (possibly unchanged)
  -> standard controls rendered by spec_render or weave-view::Form
  -> custom widgets replaced by a new control kind or a dedicated view
```

The conversion recipe is documented in [`DECLARATIVE_NODES.md`](DECLARATIVE_NODES.md).

### 5.3 What must be reimplemented for a Python-free Weave

If the goal is “no Python process at all”, then every node must be one of:

- a native Rust kernel,
- a WASM component,
- a Rust process component,
- compiled into the host.

A Python worker still requires a Python runtime on the machine, even though Weave itself is Rust.

In that model:

- **Compute** can often be preserved by moving it into `@node`/`NodeDef` and running it as a worker.
- **Hot nodes** can later move to Rust via `rust_kernel = "..."` or `#[derive(Node)]`.
- **Qt-specific nodes** need the most work: tables, plots, code editors, markdown, file trees and other custom widgets need GPUI controls.

This is why the practical recommendation is not “rewrite all nodes”. It is:

1. keep legacy nodes under Python for now;
2. convert the nodes that must appear in GPUI;
3. move only the hot or Python-free-critical kernels to Rust.

---

## 6. What is already GUI-neutral?

### 6.1 The layers that exist

The node model is deliberately split:

| Layer | Python | Rust |
|---|---|---|
| Declaration | `NodeDef`, `weave-declaration-1` | `NodeSpec`, `Declaration` |
| Compute | `compute(inputs, ctx)` | `Kernel::compute` |
| Main-thread hooks | `NodeUI`, `Action`, `on_finished` | `Hooks`, `Ui` |
| Dynamic shape | `facts()` / `structure()` | `Hooks::facts` / `Hooks::shape` |
| Form | `spec_render.py` from rows | `weave-view/src/form.rs` from rows |
| Edits/undo | `RustDocument` | `Document`, `History` |
| Remote access | control API | `weave-control` |

The Rust `NodeSpec` and `Kernel` are in [`rust/crates/weave-core/src/node.rs`](../rust/crates/weave-core/src/node.rs). The declaration format is described at the top of [`weave/spec/declaration.py`](../weave/spec/declaration.py).

Both form renderers consume the same control schema. The Qt renderer is [`weave/widgetcore/spec_render.py`](../weave/widgetcore/spec_render.py); the toolkit-free renderer is [`rust/crates/weave-view/src/form.rs`](../rust/crates/weave-view/src/form.rs). The latter explicitly handles the standard control kinds and maps anything unknown to `Widget::Opaque`.

### 6.2 What “GUI-neutral” covers today

Standard controls are covered:

- float,
- int,
- bool,
- choice,
- text,
- display,
- progress,
- action,
- separator,
- heading,
- dynamic placeholder.

That covers the declarative nodes and many probed legacy controls. It does **not** cover custom widgets.

The manifest tracks 25 custom widget classes. Common examples in the legacy library:

- table views (`NumpyTableViewNode`, `PolarsTableViewNode`),
- plots (`PyQtPlotNode`),
- code editors and diffs (`CodeEditInputNode`, `CodeDiffNode`),
- markdown editors/viewers,
- file/folder selectors and trees,
- custom status badges and button galleries.

In GPUI these become opaque placeholders, not editable widgets. This is the single biggest GUI-neutrality gap.

### 6.3 What is already proven

The architecture is not theoretical:

- Qt renders a form from rows.
- GPUI renders a form from the same rows.
- `weave-view` is toolkit-free and has tests for gestures, forms, culling, routing, copy/paste, panels and layouts.
- The control API exposes `node.form` for a declaration’s rows.
- The Rust document and history are used by the Qt canvas behind flags and by the control API.
- The GPUI shell has tests for drawing, editing, wire creation, catalog placement, forms, panels and remote sessions.

The limitation is coverage, not architecture.

---

## 7. GPUI parity: what works and what is still missing

### 7.1 Working today

- Canvas painting, pan/zoom, fit/reset, culling.
- Node drag, resize, rename, minimize.
- Wire drag, snap, detach, shake-to-disconnect.
- Bezier, straight, angular and routed wire styles.
- Grid types and snapping.
- Copy/paste/duplicate/delete/select-all/group/ungroup.
- Searchable node catalog and wire-drop catalog.
- Background, node, port and wire context menus.
- Keybindings from stable action ids.
- Minimap with corners, pin, lens and click-to-pan.
- Themes, theme files, header colours.
- Dock panels, inspectors, mirrors, layouts.
- Standard-control node forms.
- Plugin kinds, unreviewed badges, reloads.
- Computing pulse, state tints, header icons.

### 7.2 Missing or incomplete

| Area | Status | Why it matters |
|---|---|---|
| File lifecycle | Missing | No New/Open/Save/Save As/Recent UI; `--session` only loads |
| Custom widgets | Missing/partial | Tables, plots, code editors, markdown, file trees become `Widget::Opaque` |
| Group configuration | Partial | Group/ungroup exist; no Configure Group dialog or full group gestures |
| Ghost node body | Partial | Dangling wires are handled; ghost/placeholder bodies are not |
| Widget-specific context menus | Missing | Qt nodes can have per-widget menus |
| Some node chrome | Partial | Summary ports when minimized, node tooltips, some badges |
| Plugin management UI | Partial | CLI/API first; no full in-window plugin manager |
| File-level panels/layout persistence | Partial | Layouts live in GPUI settings, not the graph file, and are not undoable |

### 7.3 The headless-server limitation

This is easy to miss:

- `python -m weave.control serve --bundled` loads Weave’s suites, but [`headless_document`](../weave/control/__init__.py) registers only `NodeDef` definitions.
- It does not run V6 Qt nodes.
- Therefore a headless Python server + GPUI gives you the declarative/native/plugin node set, not the legacy Qt library.
- To use the legacy library with GPUI today, connect GPUI to a **live Qt canvas** serving the control API, as in [`weave_gui_rust_example_app.py`](../weave_gui_rust_example_app.py).

This is the difference between “GPUI can show my graph” and “GPUI can show my whole node library”.

---

## 8. Performance and risk notes

### 8.1 The Rust engine does not automatically make Python nodes faster

The headless benchmarks in [`RUST_CORE_DRAFT.md`](RUST_CORE_DRAFT.md) show:

| Workload | Python engine | Rust engine, Python compute | Rust engine, native kernel |
|---|---|---|---|
| 2,000-node arithmetic chain | ~35 ms | ~8 ms | ~4.4 ms |
| Dirty propagation through 2,000 nodes | ~2.7 ms | — | ~0.23 ms |

Those are headless batch numbers. Interactive canvas numbers are different: the engine adds per-node gather/job/flag overhead. The profiling in [`RUST_UNTANGLE_PLAN.md`](RUST_UNTANGLE_PLAN.md) measured roughly:

| Path | Pull before | Pull after | Edit cascade before | Edit cascade after |
|---|---|---|---|---|
| Python canvas | 29.6 µs/node | 27.5 | 65.9 | 56.5 |
| Rust canvas | 67.1 | 39.3 | 92.9 | 70.9 |

So switching the Python canvas to the Rust engine is currently an **architectural** win, not a raw interactive speed win. The large performance gains come from native kernels, not from moving Python compute under the Rust scheduler.

### 8.2 The extension is optional

`weave_rs` is imported defensively throughout `weave.engine` and `weave.canvas`. Without it, the app runs pure Python and the Rust tests skip. That is good for development, but it means “Rust core” is not the default user experience until the wheel is built, installed and shipped.

In this checkout:

- `weave_rs` is not installed in `.venv`;
- there is no `rust/target/wheels` directory;
- `weave-gpui` is excluded from the root Cargo workspace and is its own workspace under `rust/apps/weave-gpui`.

### 8.3 Documentation drift

[`P9_GPUI_PARITY_SURVEY.md`](P9_GPUI_PARITY_SURVEY.md) is a planning document from before several GPUI commits. For example, it lists “no key bindings yet”, but [`rust/crates/weave-view/src/actions.rs`](../rust/crates/weave-view/src/actions.rs) and `bind_keys` now exist. Treat its “no/part” table as historical; verify against the current shell before using it as a task list.

The most current implementation references are the code and the later sections of [`RUST_UNTANGLE_PLAN.md`](RUST_UNTANGLE_PLAN.md).

### 8.4 GPUI is still pre-1.0

GPUI Kit 0.8 wraps GPUI as `gpui-pre` 0.3.9. That is a moving target. The shell is on edition 2024 and has a separate build because GPUI Kit needs system libraries the core crates do not. This is a packaging and maintenance risk independent of Weave’s own code.

---

## 9. Recommended order

### Phase 1: prove the Rust GUI with the existing node library

- Run [`weave_gui_rust_example_app.py`](../weave_gui_rust_example_app.py), which serves the control API from a live Qt canvas with plugins.
- Connect `weave-gpui --connect 127.0.0.1:PORT`.
- Use this to decide which GPUI gaps matter in practice.
- No node rewrites, no engine changes.

### Phase 2: make the Rust canvas the default in the Python app

- Build and ship the `weave_rs` wheel.
- Turn `WEAVE_RUST_CANVAS` and `WEAVE_RUST_UNDO` on by default.
- Keep the Python-engine fallback for a transition period.
- Expect parity, not a large speed-up, for Python-compute nodes.

### Phase 3: convert nodes by demand

- Convert the nodes you need in GPUI first.
- Use `NodeDef`/`@node`, `weave lint`, and `weave.sdk`.
- Keep `compute` Python; move only the UI declaration.
- Add GPUI control types for tables, plots, code, markdown and file trees before promising a full replacement.
- Use `probe` for legacy classes to get a declaration quickly, then split logic from presentation.

### Phase 4: use Python workers as the Rust-only bridge

- Package existing Python node modules as `process` components.
- Use `weave.sdk.worker` for crash isolation and hot reload.
- Keep a Python runtime available where those nodes are used.
- Do not attempt to load `provider = "python"` sets in a Rust-only host.

### Phase 5: port only hot kernels to Rust

- Use `rust_kernel` for an existing `NodeDef`, or the `#[derive(Node)]` SDK for a new kind.
- The current core has four native kernels; the native path is not a prerequisite for most nodes.
- Port the nodes where the benchmark justifies it, not the whole library.

### Phase 6: decide on embedded Python separately

If a single Rust process must import arbitrary Python modules directly, treat that as a new project:

- embed CPython with pyo3,
- define the GIL/threading policy,
- decide how Python state crosses the engine,
- handle reload and shutdown.

The current architecture deliberately avoids this by using out-of-process workers.

---

## 10. Bottom line

- **Rust core:** largely done and well tested. The engine, document, history, bindings, control API and plugin host are real.
- **Rust GUI:** GPUI is a capable editor already, but not yet a full replacement for the Qt app. It is usable today over a Python/Qt control-API server.
- **Python support:** yes in both directions that matter — in-process when Python hosts the Rust engine, out-of-process as workers when Rust hosts. No embedded CPython.
- **Node rewrite:** not all. Keep legacy nodes under Python, convert the ones that must be GUI-neutral, and port only hot kernels to Rust.
- **GUI-neutral node model:** the abstraction and both renderers exist; only standard controls are covered. Custom widgets are the real remaining work.

The shortest path to a Rust core is to finish the rollout, not to rewrite nodes. The shortest path to a Rust GUI is to connect GPUI to the existing Python/Qt document and close the custom-widget gap. The shortest path to a Python-free Weave is to convert node packages to workers/native kernels incrementally, starting with the nodes that matter.

---

## Appendix: primary references

### Rust

- [`rust/crates/weave-core/src/engine.rs`](../rust/crates/weave-core/src/engine.rs)
- [`rust/crates/weave-core/src/node.rs`](../rust/crates/weave-core/src/node.rs)
- [`rust/crates/weave-core/src/document.rs`](../rust/crates/weave-core/src/document.rs)
- [`rust/crates/weave-core/src/history.rs`](../rust/crates/weave-core/src/history.rs)
- [`rust/crates/weave-core/src/fence.rs`](../rust/crates/weave-core/src/fence.rs)
- [`rust/crates/weave-core/src/serial.rs`](../rust/crates/weave-core/src/serial.rs)
- [`rust/crates/weave-core/src/kernels/`](../rust/crates/weave-core/src/kernels/)
- [`rust/crates/weave-py/src/lib.rs`](../rust/crates/weave-py/src/lib.rs)
- [`rust/crates/weave-control/src/native.rs`](../rust/crates/weave-control/src/native.rs)
- [`rust/crates/weave-control/src/native_plugins.rs`](../rust/crates/weave-control/src/native_plugins.rs)
- [`rust/crates/weave-control/src/methods.rs`](../rust/crates/weave-control/src/methods.rs)
- [`rust/crates/weave-provider/src/process.rs`](../rust/crates/weave-provider/src/process.rs)
- [`rust/crates/weave-view/src/form.rs`](../rust/crates/weave-view/src/form.rs)
- [`rust/crates/weave-view/src/actions.rs`](../rust/crates/weave-view/src/actions.rs)
- [`rust/crates/weave-view/src/canvas.rs`](../rust/crates/weave-view/src/canvas.rs)
- [`rust/apps/weave-gpui/src/main.rs`](../rust/apps/weave-gpui/src/main.rs)
- [`rust/apps/weave-gpui/src/lib.rs`](../rust/apps/weave-gpui/src/lib.rs)
- [`rust/apps/weave-gpui/src/menu.rs`](../rust/apps/weave-gpui/src/menu.rs)

### Python

- [`weave/spec/definition.py`](../weave/spec/definition.py)
- [`weave/spec/fields.py`](../weave/spec/fields.py)
- [`weave/spec/declaration.py`](../weave/spec/declaration.py)
- [`weave/spec/structure.py`](../weave/spec/structure.py)
- [`weave/widgetcore/spec_render.py`](../weave/widgetcore/spec_render.py)
- [`weave/node/spec_host.py`](../weave/node/spec_host.py)
- [`weave/engine/rust_backend.py`](../weave/engine/rust_backend.py)
- [`weave/engine/rust_document.py`](../weave/engine/rust_document.py)
- [`weave/canvas/rust_canvas.py`](../weave/canvas/rust_canvas.py)
- [`weave/canvas/rust_undo_manager.py`](../weave/canvas/rust_undo_manager.py)
- [`weave/canvas/rust_bindings.py`](../weave/canvas/rust_bindings.py)
- [`weave/control/__init__.py`](../weave/control/__init__.py)
- [`weave/control/__main__.py`](../weave/control/__main__.py)
- [`weave/plugin/__init__.py`](../weave/plugin/__init__.py)
- [`weave/sdk/worker.py`](../weave/sdk/worker.py)
- [`weave/sdk/rust.py`](../weave/sdk/rust.py)
- [`weave_gui_rust_example_app.py`](../weave_gui_rust_example_app.py)
- [`weave_lint/node_state_manifest.json`](../weave_lint/node_state_manifest.json)

### Documentation

- [`RUST_CORE_DRAFT.md`](RUST_CORE_DRAFT.md) — original engine draft, parity results and benchmarks.
- [`RUST_UNTANGLE_PLAN.md`](RUST_UNTANGLE_PLAN.md) — R3–R5, C1/C2, P1–P9, plugin architecture and the detailed migration history.
- [`DECLARATIVE_NODES.md`](DECLARATIVE_NODES.md) — `NodeDef`, controls, dynamic structure and the conversion recipe.
- [`PYTHON_SDK.md`](PYTHON_SDK.md) — Python `@node`, workers, WASM limits and Rust scaffolding.
- [`P9_GPUI_KIT_AND_NODE_GRAPHS.md`](P9_GPUI_KIT_AND_NODE_GRAPHS.md) — GPUI Kit, GPUI Fast and the three node-editor surveys.
- [`P9_GPUI_PARITY_SURVEY.md`](P9_GPUI_PARITY_SURVEY.md) — Qt-vs-GPUI feature survey; useful as history, but some rows predate recent GPUI work.
- [`PLUGIN_STRUCTURE_PLAN.md`](PLUGIN_STRUCTURE_PLAN.md) — plugin packaging and suites.
- [`WEAVE_LINTER_RULEBOOK.md`](WEAVE_LINTER_RULEBOOK.md) — declaration and code lint rules.

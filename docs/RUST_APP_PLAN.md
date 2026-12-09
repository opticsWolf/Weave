# Weave as a Rust app: the plan

> **Status Note (2026-11-25):** Superseded as the active execution roadmap by [`RUST_MASTER_PLAN.md`](RUST_MASTER_PLAN.md), which locks in the **100% Clean-Slate Rust Weave + Rust Silk** architecture (retiring PySide6/Python from core Weave and Silk, unifying the Cargo workspace, porting `weave-stdlib`/`weave-numpy`/`weave-polars` natively to Rust, and consuming Rust Silk from `opticsWolf/Silk` via tagged git dependencies). This document remains the design reference for milestones `M0`–`M9` (`weave-gpui`, `weave-gpui-ext`, WASM function sandboxing, and graph compilation).

**Date:** 2026-11-19
**Builds on:** [`RUST_CORE_AND_GPUI_REVIEW.md`](RUST_CORE_AND_GPUI_REVIEW.md) (reviewed `c48a93d`) and [`RUST_UNTANGLE_PLAN.md`](RUST_UNTANGLE_PLAN.md) (P4–P6).
**New input:** Lace-gpui from `964b024` (Weave's pin, 2026-10-26) to `32a6856` (`main`, 2026-11-19), plus its `modern-look` branch.

**Goals:**
1. Weave deploys as one Rust application.
2. Rust-native nodes and Python nodes run side by side in one graph, in parallel.
3. Nodes can also be written in **C/C++** and **TypeScript**.
4. Silk writes nodes and functions inside Weave, as **sandboxed WASM**.
5. A graph can be **compiled to native code**.

---

## 1. The target

```
weave-gpui.exe — the host: window, document, history, engine, scheduler
 │
 ├─ compiled in      Rust kernels linked into the exe                → engine threads
 ├─ library          cdylib over weave_node.h (Rust, C, C++)         → engine threads, not sandboxed
 ├─ wasm             weave:node 1.1 components on wasmtime            → engine threads, sandboxed by grants
 │                   (Rust, C/C++, TypeScript, pure Python)
 ├─ process          any executable speaking weave-node 1.1 on a pipe → child processes, crash-isolated
 └─ python worker    python -m weave.sdk.worker FILE                  → child processes, one GIL each
                     run by the app's bundled Python runtime
```

- **Rust is the host.** Python is one provider among five, not the server. The shell never imports Python.
- **One contract across every language:** the `weave-node 1.1` declaration and compute contract. It is published as WIT (`weave-contracts/contracts/weave-node/1.1/*.wit`) for WASM and as a C header (`weave_node.h`) for native libraries.
  - Arrays cross without copies: through the Arrow C Data Interface in a library, and through shared memory to a process.
  - The engine schedules every provider the same way, so one graph mixes them freely.
- **Two kinds of output:**
  - the **editor app**;
  - **compiled graphs**: a standalone executable, library or node built from a graph (§3, M7).
- **Embedded CPython stays out**, as in review §4.3. A bundled runtime gives the same deployment with crash isolation and safe reload.

## 2. What already exists

| Piece | Where | State |
|---|---|---|
| Rust engine, document, history, control API | `weave-core`, `weave-control` | Done (review §2) |
| WIT contract `weave:node` 1.0 and 1.1 | `weave-contracts/contracts/weave-node/` | Frozen revisions |
| C ABI `weave_node.h` (six functions, Arrow C Data) | `weave-contracts`, `weave-provider/src/library.rs` | Done; only the Rust SDK targets it today |
| WASM provider (wasmtime 49, component model, WASI p2, compile cache) | `weave-provider/src/wasm.rs`, feature `wasm` | Done |
| Process provider and Python workers (`set_python`, shared memory, crash isolation, reload) | `weave-provider/src/process.rs`, `weave/sdk/worker.py` | Done |
| Rust guest SDK: one `#[derive(Node)]` builds as library, process or `wasm32-wasip2` | `sdk/weave-node` | Done |
| Python to WASM (componentize-py: pure Python, about 20 MB a component) | `weave.sdk.component` (P5d) | Done; no NumPy |
| Rust-only plugin host (`process`, `native`, `wasm`) | `weave-control/src/native_plugins.rs` | Done |
| Silk's node-dev loop: spec → reference → scaffold → lint tiers 1–3 → proof → scratch set (unreviewed) → benchmark → promote | `weave.sdk.rust`, Silk `functions/node_dev.py` (P6) | Done for **Rust** nodes |
| Unreviewed badge, `plugins.load/reload/unload` | Qt and GPUI (after P6) | Done |
| C/C++ SDK, TypeScript SDK | — | **Missing** |
| Graph → native build | — | **Missing** |
| The bundled Python runtime | — | **Missing** (`set_python` is the hook) |

### Lace-gpui since Weave's pin

Written against the 2026-10-26 pin. Weave has since moved to the tags M0 called for, and is on `v0.0.7` since 2026-11-23 (both `lace-gpui` and `lace-widgets`).

- **The Lace dock:** `GeometryDockSkin`, `EdgeTabBar`, `Sidebars` and `FloatingPane` with the drop overlay. The Qt app's dock is Lace, so GPUI's `dock.rs` can now match it.
- **`lace-widgets`:**
  - LaceStyle controls;
  - **`ItemView`**: tree, table and list over one `ItemModel`, with delegates;
  - a group box and a dynamic slider.
- **37 themes,** plus `modern-look` (not on `main` yet).
- **gpui-component 0.8.1** (re-exported by gpui-kit) already has:
  - a code editor with a tree-sitter highlighter;
  - diff, markdown text, chart/plot, table, tree and virtual list.

Together these cover most of the review's "custom widgets → `Widget::Opaque`" gap.

---

## 3. Languages: what runs where

| Language | Library (native, fast, trusted) | WASM (sandboxed, hot) | Process | Compiles to native (M7) |
|---|---|---|---|---|
| **Rust** | `--features library` ✔ | `wasm32-wasip2` ✔ | ✔ | ✔ linked in directly |
| **C / C++** | `weave_node.h` ✔ (needs SDK) | wasi-sdk clang + `wit-bindgen-c` (needs SDK) | ✔ | ✔ linked in (`cc`/CMake) |
| **TypeScript** | — | ComponentizeJS / jco only (an embedded JS engine in the component; needs SDK) | Node/Deno worker (optional) | No: embedded as a WASM component (AOT-compiled) |
| **Python** | — | componentize-py, pure Python only ✔ | worker ✔ (NumPy etc.) | No. Bundled with a runtime, or refused for a native target |

Rules:

- **Agent-written or unreviewed code** runs as **WASM**: sandboxed by the set's grants, hot-reloadable and tagged unreviewed.
- **Promotion** after review may rebuild the same source as a **library** for speed. Rust and C/C++ sources support both targets.
- **Python that needs compiled packages** runs in a worker on the bundled runtime.

---

## 4. Milestones

They run roughly in order. M3–M6 can overlap once M2 stands.

### M0 — Foundations (days)

1. **Tag Lace-gpui.** Use `main` as it is (decided 2026-11-19; `modern-look` stays unmerged for now) and tag `v0.0.3` on main's HEAD.
2. **Bump the pin.** Move Weave's `lace-gpui` pin to that tag and add `lace-widgets` at the same rev.
3. **Build `weave-gpui` on Windows**, with `--features plugins` and with the `wasm` provider.
4. **Rebuild `weave_rs`.** `maturin develop` it into developenv, then run the canvas and undo suites with `WEAVE_RUST_CANVAS=1 WEAVE_RUST_UNDO=1`.
5. **Mark the review as superseded.** Its §6.2/§7.2 widget gap and §4 Python options are replaced by §1–§3 here.

**Status (2026-11-19, Windows):**
- Lace-gpui `v0.0.3` is tagged on `main` (`707d4ef`). `weave-gpui` pins it and `lace-widgets` (unused until M3).
- New feature `plugins-wasm` in `weave-view` and `weave-gpui` passes through to `weave-control/plugins-wasm`.
- `cargo build --release --features plugins-wasm` builds. The 34 shell and unit tests pass in a debug build; they need one, because `debug_selector` exists only with debug assertions.
- `weave_rs` is rebuilt into developenv. With `WEAVE_RUST_CANVAS=1 WEAVE_RUST_UNDO=1`, the rust, undo, canvas, control, document, panel-surface, GPUI-gate and plugin-provider tests pass. The WASM component test passes once the `wasm32-wasip2` target is installed (`rustup target add wasm32-wasip2`).
- Two portability bugs found and fixed:
  - the plugin tests used Linux artefact names (`libdemo_kernels.so`, `demo-kernels-process`);
  - the arithmetic kernel hard-coded glibc's `strerror(ERANGE)` text, and now uses the platform's wording, as CPython does.

### M1 — The Rust engine under today's Python app (1–2 weeks)

This is the review's Phase 2. It keeps current users on the new engine while the Rust app grows.

- Make `WEAVE_RUST_CANVAS` and `WEAVE_RUST_UNDO` default on, with `=0` as a fallback for one release.
- Ship the `weave_rs` wheel.
- Re-profile. A regression blocks the flip.

**Status (2026-11-19, in progress):**
- Both flags are now three-way. Unset (or `auto`), the engine is used whenever `weave_rs` is built, and Python is used quietly when it isn't. `=1` asks for the engine and warns before falling back. `=0` keeps Python.
- The wheel is deferred, by decision. `weave-rs` is not on PyPI, and CI builds it from `crates/weave-py`. Until it ships, an install without a Rust toolchain stays on Python.
- Re-profile, N=200, median µs per node:

  | Engine | pull | edit cascade |
  |---|---|---|
  | Python | 27.9 | 57.3 |
  | Rust | 34.6 | 57.9 |

  The edit cascade is at parity. The pull was about 24% slower.
- **The pull gap, worked on.**
  - Every engine job holds a fence token. Releasing it emitted `released`, `idle` and the canvas's `eval_fence_idle`, which is three Qt signals per node; a synchronous Python evaluate emits none.
  - `pull_source` now batches the releases of its plan, so the waiters are told once per pull (`EvaluationContext.begin_release_batch` / `end_release_batch`). Nothing can run between those jobs on the GUI thread, so no waiter misses anything.
  - `pull_source` also returns at once for a source with nothing to pull. It used to set up the batch for every input of every node.
  - After (five alternating runs, N=200, medians): Python 28.0, Rust 31.5 µs per node. That is about 12% slower, down from about 24%. The edit cascade stays level.
  - The rest is one gather-run-release round trip per node: about ten small calls across the Rust boundary (flags, port and wire sync, prepare, run, release). That is about 3 µs per node, which is noise next to any real `compute`. It doesn't block the flip. Closing it is item M4.4 below.
- Full suite with the new default (engine on): 1806 passed, 17 failed.
  - 15 fail with the engine off too, so they are not from the flip. They come from Silk lint and declarations, `Resolve Absolute` path handling on Windows, and pixel/geometry tests.
  - 1 was a pool-shutdown timing flake. It passes alone and in suite order.
  - 1 was real, in `test_silk_graph_canvas`. The Rust history ends a restore one or two ticks later than the Python one did, and the test's `settle()` didn't wait for the restore. Also, a node the document had already removed from the engine was torn down through its stale link, which raised `KeyError`. The scene now drops that link first (`RustCanvas.release_if_gone`).
- Found while checking wire interaction: dropping a wire on an occupied input replaced the old wire without recording it, so undo left the input empty. This happened with both undo managers. Fixed in `Canvas._create_connection`: the removal and the connect are now one "Replace Connection" macro.

### M2 — GPUI is the host (4–6 weeks)

- **Rust-only by default.** `weave-gpui` opens a native document (`Local::native()`) with the Rust-only plugin host, which loads `native`, `wasm` and `process` sets.
- **Bundled Python.** At start, the shell calls `set_python(<app>/runtime/python/python(.exe), <app>/runtime/site-packages)`. Every `.py` node set then runs in workers on the app's own runtime, with no system Python and no PATH.
- **Python node sets load in the Rust-only host.** It used to refuse `provider = "python"` and accept `.py` only as a `process` artefact. A Python set's `NodeDef`/`@node` files should load as worker-backed process components automatically.
- **File lifecycle.** New/Open/Save/Save As/Recent on `session.save`/`session.load`, a dirty mark from the history's clean mark, and a prompt on close.
- **The Lace dock** replaces the kit dock. Layouts live in the graph file, in the same format as the Qt app's Lace dock where possible.
- **Legacy graphs.** `--connect` to a Qt-canvas host (offscreen) stays for graphs that still use V6 nodes, until M4 converts them.
- **Smaller parity items:** the Configure Group dialog, ghost bodies, summary ports and tooltips on minimised nodes, and per-widget menus.

*Done when:* a graph of Rust and Python nodes evaluates in parallel in `weave-gpui.exe` with no system Python, and saves, reopens and round-trips through the Qt app unchanged.

**Status (2026-11-19, started):**
- **Rust-only by default:** already the case. Without `--connect` or `--plugins`, `weave-gpui` opens `Local::native()`.
- **Bundled Python:** wired up. With `--plugins`, the shell picks the interpreter for Python workers before the sets load, in this order:
  1. `--python EXE`;
  2. the runtime next to the executable (`runtime/python/python.exe` on Windows or `runtime/python/bin/python3` elsewhere, with `runtime/site-packages` on `PYTHONPATH`; `weave_provider::process::bundled_python`);
  3. `$WEAVE_PYTHON`, or the one on `PATH`.

  It logs which one it chose. On Windows the `PATH` fallback is now `python`, because `python3` there is usually the Microsoft Store stub.
- **Not verified end to end yet:** no runtime folder has been laid out next to a built `weave-gpui.exe`. That needs the packaging step (M8), or a hand-made `runtime/` for a test.
- **Python node sets in the Rust-only host:** done. A `provider = "python"` component now loads there instead of being refused:
  - `weave_provider::Components::python_workers` (on in `weave-control`'s Rust-only host, off under the Python host, which keeps its own Python provider) runs it in `weave.sdk.worker` processes.
  - Its `module` resolves under the set folder to `<module>/__init__.py` (a package) or `<module>.py`. For a package the worker imports it and walks every module (`weave.sdk.package_definitions`), as the Qt host does.
  - A change to any `.py` file in the package marks the component changed, and a reload restarts its workers on the new source.
  - Only `NodeDef` and `@node` nodes run this way. A set of Qt node classes (Silk today) defines none, so the worker says so and the set is refused. Those sets wait for M4's conversion.
  - Test: `weave-control/tests/native_plugins.rs::a_rust_only_weave_runs_a_python_sets_nodes_in_workers` (load, compute in a worker, edit a submodule, reload).
- Unrelated, found while testing: `weave-provider`'s `a_native_kernel_that_ignores_cancellation_is_reported` fails (no WL211 for `DemoCounter`). It fails on the committed code too, so it is not from this work.
- **File lifecycle:** done (`apps/weave-gpui/src/file.rs`).
  - The Qt canvas's File menu, in its order: New, Save, Save As…, Recent Files, Open…. It is reachable from a toolbar File button and as the last entry of the canvas menu. Keys: Ctrl+N, Ctrl+S, Ctrl+Shift+S, Ctrl+O, active anywhere in the window. Qt's Alt+1…9 for recent files are not bound, because GPUI uses them for layouts.
  - New and Open empty the graph with a new control call, `session.clear` (weave-control 1.1-draft: groups and nodes go, the history starts empty and clean). A host without it (1.0) falls back to `node.remove` of every node. Open reads the file first, so a file that is not a session leaves the graph as it was.
  - Save writes `session.save`'s text through a temporary file beside the target, then `history.mark_clean`. The top-level keys a file brings that Weave does not own (`session.load`'s `sections`) are written back, so a Qt file round-trips. Save As adds `.json` when no extension is given. `--session FILE` makes FILE the window's file.
  - The dirty mark is the history's clean mark: the title reads `name * — Weave`, and an undo back to the saved state is clean again. New, Open, Open Recent and closing the window ask Save / Don't Save / Cancel; Save without a file asks where first.
  - Recent Files (10, newest first) live in the settings file as `recent_files`.
  - Tests: `tests/shell.rs::a_session_is_saved_opened_and_started_anew_and_keeps_keys_it_does_not_own`, `unsaved_changes_are_asked_about_before_new_and_before_the_window_closes`.
  - Not done: Qt's load report (ghosted or degraded nodes) and its "save a graph that did not fully load" warning. Dropped wires and groups only show in the status line.
  - Noticed: with File as the canvas menu's first entry, a panels test could no longer find the Panels menu's "Close All Panels" entry. Putting File last fixed it. The cause, found later (see per-widget menus below): on that test's short canvas the menu scrolls, and an entry past its visible end cannot be clicked.
- Done: the Lace dock.
  - The dock is Lace-gpui's: `GeometryDockSkin` with the flagship geometry, restyled when the theme changes. It sits inside Lace's auto-hide `Sidebars`, and the window draws the sidebars. Every node panel can be pinned to a sidebar from its title bar. A pinned panel stays open; hiding or closing it unpins it first, and applying a layout unpins every panel.
  - Layouts live in the graph file's `"panels"` section, in the Qt app's shape: `dynamic`, `static`, `layouts` and `active_layout`. Opening a file opens its active layout, else the panels it was saved with. A file without the section keeps the open panels and drops the layouts. The settings file no longer holds layouts, and older settings files' `layouts` are not read.
  - The two apps' dock arrangements differ in shape, so each writes its own key: this app writes `gpui_layout`, and the Qt app's Lace `layout` inside each saved layout is written back untouched. When a layout is saved over here, its Qt `layout` is dropped, because it described the old panels. The top-level Qt `layout` (the open panels' arrangement) is not kept across a save here.
  - Adding, replacing or editing layouts marks the session unsaved (the title's `*`, and the unsaved-changes question). In Qt these are undoable document steps; here they are not on the undo stack. Applying a layout is chrome and changes nothing in the file.
  - Not kept: which panels are pinned to sidebars. `DockArea::dump` leaves them out, so a layout restores them into the dock.
  - Tests: `tests/shell.rs::the_lace_dock_pins_panels_to_sidebars_and_the_graph_file_keeps_the_layouts`, plus `weave-view` `panels::tests::a_documents_panels_round_trip_and_keep_the_qt_apps_dock_layout`.
  - Not checked by eye: the tests cover behaviour only, not how the dock looks in a running window.
- Done: legacy graphs.
  - *Retired in `M9`* (both halves are on tag `legacy-qt-v0.1`): the offscreen Qt canvas host (`weave.control`'s `serve --canvas`, `weave/control/canvas_host.py`) served graphs whose nodes were Qt node classes, over TCP (default `127.0.0.1:0`). The headless host now is `weave-dev serve --tcp`, over native kernels and plugin sets.
    - It always loads Weave's own suites. `--load MODULE` imports more, `--plugins ROOT` serves `plugins.*`, and `--session FILE` loads a file first.
    - Loads go through the canvas's file commands, as File → Open does. It always serves the 1.1 draft.
    - It prints `weave-control: listening on HOST:PORT` and stops once its last client has gone.
  - `weave-gpui --connect ADDR` opens it, as before. `weave-gpui --legacy [--load MODULE ...]` starts a host of its own and connects to it (`src/legacy.rs`, `QtHost`).
    - The interpreter is `--python`, else `$WEAVE_PYTHON`, else `python`. It needs PySide6 and `weave_rs`.
    - `--plugins`, `--project` and `--grant-new` go to the host, and `--session` loads through it. The host stops with the window.
  - The `serve` entry point now sets `WEAVE_HEADLESS` only for the headless server, not at import.
  - A host must keep reading the canvas host's standard error: it writes Qt warnings there, and an unread pipe stops it once full.
  - Tests: `tests/test_canvas_host.py` (a session of `PythonArithmeticNode` saved by one host, served by another with `--session`, then loaded again by the client); `weave-gpui` `tests/legacy.rs` (the window reads a Qt node class from a host of its own, and the host stops once the window has gone; it needs `$WEAVE_PYTHON` with PySide6 and `weave_rs`, else it is skipped) and `legacy::tests`.
  - Not checked by eye: `--legacy` has not been run against a Silk graph in a real window. Silk's `bobine_server` fails to import here (`bobine_convert` is not installed), which also fails `tests/test_imports.py`; unrelated to this work.
- Done: ghost bodies. A node whose kind the server does not list (`graph.kinds`), such as one from a plugin set that is not loaded, is drawn as a ghost, as Qt's `GhostNode` is.
  - Its title is marked `⟨?⟩`. Its body has no form; it holds one line, "Missing node class: …", with the full note in a tooltip. The layout keeps one form row for that line.
  - `CanvasView::is_ghost` and `ghost_note` decide this. `reread` now reads the kinds again, since a load can bind others. A server that lists no kinds has no ghosts.
  - Its wires and saved values are the document's (placeholders), as before; this is only how the window draws it.
  - Test: `weave-gpui` `a_node_of_a_kind_not_loaded_is_drawn_as_a_ghost`.
- Done: the Configure Group dialog (`group_dialog.rs`). "Configure Group…" is in a group member's context menu.
  - It sets the group's title, gives members back to the canvas, and has Ungroup. OK sends what changed as one undo step. Fewer than two members left is refused, and the dialog stays open.
  - A new control call, `group.update` (weave-control 1.1-draft), does this. It takes `uid`, an optional `title` and optional `members` to keep. It drops what the spec says of a member that leaves: its exposed ports, its offset and its pane, collapsing a split left with one pane, as Qt's `restrict_spec` does.
  - Not ported: Qt's Ports and Layout tabs (port labels, visibility and order, rewiring between members, captions, splits). This window draws a group as a frame round its members, not as one node with alias ports and panes, and a native group's spec holds none of these.
  - Group frames now show in native graphs too. A native host's spec has no `pos` or `size`, so no frame was drawn; now it is drawn round its members' boxes, `GROUP_MARGIN` (12) out. Right-clicking a frame selects its members and opens their node menu.
  - Tests:
    - `weave-control` `group_update_renames_and_drops_members_as_one_undo_step`.
    - `weave-gpui` `configure_group_renames_it_gives_members_back_and_ungroups`.
  - Unrelated, already failing: `weave-contracts` `a_frozen_revision_is_what_it_was_frozen_as`. The `weave-node 1.0` `.wit` files are checked out with CRLF (`core.autocrlf`), so their digest no longer matches.
- Done: summary ports and tooltips on minimised nodes, as Qt's `_summary_input` / `_summary_output`.
  - A minimised node draws one summary port on each side that has ports, where they meet at the header's ends. It is drawn in Qt's visual-only `Dummy` port colour (type index 1), and whole once any port on that side is wired. The node's own ports are not drawn.
  - It takes no wire, as Qt's summary port blocks wiring. `NodeBox::minimized` makes `Layout::hit` skip a minimised node's ports, so a press there is on the node.
  - Hovering it shows a tooltip listing the ports it stands for: "Inputs" or "Outputs", then one `name (Type)` per line, wired ones marked ●. Qt's tooltip there only names its placeholder type; the list stands in for the port labels a minimised node hides.
  - Test: `weave-gpui` `a_minimized_node_shows_one_summary_port_a_side_which_takes_no_wire`.
- Done: per-widget menus, as Qt's `widgetcore/menus.py`. A right-click on a node's form row opens that field's menu instead of the node's.
  - `weave_view::field_menu` builds it and says what each entry sets. A spin box gets Step Up / Step Down. A choice gets its options, with the current one marked. A check box gets Toggle. Each of these also gets "Reset to default (…)", the default coming from the kind's declaration. Then every field gets Copy value, and an editable one also gets Paste value.
  - A read-only field gets Copy value alone. That covers a display, a progress bar, a disabled field, and one fed by a wire. Paste value is greyed out while the clipboard is empty.
  - A field with a text box (text and number fields) starts its menu with the text box's own Cut, Copy, Paste and Select All. They are greyed out when they cannot apply: Cut and Copy with nothing selected, Cut and Paste on a read-only box. They run as the kit's own input actions, and the text box takes the keyboard back. This mirrors Qt's line-edit and spin-box menus.
  - One menu, not two. The kit's text box has its own right-click menu (a native OS menu with the same four edits), and a right-click inside the box used to open both that menu and the field menu. The canvas's text boxes now switch the kit's menu off (`InputState::context_menu(false)`). Text boxes in panels keep it, since they have no field menu.
  - The clipboard text follows Qt's encoding: a scalar as text (`True`/`False` for booleans), a list as one CSV row, a table as CSV rows, anything else as compact JSON. Pasting decodes it the same way.
  - A choice also takes an option's label. A number field refuses text that is not a number, and the status line says so. A text field takes the text as it is. Every edit is one `param.set`, clamped and rounded as the widget would.
  - Greyed-out entries are new to the canvas menus (`MenuItem::Disabled`). They are drawn in the theme's muted text colour, as the kit's `PopupMenu` draws a disabled entry. They take no hover or click, Up and Down skip them, and a menu opens with the first entry that can run highlighted. The canvas menu's Paste is now greyed out while nothing is copied, as in Qt, instead of being left out. The style lives in Weave because the canvas menus are Weave's own hand-built overlay. Lace-gpui has no menus, and the kit's `PopupMenu` already greys out its own disabled entries.
  - Left out: Slider entries (Minimum / Maximum), because forms draw no sliders; a future `slider` control kind would add them in `field_menu`. Fields in inspector and node panels have no field menu yet: the menu is drawn at a canvas point and clipped to the canvas, so a panel would need it placed in window coordinates.
  - Tests: `weave-view` `field_menu::tests` (entries, steps, reset, choice paste by label, clipboard encode/decode); `weave-gpui` `a_form_field_has_its_own_menu_to_step_reset_copy_and_paste`. The shell test also right-clicks inside a text box: it checks the greyed-out entries, that clicking one leaves the menu open, and Select All then Copy. With the kit's menu switched back on, that part fails, so the test guards against the double menu.
  - Explained, from the File menu note above: in the panels test a panel docked under the canvas makes the canvas short, so the canvas menu scrolls. An entry past its visible end is laid out but cannot be clicked. The greyed Paste pushed Panels one row further, so that test now picks the entry with the keyboard. In the app the menu scrolls, but it does not scroll a keyboard-highlighted entry into view; that is a small gap.
  - Not checked by eye in a running window.
- **Done: nodes evaluate by themselves, in the background, as in Qt** (found after M2's parity pass: GPUI needed F5 after every connect or edit).
  - A new control call, `graph.start` (weave-control 1.1-draft), returns at once. Each call applies the jobs that finished, cancels a job whose node was edited while it ran (it stays dirty and runs again, as a Qt worker is cancelled and queued again), and starts every dirty, non-manual, enabled node with nothing dirty or running above it. The job is prepared on the calling thread and computed on the engine's pool (`weave-control/src/flight.rs`).
  - While a job is out, `node.describe` reports the node as `COMPUTING` and the control logs a `computing` event, so a client re-reads it. A node whose run failed is not started again until the next edit; `graph.evaluate` still retries it.
  - The blocking calls (`graph.evaluate`, `node.request`, `node.trigger`, `node.press`) and `session.load`/`session.clear` wait for the jobs out first. A Python host waits without holding the GIL (`Session::pause`), so a Python kernel on the pool can finish.
  - A Qt canvas host evaluates by itself: `graph.start` answers `{"host": true}` and starts nothing (`Session::runs_jobs`).
  - GPUI's 50 ms poll calls `graph.start` before it syncs (`WeaveWindow::poll`, `CanvasView::start`), and a computing node pulses as a busy one does. A server without the call (1.0, drafts off) or a canvas host turns it off, and F5 evaluates as before.
  - Tests: `weave-control` `graph_start_evaluates_in_the_background_upstream_first`, `an_edit_while_a_node_computes_cancels_it_and_it_runs_again`, `a_failed_node_waits_for_an_edit_and_blocking_calls_land_the_jobs_first`; `weave-gpui` `the_poll_evaluates_what_turned_dirty_without_f5`; Python `test_a_canvas_evaluates_by_itself_so_graph_start_starts_nothing`. Checked live: GPUI connected to a headless Python server settles a constant → Python arithmetic graph in about 0.25 s after a connect and after an edit, with nothing else evaluating. Not checked by eye in a running window.
  - **Run Node** (new in GPUI; Qt has no generic one, its manual nodes run from their own buttons or an upstream pulse): the first entry of a node's right-click menu, "Run N Nodes" for a selection, no shortcut key yet (`actions::RUN`). It runs the nodes once, manual or failed ones too, and what is below them follows. It goes through `graph.start`'s `run` list, so the window does not wait (`CanvasView::run_selected`); on a canvas host `run` triggers them before answering, and a server without `graph.start` gets `node.trigger`, which blocks. Tests: `weave-control` `run_starts_a_manual_or_failed_node_once_and_what_is_below_follows`, `weave-gpui` `run_node_from_its_menu_runs_it_again_in_the_background`. Checked live: a Python Long Running Task asked to run again over the control API answers in 1 ms and runs in the background under GPUI.
  - A slow node for checking this by hand: Python's `LongRunningTaskNode` (Demo ▸ Utility, served by a headless Python server), and its native twin `weave.demo.slow` (`SlowTask`, for GPUI on its own): it takes `duration_s` to pass `in` through, honours cancellation unless `respect_cancel` is off, and fails at the end with `fail_at_end`. The native one shows its status only when it finishes.
  - **Deferred: a delay before starting a node just edited.** Each poll starts what is ready, so fast typing in a field cancels and restarts the same node every 50 ms. Qt does the same. A short delay (about 100 ms) after a node's last edit would save that work, but it changes how the app feels; left as it is for now.
  - **Done: a node that failed in the background says it waits for an edit** (Qt has no such note). With drafts on, `node.describe` and each node in `graph.describe` carry `"waiting": true` while a node's background run failed and no edit has come since (`Flight::waits`); `graph.evaluate` or Run Node still retries it. GPUI shows a muted line, "Waiting for an edit — Run Node to retry", under the node's error and in the inspector. This also fixed GPUI never showing a node's error: `node.describe` sends `error` as `{message, traceback}`, and the view only read a string. Tests: `weave-control` `a_failed_node_waits_for_an_edit_and_blocking_calls_land_the_jobs_first` (both describes, absent without drafts, lifted by an edit); `weave-gpui` `a_node_that_failed_in_the_background_says_it_waits_for_an_edit`. Not checked by eye in a running window.
  - **Deferred: a retry button on a failed node.** A small ↻ in the header of a node that waits, which runs it as Run Node does. A new header control, so it needs a design pass first.
  - **Deferred: a count of waiting nodes in a status bar.** "N nodes failed — waiting for edits", selecting them on click. GPUI has no status bar yet.
- With that, M2's smaller parity items are all done. What remains for M2 is its *done when*: a mixed Rust/Python graph evaluated in a built `weave-gpui.exe` with a bundled runtime, then round-tripped through the Qt app. That needs a hand-made `runtime/` folder, or M8's packaging.
- **Done: M2's *done when*, checked end to end** (`apps/weave-gpui/tools/smoke_bundled.py`, PASSED on Windows).
  - The script lays out an app folder by hand, as M8's installer will:
    - the built `weave-gpui.exe` (`--features plugins`);
    - `runtime/python`, a copy of the standalone CPython the dev interpreter was made from, with no third-party packages;
    - `runtime/site-packages/weave`, without its plugins.
  - It writes a plugin set of two `@node` functions (`SmokeGain`, `SmokePid`). Through the `weave-control` binary it then authors two chains, `weave.core.constant` → `SmokeGain` → native arithmetic, plus `SmokePid`.
  - `weave-gpui.exe --evaluate OUT` (new) loads a session, evaluates it in parallel, prints the report and every node's computed outputs, and saves to OUT. It exits 1 if a node failed or stayed dirty.
  - The script runs it with no Python reachable: none on `PATH`, no `WEAVE_PYTHON`, `PYTHONPATH` or `PYTHONHOME`. It checks that the app chose its bundled runtime and that the chains computed 16 and 30.
  - It then opens the result in the Qt canvas host (`serve --canvas`) and saves it from there, and evaluates that file in `weave-gpui.exe` again. After each step, the nodes (class, title, place, values) and the wires must be unchanged.
  - Bugs found and fixed on the way:
    - **A control-API load waited on a dialog.** `session.load` on a Qt canvas went through File → Open's load summary, a modal box. Offscreen nobody can close it, so `serve --canvas --session` with a missing class never listened. In the Qt app it would also stop an API client until a person answered. API loads are now quiet (`load_file(quiet=True)`): no summary box, and no Recent Files entry for the temporary file. The caller gets the placeholders in the reply.
    - **`serve --canvas --plugins` loaded its sets after the session.** The session's plugin nodes came up as ghosts. The host now calls `plugins.load` first.
    - **A native node the Qt canvas has no class for lost its values.** `weave.core.constant` is one example. The canvas's document builds it natively (the native catalog comes before the canvas's factory), and the canvas shows it as a ghost. The ghost then bound to the engine node as a normal node would: it swapped the kernel and pushed in its ports, its empty params, its DISABLED state and its "⟨?⟩" title. The session saved those. A ghost over a node the document built itself is now a `GhostView`: the node is made opaque, and keeps its kernel, ports, params, title and state. Ghosts over placeholders were already safe, because the document saves a placeholder's loaded entry.
    - **weave-gpui could not open a Python plugin node the Qt app had saved.** The Qt record (`state_api`, and `get_state()` as an object) reached the plugin kernel as if it were plugin state, and computing failed with "saved state (api 0) is not readable". `PluginKernel` now reads a Qt canvas record as no plugin state; the values are in the document part.
  - Tests:
    - `test_document_session.py::test_a_native_node_with_no_canvas_class_is_written_back_unchanged`;
    - `test_canvas_host.py::test_a_session_with_a_missing_class_loads_without_a_dialog`;
    - `weave-provider` `kernel::tests::a_qt_canvas_record_is_no_plugin_state_and_its_own_record_is`.

    Each of the first two fails with its fix taken out.
  - Not covered:
    - The fix in the native catalog's order is Python-side only. A `weave_rs` built with a canvas-aware factory could make such nodes placeholders instead.
    - The Qt app shows those native nodes as ghosts that do not compute. A real Qt view for native kinds belongs to M4.
    - Only checked on Windows, with the debug build.
    - Unrelated and already failing before this work: `weave-provider` `conform::a_native_kernel_that_ignores_cancellation_is_reported` (line 84, the `DemoCounter` WL211 check).

### M3 — Custom widgets as declared control kinds (4–6 weeks, incremental)

Each new kind lands in **both** renderers: `spec_render.py` for Qt, and `weave-view/src/form.rs` + `weave-gpui` for GPUI.

| Kind | GPUI | Unblocks |
|---|---|---|
| `table` | `lace_widgets::views::ItemView` (table), virtualised | NumPy/Polars table views |
| `tree`, `list` | `ItemView` (tree, list) | file/folder trees, pickers |
| `code` | gpui-component editor + highlighter | code input, script nodes, **M6's editor** |
| `diff` | gpui-component `diff` | `CodeDiffNode` |
| `markdown` | gpui-component `text` | markdown editor/viewer |
| `plot` | gpui-component `plot`/`chart`, else a custom element | `PyQtPlotNode` |
| `path` | field + native dialog | file/folder pickers |

- **Order by use** in `weave_lint/node_state_manifest.json` (25 custom widget classes).
- **Large values** travel over the bindings' stream fan-out by range, never whole in a form row.
- *Done when:* no manifest widget renders as `Widget::Opaque`, and `weave lint` flags any new opaque control.

#### Progress

- **The order, counted.** For each of the manifest's 25 custom widget classes, the number of bundled node classes that use it:

  | Widget | Nodes | Kind |
  |---|---|---|
  | `SeparatorLine` | 37 | `separator` (exists) |
  | `SyncButton` | 23 | `action` (exists) |
  | `PathHistoryPicker` | 16 | `path` |
  | `PathPickerWidget` | 15 | `path` |
  | `MarkdownWidget` | 13 | `markdown` |
  | `SyncToolButton` | 9 | `action` variant |
  | `PresetBarWidget` | 5 | |
  | `CodeWidget` | 4 | `code` |
  | `ToolTreeWidget` | 4 | `tree` |
  | `ToolDetailWidget` | 3 | |
  | `BandsTableWidget` | 2 | `table` |
  | `HookSelectWidget` | 2 | |
  | `NumpyTableWidget`, `PolarsTableWidget` | 1 each | `table` |
  | `PermissionFileTreeWidget` | 1 | `tree` |
  | `SectionHeader` | 1 | `heading` (exists) |
  | `ToolchainListWidget`, `_SharedCombo` | 1 each | |

  The other seven are used by no node. So `path` comes first, then `markdown`, then `code`, `tree` and `table`.
- **Done: the `path` kind.** It is a value control: a text field plus a button that opens the system's file dialog. The value is the path as text.
  - Options: `mode` is `file`, `folder` or `save_file`. `filters` use Qt's form (`"CSV (*.csv)"`). There is also a `placeholder`. Like `text`, it is debounced by 300 ms.
  - Contract: `weave-core` `CONTROL_KINDS` and `VALUE_KINDS`, plus `PATH_MODES`. `ControlDecl` gained `mode` and `filters`. The lint has a new rule, WL128 (an unknown mode), and checks that the default is a string.
  - Python: `weave.spec.Path`, the schema's `mode`, `filters` and `placeholder`, and the `weave_lint` mirror.
  - Qt: `spec_render` builds a `PathPickerWidget`.
  - GPUI:
    - `weave-view` has `Widget::Path`; the field menu pastes into it as into text.
    - `weave-gpui` draws a text field and a browse button, on the node and in panels. The button opens `prompt_for_paths` (a file or a folder) or `prompt_for_new_path` (`save_file`). Since the visual-parity pass (below) these are a Lace `LineEdit` and an icon-only Lace `PushButton` with Qt's `PathPicker` icon and tooltip per mode.
    - GPUI's dialogs take no filters, so `filters` apply in Qt only.
  - Text inputs now show their `placeholder` in GPUI too.
  - Tests:
    - `test_declarations.py::test_a_path_control_round_trips_and_renders_as_a_picker`;
    - `weave-view` `a_path_row_is_a_text_value_with_a_dialog`;
    - `weave-gpui` `a_path_field_is_a_text_input_with_a_browse_button`;
    - `weave-lint` `the_control_schema_is_checked`.
  - `test_view_parity.py::test_path_rows_render_alike` skips on a `weave_rs` built before `path`. It passes on one rebuilt from this tree (`.venv-dev`).
  - **Not done yet: the hand-written nodes.** The probe (`declaration.py` `_KIND_OF_WIDGET`) still reports their `PathPickerWidget` and `PathHistoryPicker` as opaque `widget` rows. Mapping them to `path` changes their recorded state signatures: up to 31 nodes (16 + 15 uses) in `node_state_manifest.json` (WL502). The Python and Rust signatures also have to agree on what counts as a value. So they get `path` when M4 converts them to definitions, with `weave_rs` rebuilt.
  - `PathHistoryPicker`'s recent-paths list has no declared form yet; `path` covers its field and dialog.
  - Not checked by eye in a running window.
  - Already failing before this work, and unrelated:
    - `test_weave_lint.py::test_the_real_tree_is_clean_of_the_layout_rules` (findings in the Silk submodule);
    - `test_declarations.py::test_the_module_prints_the_bundled_declarations` (a cp1252 console; fixed since in 5ac0af2);
    - in this environment, `test_declarations.py` and `test_view_parity.py` crashed Python at teardown when run as whole files. 5ac0af2 fixed that; both now run whole.
- **Done: the `markdown` kind, and Markdown displays.** Qt's `MarkdownWidget` has two modes, and each maps to a declared form:
  - **`markdown`** is a value control: the rendered text, which a click turns into its source to edit; leaving it renders again. The value is the Markdown text, debounced by 300 ms like `text`.
  - **`display` with `format: "markdown"`** is a read-only readout, rendered. It is never greyed out, so `muted` does not apply. `format` is written only when it is not `plain`, so existing displays' schemas are unchanged.
  - Contract: `weave-core` `CONTROL_KINDS` and `VALUE_KINDS` gain `markdown`, plus `DISPLAY_FORMATS`. `ControlDecl` gained `format`. The lint has a new rule, WL129 (an unknown display format), and checks that a `markdown` default is a string.
  - Python: `weave.spec.Markdown`, `Display(format=...)`, the schema round trip, and the `weave_lint` mirror.
  - Qt: `spec_render` builds a `MarkdownWidget` in editor or display mode. `MarkdownWidget.get_source()` gives a display's text as written, before it became HTML.
  - GPUI:
    - `weave-view` has `Widget::Markdown` and `Widget::Display { markdown }`.
    - Form rows have a size (`RowSize`: field, separator, tall). A Markdown row is tall on a node (`Metrics::tall_row`, 156 in `weave-gpui`, as Qt's widget is at least 150 high).
    - `weave-gpui` renders with the kit's `TextView::markdown`. A click on an editable field opens a `Textarea` with the source. The source is committed when it loses the keyboard: on the kit's blur event, and on the next render, because a headless window sends no blur.
  - **The probe declares Markdown readouts now.** A hand-written node's `MarkdownWidget` in a `DISPLAY` role is probed as a Markdown display. Displays are not saved, so no state signature changes. That covers 5 nodes: `MarkdownDisplayNode`, plus Silk's chat display, hook monitor, plan viewer and task hub.
  - **Not done yet: hand-written Markdown editors.** 4 nodes keep an opaque `widget` row for the same reason as the path pickers (WL502), until M4 converts them: `MarkdownInputNode`, `MarkdownEditInputNode`, and Silk's role and worker nodes.
  - Qt also accepts HTML in a display (text starting with `<`). GPUI renders the text as Markdown only.
  - Tests:
    - `test_declarations.py`: `test_markdown_controls_round_trip_and_render_as_markdown_widgets` and `test_a_probed_markdown_readout_is_a_markdown_display`;
    - `test_view_parity.py::test_markdown_rows_render_alike`;
    - `weave-view` `markdown_rows_are_a_text_value_and_a_rendered_readout`;
    - `weave-gpui` `a_markdown_field_renders_and_edits_its_source_on_a_click`;
    - the `weave-lint` schema test checks WL129.
  - Not checked by eye in a running window.
- **Done: the `code` kind, and code and diff displays.** Qt's `CodeWidget` has three modes (editor, display, diff), and each maps to a declared form:
  - **`code`** is a value control: source in an editor, highlighted in its `language` (none is `python`). The value is the text, debounced by 300 ms.
  - **`display` with `format: "code"`** is a read-only listing in its `language`. **`format: "diff"`** is a read-only unified diff, its line bodies highlighted in its `language` where the front end can (Qt does; GPUI's `DisplayFormat::Diff` ignores it for now). Neither is greyed out.
  - Contract: `CONTROL_KINDS` and `VALUE_KINDS` gain `code`, `DISPLAY_FORMATS` gains `code` and `diff`, and `ControlDecl` gains `language`. WL129 covers the new formats. The lint checks that a `code` default is a string. A language is not checked: one the front end does not know shows unhighlighted.
  - Python: `weave.spec.Code`, `Display(format=..., language=...)`, the schema round trip, and the `weave_lint` mirror.
  - Qt: `spec_render` builds a `CodeWidget` in editor, display or diff mode. `update_widget` follows a language change in place.
  - GPUI:
    - `weave-view` has `Widget::Code { language }`. `Widget::Display` now holds a `DisplayFormat` (plain, Markdown, code with a language, diff) instead of a `markdown` flag. Code rows are tall.
    - `weave-gpui` draws all three in the kit's code `Editor`: line numbers, read-only for displays, and a diff highlighted as `diff`. Highlighting needs the kit's `syntect` feature, now on in `weave-gpui` (pure Rust, `regex-fancy`). A field's edits are committed when the editor loses the keyboard: on the blur event, and on the next render for an edited editor that has lost it.
  - **The probe declares code readouts now.** `CodeDisplayNode` probes as a code display and `CodeDiffNode` as a diff display.
  - **Not done yet: hand-written code editors.** `CodeInputNode` and `CodeEditInputNode` keep an opaque `widget` row (WL502) until M4. The probed language is the widget's at build time. The nodes change it at run time from a `language` input; the declared row doesn't follow that yet.
  - Tests:
    - `test_declarations.py`: `test_code_controls_round_trip_and_render_as_code_widgets` and `test_probed_code_and_diff_readouts_are_displays`;
    - `test_view_parity.py::test_code_rows_render_alike`; the bundled-row parity covers both probed displays;
    - `weave-view` `code_rows_are_a_text_value_and_code_or_diff_readouts`;
    - `weave-gpui` `a_code_field_edits_in_an_editor_and_a_code_display_is_read_only`.
  - Not checked by eye in a running window, highlighting included.
- **Done: the `tree` and `table` kinds, and table displays.** These are designed for new GPUI-first definitions. Hand-written nodes are not mapped: `ToolTreeWidget`, `PermissionFileTreeWidget`, `NumpyTableWidget`, `PolarsTableWidget` and `BandsTableWidget` stay opaque `widget` rows, as most bundled nodes move to definitions anyway.
  - **`tree`** is a value control over `options`, rows of `{"label", "value", "children"}`.
    - As a pick, the value is the current item's value. A value not in the tree reads as null.
    - With `checkable`, the value is the list of ticked values in tree order. A ticked parent ticks its children, and a parent is ticked when all its children are (Qt's auto-tristate).
  - **`table`** is a value control: rows of cells under `columns`, edited in place unless `editable` is false. An edited cell keeps its old cell's type. Rows are padded with nulls to the widest row, and the headers with blanks.
  - **`display` with `format: "table"`** is a read-only table. Its value is bare rows under the declared `columns`, or `{"columns", "rows"}`, whose columns win.
  - Contract:
    - `CONTROL_KINDS` and `VALUE_KINDS` gain `tree` and `table`, and `DISPLAY_FORMATS` gains `table`.
    - `ControlDecl` gains `columns`, `editable` and `checkable`, and `OptionDecl` gains `children`.
    - The lint checks that a `table` default is a list of rows, and a checkable tree's default is a list.
  - Python: `weave.spec.Tree` (options as `(label, value, children)` tuples) and `weave.spec.Table`; `Display(format="table", columns=...)`; the schema round trip; and the `weave_lint` mirror.
  - Qt: `spec_render` builds the new `TreeChoiceWidget` (`QTreeWidget`) and `TableValueWidget` (`QTableWidget`).
  - **Fixed: a circular import.** `spec_render`'s top-level `CodeWidget` import (fae8d75) made node modules fail to import with a partly initialised `spec_render`. The `code` entry of `WIDGET_FOR_KIND` is now imported on first use.
  - GPUI:
    - `weave-view` has `Widget::Tree { items, checkable }`, `Widget::Table { columns, editable }` and `DisplayFormat::Table`, plus `tree_ticks` and `table_parts`. All three are tall rows.
    - `weave-gpui` draws all three in `lace_widgets`' `ItemView`. A pick commits on the current row, ticks on `ModelEvent::Checked`, and cells on `ModelEvent::Edited`.
    - `ItemView` needs `lace_widgets`' global `LaceStyle`. `set_theme` installs it, and an item view installs it on first use if no theme has been set.
  - Tests:
    - `test_declarations.py::test_tree_and_table_controls_round_trip_and_render`;
    - `test_view_parity.py::test_tree_and_table_rows_render_alike`;
    - `weave-view` `tree_rows_pick_or_tick_and_table_rows_hold_padded_rows`;
    - `weave-gpui` `tree_and_table_fields_pick_tick_and_edit_in_an_item_view`.
  - **Not done yet:**
    - large tables streamed by range: a table's rows still travel whole in its form row;
    - adding, removing or sorting rows in a table field.
  - Not checked by eye in a running window.
- **Done: the `list` kind.** It is an ordered list of text items, such as include paths, tags or names. The value is the list of strings.
  - Picking several of a fixed set is a checkable `tree` (with no children), so `list` covers what the others don't: items the user writes.
  - Editable (the default): a field below the list adds an item on Enter or `+`, `−` removes the current item, `↑` and `↓` move it, and an item is edited in place. Not editable: read-only.
  - A value that is not a list reads as no items (null) or one item. Each item is held as Python's `str(item)`, with none as `""`.
  - Contract: `CONTROL_KINDS` and `VALUE_KINDS` gain `list`, which reuses `placeholder` and `editable`. The lint checks that a default is a list of strings.
  - Python: `weave.spec.TextList` (not `List`, which would shadow `typing.List`), the schema round trip, and the `weave_lint` mirror.
  - Qt: `spec_render` builds the new `TextListWidget` (`QListWidget`, a `QLineEdit` and four tool buttons).
  - GPUI:
    - `weave-view` has `Widget::List { placeholder, editable }` and `list_items`. A list row is tall.
    - `weave-gpui` draws the items in an `ItemView` list, with a Lace `LineEdit` and Lace `ToolButton`s (as Qt's `QToolButton`s) below. The add field and the current row survive the view being rebuilt after each edit.
  - Tests:
    - `test_declarations.py::test_list_controls_round_trip_and_render_as_text_lists`;
    - `test_view_parity.py::test_list_rows_render_alike`;
    - `weave-view` `list_rows_hold_their_items_as_text`;
    - `weave-gpui` `a_list_field_adds_moves_removes_and_edits_its_items`.
  - Not checked by eye in a running window.
- **Done: plots, as `display` with `format: "plot"`.** A plot is a readout the node computes, never a value the user edits, so it is a display format rather than a value kind (as a read-only table is).
  - The value is `PyQtPlotNode`'s: `{"x": [...] or null, "ys": [[...], ...]}`, or one series as a bare list of numbers. Each series is drawn against `x` when it is as long, else against its index; an empty series draws nothing; anything else (none included) is no series. A non-number is NaN, and breaks the line.
  - Contract: `DISPLAY_FORMATS` gains `plot`. The lint takes an object, a list or none as a plot's (and a table's) default.
  - Python: `Display(format="plot")`.
  - Qt: `spec_render` builds `ThemeAwarePlotWidget` (pyqtgraph, theme-aware), imported on first use as `CodeWidget` is.
  - GPUI:
    - `weave-view` has `DisplayFormat::Plot` and `plot_series`, which follows Qt's rules. `render_json` writes the `(x, y)` points of each line as `series`.
    - `weave-gpui` draws the lines itself on a `canvas`: all points scaled to fill the box, series coloured by the kit theme's `chart_1`–`chart_5`, and the y range and x range in the corners. The kit's `LineChart` has a categorical x axis and one series, so it doesn't fit.
  - Tests:
    - `test_declarations.py::test_plot_displays_round_trip_and_render_as_plots`;
    - `test_view_parity.py::test_plot_rows_render_alike`, which compares the points Qt's curves hold with `series`;
    - `weave-view` `plot_rows_draw_each_series_against_x_or_its_index`;
    - `weave-gpui` `a_plot_display_draws_its_series_in_a_tall_box`.
  - **Not done yet:** zoom and pan (Qt has both), axis ticks, a legend, and series streamed by range.
  - Not checked by eye in a running window.
- **Where M3 stands.** Every kind in the table above now has a declared form in both renderers. The done-when check (no manifest widget renders as `Widget::Opaque`) is not met, on purpose: the hand-written nodes keep their opaque rows until they move to definitions (M4), since most bundled nodes are moving to GPUI anyway.
- **Done (2026-11-23): visual parity of the node forms with Qt.** Screenshots of the same nodes in both apps, side by side, showed GPUI drawing kit widgets where Qt draws LaceStyle ones. Fixed:
  - **Every control is a Lace widget,** as Qt with `LaceStyle` is: `PushButton`, `ToolButton`, `LineEdit`, `TextEdit`, `ComboBox` (editable for a history path), `CheckBox`, `RadioButton`, `SpinBox`, `ProgressBar` and `Separator`, on nodes, in panels, in the dock, the file dialogs, the group dialog and the menus' search field. The one kit widget left is the node title editor, a frameless inline editor Lace has no counterpart for.
  - **Buttons carry Qt's icons:** a button whose label is in `SyncButton.SEMANTIC_MAP` gets that icon, and the browse button gets `PathPicker`'s icon per mode. The icons are embedded at build time.
  - **Icon-only buttons centre their icon.** Fixed in Lace (an icon with an empty label no longer reserves the label's space) and released as Lace-gpui `v0.0.6`.
  - **Captions share one column per node,** as Qt's `QFormLayout` does, so the controls of every row start at the same x. `weave-view` measures the column into the node's least width (`form_least_width`), so a node fits its form.
  - **Dropdowns** change on every pick, not only the first.
  - Tests: `weave-gpui`'s shell tests (48) and `weave-view`'s (38) pass.
  - Checked by eye only on a handful of nodes in the screenshot comparison. Panels, dialogs and the dock were not compared with Qt.
- **Done (2026-11-23): the menus are Lace menus, with Qt's icons and submenus.** Until now the canvas, node, port, wire, field and File menus were hand-drawn kit lists. A submenu replaced the whole menu, and nothing had an icon. Now:
  - **Lace has an icon provider and a `QMenu`.** The icon provider (`lace_gpui::icons`) holds named SVG sets that are looked up by stem; Lace's dock icons are one set. `lace_widgets::controls::Menu` draws icons, checks, shortcuts, separators and section headers, and its submenus fan out beside their item. A submenu flips to the left near the window's edge. It opens 225 ms after the pointer rests on its item, as in Qt's Fusion style, or at once on a click or Right. Esc and Left close one level.
  - **Weave registers Qt's icon sets** (`menu_icons`, then `widget_icons`, the order Qt's menus look a stem up in) and builds each menu as a tree in Qt's order:
    - the canvas menu has File, Layouts (with Dock Panels inside) and Styles (Themes with Lace's sections, Grid Style, Trace Style);
    - the node menu gains Set Header Color and Styles as submenus;
    - File's Recent Files is a submenu;
    - a choice field's options sit under Choose….
  - **Differences from Qt:**
    - **Commands GPUI has and Qt's menu lacks** stay, with the nearest Tabler icon: Paste, Fit, Reset Zoom, Focus, Arrange, Evaluate, Run, Copy, Disconnect and Delete Wire. Fit, Reset Zoom, Focus and Snap to Grid sit in a View submenu.
    - **Toggle Wire Style** has left the canvas menu, since Trace Style replaces it.
    - **Not here:** Qt's Clear Canvas, Plugins…, Browse Nodes, Bring to Front and Show/Hide All Inspectors. GPUI has none of these commands yet.
  - **Lace release.** Released as Lace-gpui `v0.0.7`, Weave's pin since. The shell tests (48) and unit tests (12) pass on the tag.
  - **Checked by eye** on three captures: the canvas menu with Styles ▸ Themes open, which flips left at the right edge, and Layouts ▸ Dock Panels.

### M3b — Custom GPUI nodes with their own components and widgets (3–5 weeks, after M3)

Today GPUI draws only the declared control kinds. A kind it does not know is `Widget::Opaque`, and a node body is always the generic form. A node's *logic* can already be written in Rust (a native `NodeFactory`, or a `weave_node.h` library or WASM component), but its *UI* cannot. M3b adds that, for Rust nodes that want a GPUI-specific control or body.

- **Where the code lives.** GPUI types have no stable ABI, so a GPUI component cannot cross the C ABI or WASM boundary that nodes load through. A custom component is therefore compiled into the app: an extension crate the GPUI build links in (a Cargo feature, or a list in the app's build). The node itself still loads the usual way. A node library and its extension crate are released together, and the extension is optional.
- **One registry, two hooks** (a new crate, `weave-gpui-ext`, which the GPUI app and extension crates depend on):
  - **A control renderer** for a kind: `fn build(field, value, scope, cx) -> AnyView` and how an edit becomes a value. It is looked up by kind before the built-in table, so `Widget::Opaque` is only the fallback.
  - **A body renderer** for a node class: it draws the whole node body (or a part below the form), for nodes whose UI is not a list of rows.
  - Both are registered at startup with one call per extension (`ext::register(&mut Registry)`).
- **The same seams as built-in widgets.** A custom component reads only what any widget reads: the field's value, the node's displays (`node.describe`), and its own scope display. It writes only through `param.set` (`edit_field`), so undo, save, Silk and the control API see a custom edit like any other. Data a component needs from the host goes through a control API method, as the permission tree's `fs.list` does, never by reaching into the engine. The field menu, Copy/Paste Value and Reset keep working, because they act on the value, not on the component.
- **Extension kinds.** A custom kind is namespaced (`x-<vendor>.<kind>`) and its value is JSON, so a graph saves and loads without the extension. The lint accepts a namespaced kind with a default, and checks that the default round-trips. Without its extension, GPUI shows the default fallback row (the value as text, read-only), and Qt shows its opaque row. Opening the graph never fails.
- **Qt is not a target.** A custom GPUI component has no Qt twin. The existing Qt-only nodes (`example_simple_panel`, the sync-button galleries) stay as they are, and M9 retires them.
- **Not planned for now:** loading GPUI code from a plugin at run time (a `dylib` built with the same rustc and gpui version would work, but breaks on every upgrade), and UI in WASM nodes. If WASM or Python nodes need custom visuals later, the route is a declared **draw-list kind**: a node displays shapes and text as data, and GPUI draws them. That needs no code in the app.
- *Done when:*
  - a sample Rust node in its own crate ships a custom control and a custom body, registered with one call;
  - a `weave-gpui` shell test edits through the custom control and sees the `param.set`;
  - the same graph opens in a build without the extension and shows the fallback rows.

### M4 — Python nodes run without Qt (ongoing, parallel)

- **Convert by demand** to `NodeDef`/`@node` (`DECLARATIVE_NODES.md`, `probe` to start). Track a single count: declarative nodes out of 128 (73 on 2026-11-19; 78 on 2026-11-23).
  - **Where the count stands (2026-11-23):** the core library is converted, except four nodes held back on purpose (two examples, two sync-button galleries). NumPy is 33 of 33 and Polars 3 of 3. Not converted: Silk's 40 (their own track), the two `multiprocess` nodes, and the four `spec_host` base classes, which are hosts for definitions rather than nodes. Veil's nodes are not in the manifest.
  - **Not tested yet:** the done-when below. No test runs the bundled library and plugins in workers and checks that PySide6 was never imported.
- **Batches:** core library, then the NumPy/Polars plugins, then Veil, then Silk's nodes as their own track.
  - Core library, first batch: `basic.py`'s six source nodes are done. Their text boxes needed a new option, `Text(multiline=True)`: a `QTextEdit` in Qt, a Textarea in GPUI, a tall row in both. The Bool node's `Choice` of `True`/`False` pairs saves the same value as the old combo, so the manifest entries were recorded again rather than bumped.
  - Then `basic_converter` (1), `list_generators` (2) and `paths` (7). The range lists' spin boxes now back their inputs (`BIDIRECTIONAL` rather than `INPUT`). The file and folder path sources get a declared `path` row and drop their hand-written `path_content` key, a copy of the widget value already saved in `widget_data`, so old graphs load unchanged. Each of these state changes keeps the saved values, so the entries were recorded again.
  - Then `text_files` (2). The loader reads on a `path` row and an encoding choice. The save node is `THREADED_MANUAL`: its Save action sets an intent the compute consumes, so a run started any other way writes nothing, as before. Its `filepath` row backs the input of the same name.
  - Then `advanced_text_files` (2). A pulse on the loader's `reload` exec input marks it dirty, as `on_pulse` did; its Reload action re-evaluates. Both `filepath` rows back their inputs (`INPUT` → `BIDIRECTIONAL`), and the duplicate `path_content` keys are gone.
  - **`ui.pulse(port, payload=None)`** is new, for the saver's `on_saved` output. It fires an exec output at the nodes wired to it with the canvas's default `on_pulse`: a manual node runs, any other node is marked dirty. Qt calls `node.pulse`. Headless, `HeadlessNode` gains `pulse` / `on_pulse`. The Rust engine records `UiEffect::Pulse`, and `Engine::pulse` delivers it: a manual target runs as `ui.execute()` would, or on a host-driven engine its host is asked to run it (`Event::Execute`). Kernels have no `on_pulse`, so the engine drops the payload.
  - The saver is `THREADED`, not `THREADED_MANUAL`. Its auto-save delay is a cancellable wait in `compute()`: a new edit cancels the run and starts another, so the `QTimer` is gone. Save Now sets an intent the next run consumes and skips the wait. An unchanged text and path skips the disk ("Up to date."), and only a run that wrote pulses `on_saved`, from `on_finished`.
  - Then `folder_list` (1). Its folders are a `TextList` with a new `mode`: `"folder"` or `"file"` adds a browse button whose pick is added, each path once, with forward slashes. Qt: `TextListWidget(mode=)` with a `…` button. Rust: `LIST_MODES` (WL128 now also checks a list's mode), `Widget::List { browse }`, and in GPUI a `…` button plus `list_add_path`. The saved value is the same list of strings; only the widget class in the signature changed. The `dirpath_list` / `file_permissions` port types and the `dirpath` → `dirpath_list` cast moved out of `file_tree.py` into the Qt-free `weave/library/file_ports.py`.
  - Then `long_task` (1). Its status line and progress bar are a `Display` and a `Progress` written through `ctx.display`; the Running / Cancelled / Failed / Done states, set before by compute signals, are now written from `compute()` itself. The saved keys and both signatures are unchanged.
  - Held back: `file_tree`'s permission tree (a lazily loaded filesystem tree with a tri-state blocked / read / read-write mode per path) has no declarative control yet and needs a new kind. `example_simple_panel` and `example_status_badge` stay hand-written: they exist to show how a custom Qt widget is mounted in a node.
  - Then `markdown` (3). The viewer is a `Display(format="markdown")` and still outputs HTML from Weave's own Qt-free `MarkDownConverter` (not mordant, which only Silk's Plan Viewer uses). Both editors are a `Markdown` control on the saved `internal_markdown` key. Their hand-written `markdown_content` copy is gone, so old graphs load from `widget_data` unchanged. The Edit node keeps its last upstream text as instance state, not saved state: after a load, the first upstream text replaces the local text once.
  - Then `generic_display` (1). Its text is a `Display(format="code", language="text")`: a read-only, monospace, scrolling listing (arrays line up in columns), where the old node had a read-only `QTextEdit`. Its live preview of upstream streams moved to a new optional hook, `on_stream(port, value, ui)`, which the Qt host calls from `on_upstream_stream`. The readout is not saved, so both signatures are unchanged. This makes the count really 38: before it, the definitions numbered 37.
  - Then the plot node, `PyQtPlotNode` (1). Its plot is a `Display(format="plot")` fed from `compute()` as plain JSON lists (`plot_value`), so the Rust engine and GPUI take it as it is. Its Qt half moved out of the node file: `PLOTSTYLE`, `ZoomBoxViewBox` and `ThemeAwarePlotWidget` now live in `weave/widgets/theme_plot.py`, which `spec_render` imports on first use, and the node file has no Qt imports. The two node-side hooks became generic in `spec_render`: a widget that raises its own context menu (`handles_own_context_menu` plus `context_menu_requested`) gets the weave widget menu, and a widget with `attach_node(node)` is handed its node, which the plot uses to tint its Ctrl+drag zoom box in the header colour. The old `plot_data` binding was `TRANSIENT`, never saved, so the saved-state signature was recorded again; the declaration signature is unchanged.
  - Then `code` (4): the viewer, the source editor, the edit node and the diff. Each takes its highlighting from a `language` input (a name, an alias or a file name such as `main.rs`), so all four are dynamic on `language`: the one fact is the resolved name, and the `Code` editor or the code / diff `Display` is declared in it (unconnected, Python). A new language updates the editor in place and keeps its text. A diff display now carries a `language` too. The editors keep the saved `internal_code` key; their hand-written `code_content` copy and top-level `language` are gone (`legacy_facts` reads that language, so old graphs keep it). The diff's fixed `fromfile` / `tofile` / `context_lines` became class constants. `make_unified_diff` moved to the Qt-free `weave/library/code/unified_diff.py`; `CodeWidget` re-exports it. Both signatures were recorded again.
  - Then `file_keyword_search` (1). It is `THREADED_MANUAL`: the Search Files action runs it. The keyword and the character limit are a `Text` and an `Int` backing the inputs of their names, and the status line and progress bar, fed before by a cross-thread signal, are a `Display` and a `Progress` written from `compute()` (still throttled to 20 updates a second). The search helpers (`is_text_file`, `extract_context`, `truncate_to_words`) are module functions now. Both signatures are unchanged. In Qt the button lost its search icon: `Action` declares no icon. GPUI gives an action the icon Qt's `SyncButton.SEMANTIC_MAP` has for its label, so a label in the map shows its icon there.
  - Held back with `file_tree`: `file_permission` (Permission Downselect) shows the same `PermissionFileTreeWidget`, so it waits for the same new kind. The two sync button galleries stay hand-written too: like the two examples, they exist to show Qt's `SyncButton` / `SyncToolButton` icon mapping. They are generated from the widgets' own `SEMANTIC_CATEGORIES`, and a node-wide collapse switch and an icon-only grid have no declarative equivalent. This finished the core library at 40 converted and six held back; the permission tree (below) brought it to 42 converted and four held back on purpose.
  - NumPy plugin, first batch: `unary_math`, `reduction`, `logic`, `array_ops` and `linalg` (1 each), the same shape as the pilot `arithmetic` node: an op choice, an output dtype and a status line written through `ctx.display` instead of a cross-thread signal. `logic`'s Scalar B backs input B. The unused `result_changed` signals are gone. Three keep both signatures; `logic` and `linalg` registered their choices as `str` rather than `string`, the same saved values, so they were recorded again.
  - Second batch: `list_to_array`, `complex_combiner` (1 each) and `constant` (2). `complex_combiner`'s Real / Imag Fallback back the inputs of their names. The two constant nodes share their compute through a mixin. Their choice lost its disabled section headers ("── Quantum ──" and the like), since a `Choice` has no disabled entries; the stored keys are the same. Fixed on the way: `ListNormalizer._walk_shape` dropped its `messages` argument on recursion, so every nested list failed with a `TypeError` and the node showed only "Error:". The combiner keeps both signatures. `list_to_array` registered its choice as `str`, and the old static scan saw no widgets in the constant subclasses (they inherited them), so those three were recorded again; their saved values are unchanged.
  - Third batch: `array` (1) and `statistics` (2). `array` is dynamic on `dims`, a control that also backs an input of its name; `structure()` declares one `dim_N` size control and input per dimension, and `legacy_facts` reads the old `numpy_array_node.num_dims` (the sizes come back from `widget_data`). Its fill value is shown through `show_when` for Full, replacing `bind_visibility`. The Advanced Statistics node is dynamic on its input, like the slicer: the fact is the array's `ndim`, and the axis control is ranged `-1..ndim-1` (-1 = flat; the "None (Flat)" special text has no declarative equivalent, so the label says it). The old node saved no shape, so `legacy_facts` makes room for the saved axis. Both statistics nodes show Percentile through `show_when`; it was registered `BIDIRECTIONAL` with no input behind it, so it is a node-local control now, as with the slicer. All three saved-state signatures were recorded again (same saved values; the array's `dims`-driven rows are a dynamic part now); the basic node keeps its declaration signature.
  - Fourth batch: `histogram` (2), `correlation` (3) and `rolling` (2). The axis that follows the input is now one mixin, `AxisFollowsInput` (`plugins/numpy/axis_facts.py`), shared by Advanced Statistics, Unique and both rolling nodes; a class sets whether -1 means flat, the label, and a `show_when` (Unique shows its axis only for Specific Axis). Histogram's bin count and custom range were `BIDIRECTIONAL` with no input behind them, so they are node-local controls shown through `show_when`, as is the rolling window. The rolling nodes no longer raise the window's maximum to the axis length; `compute` clamps the window instead. The correlation nodes' `_auto_disable` on B is dropped (it changed nothing), and "scipy missing" is a status from `compute`. The lint's static scanner did not follow mixin bases, so a definition whose `structure()` lives in a mixin looked static; `resolve_inheritance` now collects helper mixins (never `NodeDef` itself), which also corrected the four code nodes' signatures (`_FollowsLanguage`). The correlation nodes keep both signatures. Histogram keeps its declaration signature; its saved-state signature, and Advanced Statistics' (now through the mixin), were recorded again. Unique and the rolling nodes were recorded again for both (same saved values; the axis is a dynamic part now).
  - Fifth batch: `outlier` (3) and `hypothesis` (3), all six dynamic on their input through `AxisFollowsInput`. The Z-score and IQR filters share one `compute` through a small mixin and differ only in their bounds. The Z-threshold, IQR multiplier, fill value and T-test population mean were `BIDIRECTIONAL` with no input behind them, so they are node-local controls; the fill value, population mean and equal-variance choice show through `show_when`, as does the Normality Test's axis (D'Agostino only). ANOVA keeps `node_version`/`node_state_api` 2 and its `migrate_state` ("Group A" → "A"), which `NodeDef.metadata()` copies onto the canvas class; its axis follows input A. "scipy missing" is a status from `compute`. All six signatures were recorded again (same saved values; the axis is a dynamic part now).
  - Sixth batch: `signal_generator` (2) and `range_nd` (1). Every signal parameter is an input with a fallback control of its name; each row shows only for the signals that use it, through a `show_when` with several values derived from the old visibility map (the 2-D row shift wherever a phase applies). The signal list drops its category headers, as `Choice` has none; the saved values are the item data (`"sine"`), as before. The old nodes generated only sine, cosine, square, rising sawtooth, triangle and white noise; every other listed signal gave the offset alone. Both nodes now generate all 18 from one shared `_shape`: falling sawtooth, unipolar pulse, a step at the phase's fraction of the window, ramp, exponential rise/decay with `width × T` as time constant, Gaussian and Sinc envelopes centred in the window around a `frequency` cosine, linear and exponential chirps sweeping `frequency` → `f_end`, and pink noise (white noise coloured to 1/f by FFT, unit variance). The 2-D node now also uses `width` and `f_end`, which it showed but ignored. `range_nd` is dynamic on `dims`, like `array`: `structure()` declares Start/Stop/Step/Num per dimension under the old names ("Start 0", ...), Step shows for arange and Num for linspace, and `legacy_facts` reads `range_nd_meta.num_dims`. Its custom `get_state`/`restore_state` is gone (the values come back from `widget_data`). All three signatures were recorded again; the signal generators' old widgets declared no datatypes.
  - Seventh batch: `tableview` (1). The node displays the array itself on a `Display(format="table")`; nothing is turned into text cells, and nothing is cut. A table display now takes either rows (a list, or `{"columns", "rows"}`) or array data (bare, or as the `"rows"` of that dict), read through a `TableSource` (`weave/widgets/table_source.py`, no Qt) that reports the size and headers and formats only the cells asked for, laid out as the old Qt model did (a scalar as one cell, 1-D as one column, trailing dimensions flattened into columns; floats as `.6g`, everything else `str`). In Qt the display is `TableDisplayWidget` (`weave/widgets/table_display.py`), a `QTableView` over a model on that source: it keeps the array as given and paints only visible cells; the editable `Table` control keeps `TableValueWidget`. The saved state is the hand-written node's (one display, no controls), so the state signature is unchanged. `NumpyTableWidget` stays for the Polars table it mirrors and its property test. This finishes the NumPy plugin: every node in it is a definition.
  - Table displays read by window, across the control API (`weave-control 1.1-draft`). In Rust a NumPy array a node displays is already the engine's `Value::Array` without a copy (`weave-py`'s `from_numpy`). Under the draft, `node.describe` reports a table display holding an array as `{"$table": {rows, cols, shape, dtype, columns}}` and never sends the array; the new `node.table` returns the cells of a window (`row`/`rows`, `column`/`columns`) as the text the Qt view shows (`weave-control/src/table.rs`; element text in `weave-array/src/text.rs`, Python's `.6g` and `str`). Hand-built rows stay inline and read through `node.table` too. A 1.0 client still gets every display whole. GPUI reads live display values: `NodeView::displays` keeps `node.describe`'s `displays` and `Form::with_displays` puts them over the defaults; an array table stays its `$table` summary (marked with the describe that read it, so a new array the same size still redraws) and GPUI shows it in a lazy lace table (`ItemModel::lazy_table`, lace v0.0.5): the view asks for the rows it is about to draw and GPUI reads them with `node.table` (`CanvasView::table_window`), a bounded cache in the model; a new array keeps the view and its scroll. Not covered: a process node's displays still cross the worker pipe pickled, like its outputs; and a table with very many columns still draws every column of the rows on screen.
  - Polars plugin, first batch: `tableview` (1), the NumPy table's counterpart. The frame itself is the `Display(format="table")` value. `table_source` now checks for a Polars DataFrame before an array (a frame has `__array__`, so it would have gone through NumPy and lost its column names): a `FrameSource` reads a window with `slice` + `select` and keeps the frame's own column names, with a missing value shown as `null`, as the old model showed it. The hand-written view's footer ("2 rows × 1 cols", or "empty") is a second `Display`, `shape`. The wire still does the converting (the casts to `DataFrame` run ahead of `compute`, and a frame polars refuses is a `PortCastError` naming the wire); `compute` converts only in a session with casts off, and shows nothing for text. A disconnected input clears the table, as before. The saved-state signature was recorded again (the input's role is now written out; same saved values); the declaration signature is unchanged. `PolarsTableWidget` stays for its property test. Not covered: in Rust a DataFrame is an opaque Python value, not the engine's array, so `node.describe` does not summarize it as a `$table` and GPUI does not show its cells yet.
  - `Path(history=N)`: a path control can keep the last *N* paths (newest first), per node, saved with the graph (decided: per node, not app-wide). A path joins the list when picked in the dialog or the list, or when typing ends. Python: `fields.remember_path` / `histories_from_state`; Qt renders a `PathHistoryPicker`; headless has `set_param(..., remember=True)`. State: `path_history: {control: [paths]}`; the hand-written Excel nodes' plain list is read into the first history control. Rust: `ParamSpec.history`, `Param.recent`, `Engine::remember` / `set_recent` (remembering dirties nothing), saved by both file formats; lint WL128 rejects `history` on a non-path control. Control API: `node.describe` param rows carry `recent` for a history control, and a new draft method `param.remember {uid, name, path?}` (1.0's `param.set` is frozen) returns `{"recent": [...]}`. GPUI: a history path's field is an editable Lace `ComboBox` from the start, as Qt's `PathHistoryPicker` is: its list holds the recent paths, newest first, and picking one sets it. (It began as a "▾" menu beside the browse button.)
  - Polars plugin, second batch: the Excel Reader and Writer (2), each file field with `history=12`. The reader is threaded, the writer threaded-manual with a Save action. A failed run shows `Failed: <why>` in Info (the hand-written nodes' `compute_error` hook) and still fails the node. Saved graphs load: the values keep their names, and the old `path_history` list lands in the file field's history. The saved-state signatures were recorded again: the backing controls are now written as bidirectional, the path's datatype as `string` and the widget as `PathPickerWidget` (the lint's static signature does not tell a history picker apart). Not covered: GPUI's file dialogs take no filters.
  - The permission tree, and with it `file_tree` (Select Files) and `file_permission` (Permission Downselect) as definitions. A new value kind, `permission_tree` (`PermissionTree` in `weave.spec`): its value is a list of `{"path", "mode"}` rules (blocked / read / read_write); a rule covers its subtree and the longest matching rule wins. The rules live in the Qt-free `weave/library/file_access.py` (also `scope` and `downselect`); `weave-view`'s `permissions` module is the same logic in Rust. Decided: the node gives the tree its folders through `ctx.display("<control>", {"roots": [...], "ceiling": null | rules})`, a display of the control's own name, so the scope is per run and never saved. With a ceiling (the downselect's upstream grant) a path with no rule keeps its grant and a click cycles only up to it. Qt: `PermissionFileTreeWidget` moved, unchanged, to `weave/widgets/permission_tree.py` and gained `set_scope` / `scope`; `spec_host` routes the display there. Rust: the kind in weave-core (`CONTROL_KINDS`, `VALUE_KINDS`, `ACCESS_MODES`), WL126 checks a default's rules, and `Widget::PermissionTree { scope }`, its scope from `Form::with_displays`. Decided: GPUI lists folders through a new draft control method, `fs.list {uid, name, path}` (`weave-control/src/fs.rs`). It answers only for a folder that is one of the roots the node's own display names, or inside one; the path and the roots are resolved on disk first, so no spelling (`..`, a link) reaches outside them. Entries come back folders first, hidden ones left out, each under the path as asked so it keys the same rules. GPUI: a lace tree with the roots listed and open; a folder below lists when first opened (a stand-in row until then). The model's own tri-state spreading is off: a click cycles that path's mode (`permissions::click`), every box is repainted from the rules, and the rules are sent. Saved graphs load: the values keep their names (`path_modes`, `ui_state`) and the old root history (`path_history`, a plain list) lands in the folder field's history. FileSelectorNode's saved-state signature was recorded again (the folder field is a `Path` now, and the hand-written state hook is gone); both declaration signatures were recorded again. Not covered: Qt's tree still reads the disk itself (`QFileSystemModel`); GPUI shows no mode legend; and paths compare as written (no case folding), which matches what the host lists.
  - The permission tree's set menu, by level, in both renderers. With a row selected: "Set “name” and Below to Read", "… to Read + Write" and "Block “name” and Below". Always: "Set All to Read", "Set All to Read + Write" and "Block All" over every root. Then "Copy Path". A level is set as one rule on that path, and the rules under it go, so files made there later follow it (`set_subtree`; "all" is that for every root, `set_all`). Every entry is capped at the ceiling as it is set, and an entry the ceiling allows nowhere at its level is greyed out. The same entries come from `file_access.menu_entries` (Qt) and `field_menu::access_entries` (Rust). Qt's set-all used to write uncapped rules; it is capped now too. GPUI: the field menu carries the selected row (`MenuTarget::Field { row }`), and a set repaints the tree in place, as a click does, so opened folders stay open. Tests: `weave-view` `a_level_is_set_as_one_rule_capped_at_its_ceiling` and `a_permission_tree_sets_a_level_or_everything_within_its_ceiling`; `weave-gpui` `a_permission_trees_menu_sets_a_level_or_everything_and_keeps_folders_open`; `test_file_tree_widget.py` (read-only ceiling, level entries, greyed entries).
- **A resident worker mode: done.** A worker used to build a fresh instance for every compute and restore its state. A node that loads a model or opens a file needs to keep a live object between computes.
  - **Opting in.** A `NodeDef` sets `resident = True`. This is a flag, not a new `Execution` member, so it combines with any mode. The declaration carries `"resident": true` (`Declaration.resident` in weave-core).
  - **The contract.** `weave-node 1.2-draft` is in the table, process binder only. It holds the 1.1 WIT unchanged plus `process.md` with two additions:
    - a compute of a resident kind names the node's `instance`;
    - a new `release {instance}` message.
  - **Binding.** A process whose hello names a newer minor now serves an older bound revision (`process::speaks`), so the worker says hello with 1.2 under `WORKER_REVISION` 1.1. The revision test now accepts a minor that adds only protocol messages.
  - **The worker** (`weave.sdk.worker`):
    - It keeps instances by number and builds one on its first compute.
    - It restores the host's state only when that state differs from the one the instance last had (an undo, a loaded file).
    - `cleanup()` runs on `release`, and on `bye` or end of input.
  - **Rust** (`weave-provider`):
    - Every `PluginKernel` has a lifetime number. It calls `Backend::compute_for` (the default is plain `compute`) and calls `Backend::release` on drop.
    - `ProcessBackend` pins one process per resident node, so a model's runtime stays in its own process and nodes never queue behind each other. Deleting the node sends `release` and `bye` off-thread.
    - A crash starts a new process on the next compute, which builds the instance again from the state.
  - **Test:** `tests/test_sdk.py::test_a_resident_node_keeps_its_instance_in_a_worker_of_its_own` checks four things: the same instance and pid across computes, another node in its own process, a plain node built anew for every compute, and `cleanup` on delete.
  - **Not covered:** the Qt canvas's `Execution.PROCESS*` pool (`process_pool.definition_compute`) still builds a fresh instance each time. In-process hosts already keep a live instance.
- **M4.4: an engine-driven pull for the Qt canvas (conditional).**
  - **Where the gap is.** In GPUI the pull loop is Rust already: `weave-core` plans and runs it, and Python nodes are worker jobs inside it. On the Qt canvas, Python still drives the pull node by node (`DataFlowCore.request_data` → `EngineLink.begin_gathered` → job → release). That costs about 3 µs per node in Rust-boundary round trips (M1 status).
  - **The fix.** Add `Engine.pull(target)`. It runs the plan, the gathers and the flag updates in Rust and calls back into Python once per node, only for nodes whose `compute` is Python. The Python side keeps the hooks that must still run: `on_evaluate_finished`, `set_dirty` for scheduling, and the UI signals. They run batched after each node's job, not around it.
  - **Status: expected to be dropped, so ask before starting.** The goal is for GPUI to replace Qt completely (M9), and that retires this path, so the work would be thrown away. It stays listed only as a fallback if the Qt app has to remain the main host for much longer. When the plan reaches it, ask the owner how to proceed. Don't start it by default.
- *Done when:* the bundled library and plugins run in workers with no PySide6 imported.

### M5 — C/C++ and TypeScript SDKs (3–4 weeks)

Each SDK must reach parity with the Rust one: **scaffold, build, check (tiers 1–3), conform, and the same examples-as-conformance cases**.

- **C/C++:**
  - **`weave_node.hpp`**, a header-only layer over `weave_node.h`:
    - declare ports and controls in one struct, with a compute callback;
    - an Arrow C Data view for arrays;
    - a macro that emits the six exported functions and the declarations.
  - **One CMake template** builds both targets:
    - a native library (MSVC/clang/gcc);
    - a WASM component (wasi-sdk clang + `wit-bindgen-c` bindings + `wasm-tools component new`).
  - **Tier 3 checks:** clang-tidy and sanitizer builds in place of Clippy.
- **TypeScript:**
  - **`@weave/node`**, a typed `defineNode({ inputs, outputs, controls, compute })` that emits the declaration from the types.
  - **Built** with jco/ComponentizeJS into a `weave:node 1.1` component.
  - **Spike first:** measure component size, cold start and compute overhead on two small nodes, as P5d did for componentize-py, and record the verdict.
  - **Typed arrays** map to the contract's array type.
  - **Scope:** TS is for logic and glue nodes (npm libraries without Node APIs). Heavy numeric work goes to Rust/C++, and review can suggest moving a slow TS node there. AssemblyScript is not planned; reconsider only if users ask for fast TS-syntax kernels.
- **One build driver in Rust.** The scaffold/build/check logic lives in Python today (`weave.sdk.rust`). Move it into a Rust CLI, **`weave-dev`** (`scaffold`, `build`, `check`, `conform`, `write-set`), shared by every language. That way the Rust app can build nodes without Python, and `weave.sdk` becomes a thin wrapper over it.

*Done when:* the same reference node, written in Rust, C++ and TS, passes the same conformance cases in all three, as a WASM component, and as a library where the language allows it.

### M6 — Silk writes nodes and functions in Weave, as WASM (4–6 weeks)

This extends P6 from "an agent writes a Rust node" to "an agent or a person writes any supported language in the app".

- **WASM is the default target** for anything written in Weave. It loads into the project's `scratch` set, tagged unreviewed and sandboxed by grants. P6's gate is unchanged: nothing reaches the loaded scratch set before the person's yes, and the build must match the proven digest.
- **Generalise P6:**
  - `node_dev_*` takes a `language` (rust, c, cpp, ts, python);
  - it calls `weave-dev` for scaffold, build and check;
  - the Python reference stays the oracle for the proof.
- **Functions, not only nodes.** A small `weave:fn` WIT world: named, typed pure functions that are not graph nodes. Uses:
  - expression nodes and code nodes call them;
  - Silk's tools call them;
  - any one of them can be wrapped as a node automatically.
  
  They share the scratch → review → promote path.
- **The editor in the app.** The M3 `code` kind plus an editor panel. Language servers (rust-analyzer, clangd, typescript-language-server) start on demand. Build errors show as findings at `file:line:col`, as `weave.sdk.rust.build` already reports for Rust.
- **Toolpacks.** Compilers don't ship in the installer. On first use, the app fetches a pinned pack per language into a cache, the way `uv` fetches Python:
  - a minimal Rust toolchain with the wasm target;
  - wasi-sdk;
  - jco with its JS engine;
  - componentize-py.
  
  An offline bundle is available for air-gapped installs.
- **Where Silk runs.** Silk's runtime (`functions/`) is GUI-free Python. In the Rust app it runs as a **long-lived Python service** on the bundled runtime, started by the shell. It drives the document over the control API/MCP it already uses. Its docks render in GPUI through M3's kinds later.

*Done when:* in `weave-gpui.exe`, Silk takes a spec, writes a TypeScript or C++ node, proves it against a Python reference, and the person approves it. It then hot-loads as an unreviewed WASM node, can be promoted, and is rebuilt as a native library.

### M7 — Compile a graph to native code (4–8 weeks, staged)

`weave-dev build GRAPH --target exe|lib|node|wasm` generates a Rust crate from a saved graph and builds it.

1. **Bundle (first).**
   - The crate links `weave-core` and every kernel the graph uses:
     - Rust crates directly;
     - C/C++ via `cc`/CMake from their SDK source;
     - WASM-only kernels (full TS, componentize-py) embedded as wasmtime AOT (`.cwasm`) with a minimal runtime.
   - The graph is embedded. Its unconnected inputs and outputs become the artefact's interface:
     - CLI flags and stdout/JSON for `exe`;
     - a C API for `lib`;
     - a WIT world for `wasm`.
   - **Python nodes:**
     - the `native` target refuses them and names them;
     - `--with-python` bundles the runtime and runs them as workers.
2. **Graph as a node.** `--target node` emits a `weave-node 1.1` component, so a compiled subgraph loads back into Weave as one node. Group → compile → reuse.
3. **Fuse (later).**
   - For static graphs (no dynamic shape, no actions), emit straight-line calls in topological order instead of the scheduler.
   - Use LTO across kernels, keep the engine's parallel branches as `rayon` joins, and benchmark against the engine.

*Done when:* a graph of Rust and C++ nodes builds to a standalone exe with no Weave install. It gives the same outputs as in the editor (the conformance cases run against both), and the same graph also loads back as a node.

### M8 — One installer (2–3 weeks)

- **The `weave-gpui` app folder:**
  - `runtime/python` (python-build-standalone);
  - `runtime/site-packages`, from a lockfile via `uv`;
  - bundled plugin sets;
  - `weave-dev`;
  - no PySide6, once M4 is done.
- **Packaging:** cargo-packager or cargo-dist builds MSI/NSIS, `.app`/dmg (every bundled `.so`/`.dylib` signed for notarization) and AppImage/deb.
  - **Full** installer: with the Python runtime.
  - **Slim** installer: Rust-only, with `uv` built in, which fetches the runtime the first time a Python set is used.
- **Plugin sets** declare their Python dependencies. The app builds one environment per set from a shared `uv` cache, so sets can't break each other. Heavy runtimes (ONNX) only ever load inside their own worker.
- *Done when:* a clean Windows machine with no Python installs one package and runs a mixed Rust/Python/WASM graph.

### M9 — GPUI becomes the default (a decision)

- **Switch** when M2's round trip, M3's no-opaque lint and M4's coverage hold for the bundled set.
- **Qt app:** becomes `weave-qt` for one or two releases, then goes into maintenance.

---

## 5. Rules throughout

- **One declaration model, one compute contract.** Every language and both renderers implement `weave-declaration-1` and `weave-node 1.x`. No GPUI-only kinds, no language-only features. A contract change is a new frozen revision in `weave-contracts`.
- **Sandbox by default, native by review.** Unreviewed code (agent or person) runs as WASM. Libraries load only signed-off builds, as today.
- **The control API is the seam** between the shell, Silk and any remote front end.
- **Pin the GPUI stack.** Exact `gpui-kit` and `lace-gpui` revisions. A gpui-kit upgrade goes into Lace-gpui first.
- **Weave owns the floors** for `weave_rs`, `lace-gpui`, toolpack versions and the bundled Python.
- **ONNX and other heavy runtimes never load in the shell.**

## 6. Risks

| Risk | Mitigation |
|---|---|
| gpui-kit churn | Exact pins; Lace-gpui upgrades first; the GPUI shell tests are the gate |
| TS in WASM is heavy (an embedded JS engine per component) or slow | M5 spike first and record a verdict; keep TS to logic/glue; promote hot nodes to Rust/C++ |
| C/C++ libraries are unsandboxed and can crash the app | Libraries only after review; unreviewed C/C++ runs as WASM; sanitizer builds in tier 3 |
| Toolpacks are large (wasi-sdk, Rust) | Fetched on first use, cached and pinned; not in the installer |
| Two renderers drift | The both-renderers rule; one fixture rendered by each in tests |
| Compiled graphs diverge from the editor | Conformance cases run against both; one engine crate in both |
| Silk's agent docks are large Qt apps | Silk's runtime runs as a service first; the docks move last |

## 7. Decisions needed

1. ~~**`modern-look`**~~ Decided: Weave follows Lace-gpui `main`; `modern-look` is not merged for now.
2. ~~**TypeScript route**~~ Decided: ComponentizeJS only (full TS as WASM components). No AssemblyScript for now.
3. **Native compile scope for Python nodes:** refuse them, or bundle the runtime (`--with-python`). The plan offers both behind a flag.
4. ~~**Silk in the Rust app**~~ Decided: a Python service on the bundled runtime for now; a port of its runtime to Rust is expected soon. Keep Silk's seam to Weave on the control API/MCP only (no in-process Python hooks), so the port replaces the service without touching the shell.
5. **Custom GPUI components (M3b):**
   - Are extensions compiled into the app only (as planned), or also loadable at run time?
   - May a node replace its whole body, or only add below its form?
   - Should a custom kind's fallback row be read-only, or a raw JSON editor?

## 8. First steps

1. Lace-gpui: tag `v0.0.3` on `main` as it is.
2. Bump the pin, add `lace-widgets`, and build `weave-gpui` with plugins and WASM.
3. Spike M2: the shell calls `set_python` on a local runtime and runs a mixed Rust + Python-worker graph.
4. Spike M5: one reference node in C++ (library + WASM) and TS (ComponentizeJS), measured like P5d.
5. Count custom-widget use in the manifest to set M3's order.

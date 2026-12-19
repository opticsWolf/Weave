# 03: Weave findings (per crate)

References point at Weave `main`@`7fb4a28`. Severity: **H** high, **M** medium, **L** low.
Each crate covers:
- **Purpose / SoC**: does the unit do one thing?
- **Smells**
- **Bugs / risks**
- **Inefficiencies**

---

## 1. `weave-core`

**Purpose.** The graph engine, the document, history, declarations and built-in kernels. These are the right contents for a core crate. Internally, two types carry almost everything.

### 1.1 `Engine` is a god class (M)

- `crates/weave-core/src/engine.rs:426`.
  - 3,016 lines; 153 `pub` items in the file.
  - CodeRadar god-class score: WMC 453, CBO 8. It also has the highest smell count in the core (39).
- Its `impl` covers at least ten responsibilities:

  | # | Responsibility |
  |---|---|
  | 1 | Nodes and wires |
  | 2 | Kernel reloading |
  | 3 | Params |
  | 4 | Host state |
  | 5 | Hooks |
  | 6 | Dynamic shape (facts and structure) |
  | 7 | Dirty propagation |
  | 8 | Lazy pull (`gather_inputs`, nesting depth 8) |
  | 9 | Three-step evaluation (`prepare` / `finish`) |
  | 10 | Whole-graph operations |

- **Suggested split**, keeping `Engine` as a façade:
  - `Topology`: nodes, wires, uid index.
  - `Scheduler`: dirty set, topo order, prepare/finish.
  - `ShapeHost`: facts, structure, hooks.
  - `ParamStore`.

  Each piece is already a contiguous section of the file, so the split is mechanical.

### 1.2 `find_uid` is O(n) (L/M)

- `engine.rs:877` scans `nodes` linearly. Every uid-addressed RPC goes through it: `node.set`, `node.get`, `node.press`, and most `graph.apply` ops.
- A `graph.apply` batch of k ops over n nodes costs O(k·n).
- **Fix:** keep a `HashMap<Uid, NodeId>` in `Engine`, maintained by `add_node`, `remove_node` and load.

### 1.3 Tombstones are never compacted (L)

- `remove_node` (`engine.rs:622`) sets `nodes[id] = None`. Nothing ever compacts the vector.
- Long interactive sessions, and agents that build and delete nodes in loops, therefore grow `nodes` without bound. Every full scan (topo order, `find_uid`, serialisation) pays for the holes.
- **Fix:** periodically compact with id remapping, or use a slab or generational arena.

### 1.4 `Document` (M)

- `document.rs`: 1,428 lines plus `persist.rs` (1,092 lines). WMC 104.
- `Document::apply` is 195 lines with cyclomatic complexity 32. It is one `match` over op kinds.
- `disconnect` and `set_title` are type-2 clones (`document.rs:712`, `:743`).
- Acceptable as is. A per-op `impl Apply for OpX` would make new ops cheaper to add.

### 1.5 Small duplication inside the crate (L)

- `native_decl` appears twice, character for character: `kernels/core.rs:125` and `kernels/math.rs:528`. Move it to `kernels/mod.rs`.
- `History::undo` and `History::redo` are 84% similar (`history.rs:604`, `:619`).
- `Role::parse` and `NodeState::parse` are near-clones (`node.rs:44`, `:84`). So is `CompileTarget::parse` in weave-dev. A tiny `FromStr` derive macro, or `strum`, would remove all three.

### 1.6 Stale comments (L)

- Several doc comments still point at `weave/engine/dataflow.py` and other deleted Python files as "the reference".
- The behaviour is now defined by the Rust code and its tests, so these comments mislead readers (see [05 §4](05-CROSS-CUTTING.md#4-documentation-drift)).

---

## 2. `weave-control`

**Purpose.** The single control seam: JSON-RPC and MCP, `Session`, `Flight`, the server, and `$table` windowing. It is **also** the catalog composition root (default features `stdlib`, `numpy`, `polars`, `wasm-fn`). That is two concerns in one crate.

### 2.1 Per-request spec rebuild (H, perf)

`Control::specs()` (`lib.rs:1074`) builds a fresh `Vec<MethodSpec>` on every call. That means about 60 specs, each with JSON-schema `Value`s, plus the draft specs when drafts are on.

It runs several times per request:

| Site | What it does | Cost |
|---|---|---|
| `lib.rs:1194` (`call`, after dispatch) | `self.specs().iter().any(\|m\| m.name == method && !m.read_only)` | one full rebuild |
| `lib.rs:1205` (`dispatch`) | `methods::is_draft(method)` → `draft_method_specs()` (`methods.rs:539`) | one draft rebuild when drafts are off |
| `lib.rs:1247` (`dispatch`) | the same `read_only` test again | one full rebuild |
| `lib.rs:188` `is_builtin_namespace` | rebuilds both lists | only at `register_namespace` time (`:210`), so it is fine |

So each RPC allocates and drops the whole method catalogue two or three times, just to read `read_only` and `draft` flags.

This matters for:
- Silk agents that drive graphs through `WeaveControlClient`;
- `events.take` polling;
- MCP tool loops.

**Fix:** a `static SPECS: LazyLock<HashMap<&'static str, MethodSpec>>` (and one for drafts), with `fn spec(name) -> Option<&MethodSpec>`. `specs()` can still return a clone for `rpc.discover` and MCP `tools/list`.

### 2.2 `Control::dispatch` and the fat `Session` trait (H, maint.)

- **`dispatch`** (`lib.rs:1204-2160`):
  - 954 lines, cyclomatic complexity 166, 29 `return`s, nesting depth 7.
  - It is the largest function in either repo.
  - Every method's parameter parsing, validation, session call and result shaping is inline.
- **`Session`** (`lib.rs:250`) has about 30 methods with default bodies, most returning "unsupported".
  - Implementers (`NativeSession`, and test fakes) cannot tell from the type which methods they must provide.
  - `Session::undo` and `Session::redo` are type-2 clones (`:274`, `:286`).
- **Suggested shape:**
  1. A `Method` trait (`fn name()`, `fn spec()`, `fn call(&self, &mut Control, &mut dyn Session, Params) -> Result`), with one type per method family (`graph.*`, `node.*`, `session.*`, `plugins.*`, `fs.*`, `view.*`).
  2. A registry built once, which also fixes §2.1.
  3. Splitting `Session` into capability traits (`GraphSession`, `PluginSession`, `FsSession`, …) and exposing them through `fn plugins(&mut self) -> Option<&mut dyn PluginSession>`.

  Namespaced methods (`register_namespace`) already work this way. The built-ins should follow the same pattern.

### 2.3 TCP server (H, security)

See [05 §3.1](05-CROSS-CUTTING.md#31-tcp-control-plane). In summary:
- `server.rs:93` `listen_tcp` binds whatever `--tcp` address it is given.
- It has no authentication.
- It spawns a reader thread and a writer thread per connection.
- It reads with an unbounded `BufReader::lines()` (`:286`).

### 2.4 Composition root inside the RPC crate (M)

- Because `weave-control` default-links stdlib, numpy, polars and the wasm function runner, any crate that only needs the RPC types or `Control` pulls in `ndarray`, `realfft`, `statrs`, `calamine`, `rust_xlsxwriter` and wasmtime. Examples: `weave-view`, `weave-gpui-ext` in its dev-deps.
- **Fix:** either
  - move `host_catalog()` to a thin `weave-host` crate that front ends depend on; or
  - flip the default features off and enable them in `weave-gpui`, `weave-dev` and `weave-control`'s own binary.

### 2.5 Live channels are unbounded (L)

- `flight.rs:97-98` uses `std::sync::mpsc::channel()`.
- A kernel that streams faster than the UI ticks grows memory without limit until `Flight::step` drains it.
- The Silk path coalesces (`weave-silk/src/live.rs`), but plain `Context::stream` does not.
- **Fix:** use `sync_channel(N)` with drop-oldest for progress/display, or coalesce per (node, display name) the way `CoalescingDetachedLive` does.

---

## 3. `weave-view`

**Purpose.** The toolkit-free view model. Mostly good: canvas, geometry, form, groups, minimap, panels and search are separate modules.

### 3.1 Smells

| Smell | Detail |
|---|---|
| `subway.rs` wire router (2,188 lines) | - `assign_lanes`: 239 lines, cyclomatic 38.<br>- `astar`: **13 parameters**.<br>- `nudge_overlaps`: nesting depth 8.<br>- A `RouteCtx` struct would remove the parameter list. |
| `CanvasView::pointer_up` / `pointer_move` (`canvas.rs`) | Cyclomatic 45 and 33. Interaction modes (drag, wire, marquee, resize) are encoded as nested `if`s. An explicit `enum Gesture` state machine would flatten them. |
| `GraphModel::stale` (`graph.rs`) | Cyclomatic 42, nesting depth 8, 147 lines |
| `form.rs::field` | Cyclomatic 38. `Form` / `Field` are brain-method classes (WMC 59 / 58). |

### 3.2 Layering

- `weave-view` depends on `weave-control`. That is fine for the client.
- But `form.rs:245` re-implements `is_extension_control_kind` (the third copy, see [05 §1](05-CROSS-CUTTING.md)) instead of using `weave_core::declaration::is_extension_control_kind`, which it can already reach transitively.

---

## 4. `weave-provider`

**Purpose.** Out-of-tree node backends. The split into `wasm.rs`, `library.rs`, `process.rs`, `kernel.rs`, `conform.rs`, `prove.rs` and `function.rs` is clean.

### 4.1 Findings

| Sev | Finding | Where |
|---|---|---|
| M | `on_action` / `on_finished` are near-identical in every backend: `WasmBackend` (99%, `wasm.rs:1174/1202`), `ProcessBackend` (99%, `process.rs:644/671`), `LibraryBackend` (96%, `library.rs:515/549`). The same pair is cloned in the SDK and in `worker.py`. One generic `fn hook(kind: HookKind, …)` per backend would halve the surface. | listed |
| M | `wit_value_10/11/13` and `from_wit_10/11` (`wasm.rs:801-853`) are per-contract-revision copies. A macro, or a trait over the generated bindings, keeps the revisions in step. | `wasm.rs` |
| M | Trap classification by string matching. `WasmBackend::trap_text` (nesting depth 8) inspects error text to tell timeouts, OOM and cancellation apart. Silk's `silk-tools/src/wasm.rs` does the same independently. This breaks on wasmtime upgrades. Match on `wasmtime::Trap` / `anyhow::Error::downcast_ref::<Trap>()` instead. | `wasm.rs:782`ff |
| M | **Host depends on the guest SDK.** `weave-node` is a normal dependency. The host should depend on `weave-contracts` (types and WIT) only. The SDK should depend on the contracts, not the other way round. | `Cargo.toml` |
| L | `conform_backend` (`conform.rs`): 173 lines, cyclomatic 52, nesting 8. Splitting it into a table of `Check` structs (each WL code becomes a function) would make adding WL codes trivial. | `conform.rs` |
| L | `bundled_python` (`process.rs:82`) still resolves `runtime/python`, but the installer explicitly ships no Python. Either document it as "if present" or remove it. | `process.rs:82` |
| L | `cb_display` / `cb_stream` C callbacks are type-2 clones (`library.rs:312/329`). | |

---

## 5. `weave-plugin`

- `manifest.rs::parse` is 285 lines with cyclomatic complexity 65.
  - It is a hand-written TOML-to-struct walker with inline validation.
  - **Fix:** `#[derive(Deserialize)]` with `#[serde(deny_unknown_fields)]`, plus a separate `validate()` pass that emits the WL findings. That would shrink it to about 80 lines and separate parsing from linting.
- `resolve.rs::resolve` / `visit` has nesting depth 9 and 7 parameters. It is the dependency resolver, and an explicit work-stack struct would help.
- `Host` (`lib.rs`) is a brain-method class (WMC 79). `Capabilities` (WMC 48) is fine.

---

## 6. `apps/weave-gpui`

**Purpose.** The desktop shell. In practice `WeaveWindow` *is* the application. `lib.rs` is 5,831 lines and has 93 smells, the most of any file in either repo.

### 6.1 `WeaveWindow` god object (H, maint.)

- `lib.rs:517`: 56+ fields and about 150 methods in `lib.rs`. More `impl WeaveWindow` blocks sit in `menu.rs`, `map.rs`, `app_shell.rs` and `dock.rs`.
- CodeRadar brain-method: WMC 634, max cyclomatic 62.

| Method | LOC | Cyclomatic |
|---|---:|---:|
| `surface` | 436 | 62 |
| `nodes` | 376 | 41 |
| `item_view_for` | 227 | 36 |
| `menu_run` (`menu.rs`) | 189 | 51 (16 returns) |
| `header_row` | — | 10 parameters |

**What it mixes:**
- document state;
- selection;
- inline editors (text areas, code edits, list edits);
- dock layout;
- theme;
- menu dispatch;
- pulse and animation timers;
- the permission-tree watcher;
- the Silk host glue.

**Suggested split:**
- `CanvasPane` (an entity): nodes, wires, selection, gestures.
- `InspectorPane`.
- `EditBuffer`: pending text, code and list edits, plus their commit logic.
- `MenuController`: a `menu_run` table.
- `DockHost`.

### 6.2 Side effects in `render` (M, bug-prone)

- `render` (`lib.rs:5745`) commits pending edits and syncs the dock state.
- GPUI may call `render` whenever it is notified. So committing in `render` can:
  - apply edits at surprising times (for example mid-gesture);
  - double-commit if the commit itself notifies;
  - make behaviour depend on frame timing.
- **Fix:** move commits into event handlers (`on_blur`, `on_action`) or into a `cx.observe` / `cx.defer` hook, and keep `render` pure.

### 6.3 Stringly typed keys (L)

- Inline editor state is keyed by `(String, String, String)` tuples (uid, port or param, sub-key).
- `commit_text_areas` and `commit_code_edits` are clones (`lib.rs:2477`, `:2509`).
- **Fix:** a `struct FieldKey { uid: Uid, field: FieldId, part: Part }` type and one generic `commit_edits::<K>()`.

### 6.4 Stale startup docs (L)

`main.rs:15` documents `python -m weave.control serve --tcp 127.0.0.1:7341`. That command no longer exists; the replacements are `weave-control --tcp` and `weave-dev serve --tcp`.

### 6.5 Tests not in CI (M)

- `tests/shell.rs` (3,280 lines), `silk_shell.rs`, `remote.rs` and `theme.rs` are not run by `rust-ci.yml`. Only `app_shell` and `silk_app_shell` run.
- These are the main regression net for the file above.

---

## 7. `weave-dev`

**Purpose.** Developer CLI and the M7 compiler. Clean module boundaries: `lang`, `sidecar`, `compile/{classify,ir,codegen,build}`.

| Sev | Finding |
|---|---|
| M | **Embedded TS runtime duplicates `sdk/ts`.** `templates/ts/weave_node.ts` (401 lines) is `include_str!`-ed by `lang.rs:124` into scaffolded projects. `sdk/ts/src/index.ts` (816 lines) is the published SDK. There are seven clone pairs between them (`serve.handle` 89%, `serve.compute` 84%, `serve.hook` 83%, `typedFor` 100%, `arrayBytes` 99%, `Out.value`/`PayloadWriter.value` 93%), and no parity test. A fix in one will silently miss the other. **Fix:** generate the template from the SDK at build time, or make scaffolded projects depend on the SDK package. |
| L | The C template `templates/c/node.c` and `sdk/c/examples/gain/src/gain.c` share `fail`, `weave_node_on_action` and `weave_node_on_finished` verbatim. This is acceptable for an example, but they will drift too. |
| L | `compile/codegen.rs` is 2,552 lines and `classify.rs` is 1,728 lines (`analyze` cyclomatic 34, `classify_node` nesting 9). Large but cohesive. Consider splitting codegen per target (`native`, `wasm`, `silk`). |
| L | Tests: `compile_m7*.rs` copy `Node::new`, `build_cache`, `Graph::text`, `Node::to_json` and `crates` three times, and one 73-line Silk graph fixture twice. Use a `tests/common/mod.rs`. |
| L | `main.rs::run` (cyclomatic 31) is a hand-written argument dispatcher. `clap` derive would remove it, if dependency weight is acceptable. |

---

## 8. `sdk/rust` (`weave-node` and `weave-node-macros`)

| Sev | Finding |
|---|---|
| M | **`expand`** in `weave-node-macros/src/lib.rs` is 630 lines with cyclomatic complexity 122 and **nesting depth 15**, the deepest in either repo. `parse_field_attr` is 212 lines (cyclomatic 62). Blocker 2.2 was closed by growing one function. **Fix:** parse into a typed IR first (`struct FieldAttrs { role, control: ControlKind, show_when, … }`) with `darling` or `syn::meta::parser`, then generate from the IR in small functions. |
| M | `is_extension_control_kind` (`lib.rs:1148`) and `canonical_json` (`lib.rs:1164`) duplicate `weave-core` (`declaration.rs:119`, `:553`). The SDK deliberately avoids depending on `weave-core` at runtime, which is reasonable for guest size. So the shared logic belongs in a tiny dependency-free crate (`weave-decl-util`, or inside `weave-contracts`) that both use. |
| L | `library.rs` C ABI: `compute_13` has 9 parameters, `on_action` 9, `on_finished` 8. This is inherent to a C ABI. Group them into `#[repr(C)] struct` arguments at the next contract revision. |
| L | `process.rs::serve` is 148 lines (cyclomatic 37). |

---

## 9. `sdk/python` (`weave-node-py`)

| Sev | Finding |
|---|---|
| M | **Import-name collision.** The package installs a top-level `weave` module. PyPI's `weave` (Weights & Biases) uses the same import name, so a user with both installed gets whichever comes first on `sys.path`. The plan's Blocker 3.4 was exactly this class of bug (`numpy` / `polars` folder names). **Fix:** rename the import package to `weave_node`, keeping the distribution name `weave-node-py`. |
| M | **`weave/sdk/rust.py` (524 lines) duplicates `weave-dev`** (`scaffold` / `build` / `check` for Rust nodes, `write_set` and `check` with 8 parameters each). It is a second implementation of the developer CLI, in Python, in a package meant to be a lightweight worker SDK. **Fix:** delete it and shell out to `weave-dev`, or drop the feature. |
| L | `Worker` (`worker.py`) is a god class (WMC 79). `on_action` / `on_finished` are 91% clones. |
| L | `component.py::world` has 18 returns. `sdk/__init__.py::node` has 11 parameters. |
| L | README says "no Python runtime" is bundled, yet it describes `runtime/python` discovery (`bundled_python`). Pick one story. |

---

## 10. Node suites (`weave-stdlib`, `weave-numpy`, `weave-polars`, `veil-kernels`)

- **Purpose:** clear, one suite per crate.
- **`table()` helper:** identical in all three suite `lib.rs` files (`weave-numpy/src/lib.rs:68`, `weave-stdlib/src/lib.rs:63`, `weave-polars/src/lib.rs:35`). Export it once from `weave-stdlib`, which both other suites already depend on.
- **Parity tests:** `saved_state_matches_the_v6_manifest` is cloned between the numpy and stdlib parity tests. `export_declarations.py::main` is cloned between numpy and polars. Both are fine as test tooling, but they are candidates for a shared helper.
- **`weave-numpy/src/ufunc.rs`** has 36 smells. `int_loop` (cyclomatic 43), `float_unary` / `complex_unary` (38) and `Un::name` / `Bin::name` (80% similar) are long `match` tables over NumPy ufuncs. That is acceptable for a dispatch table. A declarative `ufunc!` macro would shrink it substantially.
- **`stats.rs::kendall_p_exact`** has nesting depth 12. It is a numeric algorithm; add a comment pointing to the reference algorithm.
- **`weave-stdlib/src/py.rs`** (15 smells) and `weave-core/src/kernels/math.rs::py_pow` (11 returns) emulate Python semantics for V6 compatibility. This is intended, but it should be named and documented as V6 compatibility, since Python is otherwise gone.

---

## 11. `weave-silk`

**Purpose.** The only Weave crate that names Silk types. Internally well separated:

| Module | Role |
|---|---|
| `kinds` | Catalog registration |
| `runtime` | Runtime holder |
| `live` | Effects |
| `control` | `silk.*` RPC |
| `gpui` | UI backend |
| `compiled` | M7.x |

| Sev | Finding |
|---|---|
| L | The crate doc in `lib.rs` says 38 kinds. There are 53 since `v0.3.0`. |
| L | `SilkKernelAdapter::with_cx` and `SilkKernelHooks::with_cx` are 100% clones (`kinds.rs:294`, `:438`). `dispatch_pulse` and `on_action` are 93% clones (`:460`, `:488`). |
| L | `transcript_rewind` and `transcript_export` are 99% clones (`control.rs:584`, `:612`). `value_changed` and `catalog_changed` are 100% clones (`gpui.rs:551`, `:563`). |
| L | `CoalescingDetachedLive::display` and `::stream` are 97% clones (`live.rs:350`, `:371`). The live channel at `live.rs:471` is unbounded, but coalesced. |
| L | Pins gpui-kit `=0.8.0` (exact), while `weave-gpui` and `weave-gpui-ext` use `0.8.0` (caret). They resolve identically today, but a `cargo update` could diverge them. See [05 §5](05-CROSS-CUTTING.md#5-dependency-pins-and-workspace-hygiene). |
| info | 7,175 lines against the plan's ~300. Not a defect, but the plan should be updated. The crate has good gates: `cargo xtask pins` and the `cargo tree` ORT check. |

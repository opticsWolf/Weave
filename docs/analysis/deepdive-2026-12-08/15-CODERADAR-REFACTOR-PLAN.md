# CodeRadar Structural & Code-Smell Refactor Plan

- **Date:** 2026-12-09
- **Baseline:**
  - **Weave:** `v0.2.3` (`71a9f4f` on `dev_rustify` / `main`) — 4,320 indexed files
  - **Silk:** `v0.5.3` (`3dba89e` on `dev_rustify` / `main`) — 436 indexed files
- **Tool:** `coderadar` (`get-smells`, `find-clones`, `dead-code`, `find-scaffolding`), triaged against source to exclude `tests/`, `#[cfg(test)]`, `docs/`, and Rust trait/function-table false positives.
- **Goal:** Eliminate the remaining high-severity structural smells (god classes, brain methods, CC >= 25, nesting depth >= 7) and genuine production code clones without changing external wire formats, public APIs, or behavioral invariants established in `10-IMPROVEMENT-PLAN-V2.md` through `14-THIRD-FIX-REVIEW.md`.

---

## 1. Baseline Scorecard & Triage Rules

| Metric (Production Code Only) | Weave `v0.2.3` | Silk `v0.5.3` | Target After Plan |
|---|---:|---:|---:|
| God classes | 1 (`sdk/python` `Worker`) | 3 (`OnnxSidecarManager`, `AgentLoop`, `OkfDaemonManager`) | **0** in Rust, **0** in Python |
| Critical brain methods | 2 (`GraphModel`, `UnaryMath`) | 0 (9 High) | **0** Critical; <= 3 High |
| Peak cyclomatic complexity | 62 (`WeaveWindow::surface`) | 38 (`format_event`) | **<= 20** on all refactored targets |
| Peak nesting depth | 12 (`kendall_p_exact`) / 9 (`resolve`, `classify_node`) | 8 (`knowledge_graph::plan`) | **<= 4** on all refactored targets |
| Verified production clones | 21 groups | 21 groups | **<= 5** intentional twins per repo |
| Rust `TODO`/`FIXME` / stubs | 0 / 0 | 0 / 0 (6,189 fns) | Maintain **0** |

### Explicit Non-Goals (Do Not Refactor)
1. **`dead-code` rule output:** CodeRadar flags Rust trait implementations (`render`, `on_hook`, `stream_response`, `drop`) and static handler function pointers (`handlers/graph.rs::graph_apply`). Do **not** delete functions based on `coderadar dead-code` without compiler/cargo verification.
2. **Flat declarative registration tables (high LOC, CC <= 2):**
   - Weave: `crates/weave-control/src/methods.rs::build_method_specs` (236 LOC, CC=1), `build_draft_method_specs` (228 LOC, CC=1), `crates/weave-core/src/kernels/core.rs::entries` (193 LOC, CC=1).
   - Silk: `crates/silk-tools/src/web.rs::web_tools` (268 LOC, CC=1), `files.rs::file_tools` (242 LOC, CC=1), `graph.rs::graph_tools` (221 LOC, CC=2), `plan.rs::plan_tools` (206 LOC, CC=1).
3. **Intentional async/sync or ABI twins:**
   - Silk: `crates/silk-sandbox/src/process.rs::wrap` (tokio + `KillOnDrop`) vs `wrap_std` (`std::process`, distinct wrapper crate types).
   - Weave: C ABI entry points (`weave_node_compute_13`, `weave_node_on_action`) whose parameter counts are fixed by `weave_node.h`.
4. **Numeric/algorithmic kernels where splitting hurts clarity:**
   - `crates/weave-numpy/src/stats.rs::kendall_p_exact`, `crates/weave-numpy/src/ufunc.rs::int_loop`, `crates/weave-numpy/src/math.rs::UnaryMath::compute` (pure dispatch tables over numeric dtypes/ops).
5. **Test-only clones:** Anything under `tests/` or after `#[cfg(test)]` (e.g., `classifier_loader.rs:192-224` vs `embedder_loader.rs:202-234` vs `reranker_loader.rs:209-241`).

---

## 2. Execution Waves

Waves are ordered by **ROI and blast radius**, with disjoint file ownership so items within a wave can run in parallel.

```text
Wave 1: Production Clone Cleanup (Weave C1-C3, Silk C4-C5)         [Low risk, quick wins]
Wave 2: Silk Structural Decomposition (S1-S3)                      [Medium risk, Silk release v0.5.4]
Wave 3: Weave Core / View / Compiler Complexity (W1-W2)            [Medium risk]
Wave 4: Weave GPUI Monolithic WeaveWindow Methods (G1-G3)          [Medium risk, pure-render invariant]
Wave 5: Weave Python SDK Cleanup (P1)                              [Low risk, Weave release v0.2.4]
```

---

## Wave 1 — Production Clone Cleanup

### C1. `weave-provider` Clones (Weave)
- **Owned files:**
  - `crates/weave-provider/src/wasm.rs`
  - `crates/weave-provider/src/conform.rs`
- **Findings:**
  1. `wasm.rs:1037-1065` (`sim=1.000`): `from_wit_10` and `from_wit_11` (and `from_wit_13_table` at `1067`) are verbatim copies immediately below the `wit_value!` macro added in W6.2.
  2. `conform.rs:605-648` (`sim=0.976`): `report_output_values` and `report_displays` duplicate the entire tolerance-check and `WL201` diagnostic loop, differing only by `.rev()`, field key (`"outputs"` vs `"displays"`), and message prefix.
- **Fix:**
  1. Add a `from_wit!` macro next to `wit_value!` in `wasm.rs` generating `from_wit_10`, `from_wit_11`, and `from_wit_13_table` from one definition.
  2. Extract `fn report_expected_values(run: &mut KindRun<'_>, checked: &Run<'_>, field: &str, label_prefix: &str, actual: &[(String, Value)], last_wins: bool)` in `conform.rs`; keep `report_output_values` and `report_displays` as 3-line wrappers.
- **Gates:**
  - `cargo test -j 4 -p weave-provider` (all suites green)
  - `cargo clippy -j 4 -p weave-provider --all-targets --no-deps -- -D warnings`

### C2. `weave-silk` Bridge Clones (Weave)
- **Owned files:**
  - `crates/weave-silk/src/control.rs`
  - `crates/weave-silk/src/live.rs`
  - `crates/weave-silk/src/gpui.rs`
  - `crates/weave-silk/src/runtime.rs`
  - `crates/weave-silk/src/kinds.rs`
- **Findings:**
  1. `control.rs:591-640` (`sim=0.988`): `transcript_rewind`, `transcript_fork`, `transcript_export`, and `transcript_purge` repeat the exact `transcript_ledger` + `runtime.handle().clone()` + `wait(...)` + double `map_err(INTERNAL / REFUSED)` boilerplate.
  2. `live.rs:350-388` (`sim=0.968`): `display()` and `stream()` repeat the lock/finished check, string-coalescing `state.push(...)` + `due()` + `flush()`, and non-string flush + send + `frames += 1` sequence.
  3. `gpui.rs:550-571` (`sim=1.000`), `runtime.rs:102-129` (`sim=1.000`), `kinds.rs:294-310` vs `438-452` (`sim=1.000`) and `460-478` vs `488-505` (`sim=0.932`).
- **Fix:**
  1. In `control.rs`, add `fn run_ledger_op<T, F, Fut>(runtime: &Arc<SilkRuntime>, params: &J, label: &str, op: F) -> Result<T, RpcError>` encapsulating ledger lookup, `wait`, and `INTERNAL`/`REFUSED` error mapping.
  2. In `live.rs`, extract `fn send_coalesced(&self, coalesce_text: bool, pending: impl FnOnce(String) -> Pending, direct: impl FnOnce(&LiveHandle, Value) -> bool, value: serde_json::Value) -> bool`.
  3. Collapse the remaining 2x pairs in `gpui.rs`, `runtime.rs`, and `kinds.rs` into single local helpers.
- **Gates:**
  - `cargo test -j 2 -p weave-silk`
  - `cargo test -j 2 -p weave-gpui --features silk --test silk_app_shell --test silk_shell`
  - `cargo clippy -j 2 -p weave-silk --all-targets --no-deps -- -D warnings`

### C3. Headless Crate Micro-Clones (Weave)
- **Owned files:**
  - `crates/weave-array/src/array.rs`
  - `crates/weave-array/src/ffi.rs`
  - `crates/weave-stdlib/src/text_files.rs`
  - `crates/weave-control/src/lib.rs`
  - `apps/weave-gpui/src/edit_buffer.rs`
- **Findings:**
  - `weave-array/src/array.rs:83-122` (`1.000`), `ffi.rs:199-253` (`1.000`), `text_files.rs:172-203` (`1.000`), `weave-control/src/lib.rs:279-301` (`1.000`), `edit_buffer.rs:419-422 / 597-600 / 742-745` (`1.000`, 3x).
- **Fix:** Extract a focused private helper per file where the duplicated block is >= 10 lines; skip trivial 4-line setters if extracting obscures readability.
- **Gates:**
  - `cargo test -j 4 -p weave-array -p weave-stdlib -p weave-control`
  - `cargo clippy -j 4 -p weave-array -p weave-stdlib -p weave-control --all-targets --no-deps -- -D warnings`

### C4. `silk-mcp` & `silk-nodes` Clones (Silk)
- **Owned files:**
  - `crates/silk-mcp/src/prompts.rs`
  - `crates/silk-mcp/src/resources.rs`
  - `crates/silk-mcp/src/session.rs`
  - `crates/silk-nodes/src/ports.rs`
  - `crates/silk-nodes/src/kinds/classifier_loader.rs`
  - `crates/silk-nodes/src/kinds/embedder_loader.rs`
- **Findings:**
  1. `prompts.rs:102-113` & `resources.rs:51-62, 106-117` (`1.000`, 3x): identical MCP tool-wrapper constructor structs (`name`, `description`, `supervisor`, `key`) and `Debug` impls.
  2. `session.rs:617-644` (`1.000`, 2x): duplicate session RPC wrappers.
  3. `ports.rs:284-298` vs `612-626` (`0.969`), `302-326` vs `421-445` (`0.974`), `448-461` vs `479-497` (`0.823`).
  4. `classifier_loader.rs:61-75` vs `embedder_loader.rs:68-83` (`0.945`): remaining shared declaration/port block outside `LoaderKernel`.
- **Fix:**
  1. Extract a shared `McpToolMeta` (or small constructor helper) in `silk-mcp` used by `prompts.rs` and `resources.rs`, and collapse the `session.rs:617-644` twin.
  2. Consolidate the three repeated port-coercion/validation helpers in `silk-nodes/src/ports.rs`.
  3. Move the shared loader declaration helper into `crates/silk-nodes/src/kinds/loader.rs` (or `kernel.rs`) for `classifier_loader.rs` and `embedder_loader.rs`.
- **Gates:**
  - `WEAVE_CONTRACTS=D:/User/Documents/Python/Weave/crates/weave-contracts/contracts cargo test -j 4 -p silk-mcp -p silk-nodes`
  - `cargo clippy -j 4 -p silk-mcp -p silk-nodes --all-targets -- -D warnings`

### C5. `silk-gpui` Control Clones (Silk)
- **Owned files:**
  - `crates/silk-gpui/src/controls/mod.rs`
  - `crates/silk-gpui/src/controls/bands_table.rs`
  - `crates/silk-gpui/src/controls/toolchain_list.rs`
  - `crates/silk-gpui/src/controls/hook_popover.rs`
  - `crates/silk-gpui/src/controls/model_picker.rs`
- **Findings:**
  - `bands_table.rs:82-107` vs `toolchain_list.rs:90-116` (2x `1.000`): identical `ItemRows` table initialization and `ModelEvent::Edited` subscription wiring.
  - `hook_popover.rs:106-118, 193-202` vs `model_picker.rs:114-126, 179-188` (2x `1.000`): identical popover open/close/selection subscription blocks.
- **Fix:** Add two small shared helpers in `crates/silk-gpui/src/controls/mod.rs`: `subscribe_cell_edits(...)` for editable `ItemRows` tables and `subscribe_popover_select(...)` for picker popovers.
- **Gates:**
  - `cargo test -j 4 -p silk-gpui`
  - `cargo clippy -j 4 -p silk-gpui --all-targets -- -D warnings`

---

## Wave 2 — Silk Structural Decomposition

### S1. Split `OnnxSidecarManager` (`crates/silk-models/src/onnx.rs`)
- **Problem:** Critical `god-class` (**2,499 LOC, WMC=144, CBO=6**); `OnnxSidecarManager::lease_on` has **CC=23, 9 returns**.
- **Target Module Layout** (mirroring `crates/silk-models/src/llama_pool/`):
  - `crates/silk-models/src/onnx/mod.rs` — public re-exports, `OnnxSidecarManager` struct, high-level public API (`lease`, `status`, `shutdown`, `drain`), and unit tests.
  - `crates/silk-models/src/onnx/types.rs` — `OnnxDevice`, `OnnxDevicePolicy`, `OnnxConfig`, `OnnxError`, `SidecarStatus`, wire DTOs (use `strum` or keep exact `as_str`/`parse` semantics).
  - `crates/silk-models/src/onnx/discovery.rs` — binary discovery (`SILK_ONNX_SERVE`, state root, PATH), `--version` probing.
  - `crates/silk-models/src/onnx/client.rs` — HTTP `/health`, `/embed`, `/classify`, `/rerank` client helpers and announcement-line parsing.
  - `crates/silk-models/src/onnx/supervisor.rs` — process spawn (via `silk_sandbox::process`), idle reaper, and decomposed `lease_on`:
    - `reuse_running_sidecar`
    - `spawn_and_announce`
    - `wait_health_ready`
    - `commit_lease`
- **Invariants:**
  - Zero public API changes in `silk_models::onnx::*` and `silk_runtime::onnx::*` re-exports.
  - Zero banned crates (`ort`, `pyo3`, `lbug`, `rusqlite`, `llama*`) introduced into `silk-runtime` or `silk-nodes`.
- **Gates:**
  - `cargo test -j 4 -p silk-models -p silk-runtime`
  - `cargo clippy -j 4 -p silk-models -p silk-runtime --all-targets -- -D warnings`
  - `cargo xtask pins --weave D:/User/Documents/Python/Weave/Cargo.lock`

### S2. Decompose `AgentLoop` (`crates/silk-core/src/agent_loop.rs`)
- **Problem:** Critical `god-class` (**WMC=117, CBO=9**); `AgentLoop::call_model` (line 822) is **166 LOC, CC=22, 11 returns** even after W4.3 decomposed `rounds`.
- **Plan:**
  1. Extract `AgentLoopConfig` (builder methods: `compactor`, `validator`, `reflection`, `max_rounds`, `retry`, `ids`) or a dedicated `agent_loop/config.rs` submodule so `AgentLoop` holds orchestration state while config builders live on the config/builder type (keep all existing `AgentLoop::*` builder methods forwarding to `self.config` for 100% API compatibility).
  2. Split `call_model` into three focused helpers:
     - `prepare_attempt(&self, round: u32, attempt: u32)` — budget/stop check & retry event emission.
     - `classify_model_error(&self, err: &EngineError, attempt: u32) -> RetryDecision` — retryable vs fatal vs context-overflow classification.
     - `sleep_backoff(&self, delay: Duration) -> Result<(), StopLevel>` — cancellable backoff wait.
  3. Target: `call_model` <= 65 LOC, CC <= 10, returns <= 4; `AgentLoop` WMC < 80.
- **Gates:**
  - `cargo test -j 4 -p silk-core` (all 49 tests including 42 frozen parity scenarios must pass byte-identically)
  - `cargo test -j 4 -p silk-nodes`
  - `cargo clippy -j 4 -p silk-core --all-targets -- -D warnings`

### S3. Silk Complexity, Nesting & Parameter-List Hotspots
- **Owned files:**
  - `crates/silk-okf/src/daemon.rs` (extract `log_tail.rs` for `Tail` + stderr rotation, shrinking `OkfDaemonManager` WMC from 61 to < 45)
  - `crates/silk-nodes/src/kinds/hook_monitor.rs` (`format_event`, CC=38 -> split into per-event-category formatters: `format_run_event`, `format_tool_event`, `format_model_event`, `format_error_event`)
  - `crates/silk-mcp/src/supervisor.rs` (`handle`, 156 LOC / CC=35 -> dispatch each supervisor command to a dedicated `handle_*` method, mirroring `llama_pool::Actor`)
  - `crates/silk-nodes/src/kinds/knowledge_graph.rs` (`plan`, depth=8 -> flatten with early-return guard clauses and extract `resolve_query_mode` / `build_plan_steps`)
  - `crates/silk-core/src/validate.rs` (`walk`, CC=31 -> split schema keyword checks into `validate_object` / `validate_array` / `validate_scalar`)
  - `crates/silk-tools/src/search.rs` (`search`, CC=29, 9 returns -> extract filter/matcher and entry-scoring helpers)
  - Parameter-list cleanups (`>= 8` params): introduce small local input structs in `crates/silk-nodes/src/kinds/role.rs::descriptor` (10 params), `toolbox.rs::descriptor` (8 params), `orchestrator.rs::run_child` (8 params), and `crates/silk-tools/src/files.rs::list_directory::walk` (8 params, depth=6).
- **Gates:**
  - `WEAVE_CONTRACTS=D:/User/Documents/Python/Weave/crates/weave-contracts/contracts cargo test -j 4 --workspace`
  - `cargo clippy -j 4 --workspace --all-targets -- -D warnings`
  - Cross-target check (whenever `#[cfg(unix)]`/`#[cfg(windows)]` files are touched):
    - `cargo clippy -j 4 -p silk-sandbox -p silk-okf --all-targets --target x86_64-unknown-linux-gnu -- -D warnings`
    - `cargo clippy -j 4 -p silk-sandbox -p silk-okf --all-targets --target aarch64-apple-darwin -- -D warnings`

---

## Wave 3 — Weave Core / View / Compiler Complexity

### W1. Decompose `GraphModel::stale` (`crates/weave-view/src/graph.rs`)
- **Problem:** Critical `brain-method` (**CC=45, nesting depth 8**). Every event kind (`"live"`, `"computing"`, `"display"`, `"evaluated" | "failed"`, structural events) is folded inline inside nested `if let` chains.
- **Plan:**
  1. Introduce a private `struct StaleBatch { live_in_batch: HashSet<String>, display_keys: HashMap<String, HashSet<String>>, out: Stale }`.
  2. Split `stale` into a flat 25-line dispatcher calling focused methods:
     - `apply_live_event(&mut self, uid: String, event: &J, batch: &mut StaleBatch)`
     - `apply_live_displays(node: &mut NodeView, displays: &Map<String, J>, entry: &mut HashSet<String>) -> bool`
     - `apply_computing_event(&mut self, uid: String, batch: &mut StaleBatch)`
     - `apply_display_event(&mut self, uid: String, event: &J, batch: &mut StaleBatch)`
     - `apply_terminal_event(&mut self, uid: String, batch: &mut StaleBatch)`
  3. Target: `stale` CC <= 12, max nesting depth <= 3, zero behavioral change on `stream_dropped`, `explicit_displays`, or `live_run_gen`.
- **Gates:**
  - `cargo test -j 4 -p weave-view` (all 89+ unit & integration tests)
  - `cargo clippy -j 4 -p weave-view --all-targets --no-deps -- -D warnings`

### W2. Weave Engine, Subway Router & Compiler Hotspots
- **Owned files:**
  - `crates/weave-view/src/subway.rs` (`assign_lanes` 227 LOC / CC=38, `nudge_overlaps` depth=8)
  - `crates/weave-core/src/engine/shape.rs` (`apply_shape`, CC=27)
  - `crates/weave-core/src/engine/scheduler.rs` (`finish` CC=27, `gather_inputs` depth=8)
  - `crates/weave-dev/src/compile/classify.rs` (`analyze` 211 LOC / CC=34, `classify_node` depth=9)
  - `crates/weave-plugin/src/resolve.rs` (`resolve` / `visit`, depth=9)
- **Plan:**
  1. `subway.rs`: extract lane-conflict detection and interval-assignment helpers from `assign_lanes`; flatten `nudge_overlaps` with early-continue guards.
  2. `engine/shape.rs` & `scheduler.rs`: split `apply_shape` by shape-change kind (ports added/removed, param updates, re-wiring); split `finish` into result-commit vs downstream-dirtying vs error-propagation helpers; flatten `gather_inputs` with a `resolve_port_input` helper.
  3. `compile/classify.rs` & `plugin/resolve.rs`: flatten `classify_node` and `resolve::visit` with guard clauses and per-node-kind helpers.
- **Gates:**
  - `cargo test -j 4 -p weave-core -p weave-view -p weave-plugin`
  - `cargo test -j 4 -p weave-dev --lib --test compile --test sidecar --test ts_scaffold`
  - `cargo clippy -j 4 -p weave-core -p weave-view -p weave-plugin -p weave-dev --all-targets --no-deps -- -D warnings`

---

## Wave 4 — Weave GPUI Monolithic `WeaveWindow` Methods

> **Invariant:** Preserve the `W4.2` / `G1` pure-render contract — `WeaveWindow::render` and `surface` must never commit edits, close markdown sources, mutate panel lists, or write window titles.

### G1. Decompose `WeaveWindow::surface` (`apps/weave-gpui/src/dock.rs`)
- **Problem:** Largest & most complex function in either repository (**480 LOC, CC=62, nesting depth 7**).
- **Plan:**
  - Extract dedicated builder methods on `WeaveWindow` (in `dock.rs` or a focused `surface.rs` helper module):
    - `render_titlebar(...)` / menu bar chrome
    - `render_dock_area(...)` (canvas + sidebars)
    - `render_overlays(...)` (context menus, quick-add palette, command popovers)
    - `render_dialogs(...)` (group dialog, confirm modals, file error banner)
    - `render_status_strip(...)`
  - Target: `surface` <= 80 LOC, CC <= 12, nesting depth <= 3.

### G2. Decompose `WeaveWindow::menu_run` (`apps/weave-gpui/src/menu.rs`)
- **Problem:** **199 LOC, CC=51, 16 returns**, dispatching every menu path inline.
- **Plan:**
  - Split `menu_run` by top-level menu category (`run_file_menu`, `run_edit_menu`, `run_view_menu`, `run_graph_menu`, `run_layout_menu`), keeping the single pre-dispatch edit flush at the top of `menu_run`.
  - Target: `menu_run` <= 45 LOC, CC <= 12.

### G3. Decompose `canvas_pane.rs` & `inspector_pane.rs`
- **Owned files:**
  - `apps/weave-gpui/src/canvas_pane.rs` (`nodes` 414 LOC / CC=41, `group_element` 314 LOC / CC=22)
  - `apps/weave-gpui/src/inspector_pane.rs` (`item_view_for` 268 LOC / CC=36, `node_field` 241 LOC / CC=29, `inspector_split` 8 params)
- **Plan:**
  1. `canvas_pane.rs`: extract per-node card sub-builders (`node_header`, `node_ports`, `node_body_preview`, `node_badges`) from `nodes`, and group-header/resize-handle helpers from `group_element`.
  2. `inspector_pane.rs`: split `item_view_for` by item kind (`render_node_inspector`, `render_group_inspector`, `render_empty_inspector`) and `node_field` by control kind (scalar/text, numeric/slider, enum/select, extension control); group `inspector_split`'s 8 parameters into a small `InspectorSplitProps` struct.
- **Gates (for all of Wave 4):**
  - `cargo test -j 2 -p weave-gpui` (all unit, `app_shell`, `remote`, `shell`, `theme` tests — including `a_frame_with_no_event_changes_no_panel_or_dock_state`)
  - `cargo test -j 2 -p weave-gpui --features silk --test silk_app_shell --test silk_shell`
  - `cargo clippy -j 2 -p weave-gpui --all-targets --no-deps -- -D warnings`
  - `cargo clippy -j 2 -p weave-gpui --features silk --all-targets --no-deps -- -D warnings`

---

## Wave 5 — Weave Python SDK Cleanup (Optional)

### P1. Decompose `Worker`, `lint_source`, and `world`
- **Owned files:**
  - `sdk/python/src/weave_node/worker.py` (`Worker`: only god-class in Weave, WMC=75, CBO=5)
  - `sdk/python/src/weave_node/lint.py` (`lint_source`: CC=40, depth=7)
  - `sdk/python/src/weave_node/component.py` (`world`: CC=29, 18 returns)
- **Plan:**
  1. Split `Worker` message-dispatch / frame-IO helpers (`_read_frame`, `_write_frame`, `_handle_*`) into clean module-level or helper-class methods without altering the `weave_node.worker` CLI entry point or wire protocol.
  2. Extract per-AST-node check helpers from `lint_source` and per-type WIT emitters from `world`.
- **Gates:**
  - `python -m unittest discover -s sdk/python/tests` (all 22+ tests green)
  - `cargo test -j 4 -p weave-provider` (Python process backend tests green)

---

## 3. Final Verification & Release Checkpoints

### Workspace-Wide Gates (Before Tagging)
1. **Formatting & Linting:**
   - `cargo fmt --all --check` (both repos)
   - `cargo clippy -j 4 --workspace --all-targets -- -D warnings` (Silk, plus `--target x86_64-unknown-linux-gnu` and `--target aarch64-apple-darwin` on `silk-sandbox` and `silk-okf`)
   - `cargo clippy` across all 3 Weave tiers (headless default-members, `weave-gpui`, `weave-gpui --features silk`)
2. **Dependency Hygiene & Pins:**
   - `cargo deny check bans licenses sources` (both repos)
   - `cargo xtask pins --weave D:/User/Documents/Python/Weave/Cargo.lock` (Silk)
   - `cargo tree --prefix none` in Weave root has **0** `gpui`/`lace`/`silk` lines
   - `cargo tree -p silk-runtime -p silk-nodes -e normal --target all` has **0** banned crates
3. **CodeRadar Re-Scan Verification:**
   - Re-run `coderadar get-smells --format json` and `coderadar find-clones --format json` on both repos and confirm:
     - **0** Rust god-classes across both repos (down from 3 in Silk)
     - **0** Critical brain-methods in `weave-view`
     - Every refactored function meets its CC and nesting-depth target
     - All targeted Wave 1 clone groups disappear from `find-clones`

### Release Checkpoints
- **Checkpoint 1 (after Wave 1 Silk + Wave 2):** Merge to `dev_rustify` & `main` in `D:/User/Documents/Python/Silk`, tag **`v0.5.4`**, push to `origin`.
- **Checkpoint 2 (after Wave 1 Weave + Waves 3–5):** Bump `crates/weave-silk/Cargo.toml` pin to `v0.5.4`, re-verify `cargo xtask pins` + Silk GPUI tests, merge to `dev_rustify` & `main` in `D:/User/Documents/Python/Weave`, tag **`v0.2.4`**, push to `origin`.

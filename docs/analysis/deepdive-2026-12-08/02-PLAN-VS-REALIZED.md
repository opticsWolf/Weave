# 02: Plan vs. realised

**Sources:**
- `docs/RUST_MASTER_PLAN.md`: §2.2 blockers, §7 phases, §7.1 retirement schedule, §8 standing rules.
- `docs/SILK_RUST_PLAN.md`: R1–R12, §20 milestones, §21 risks.

**Status key:**
- ✅ realised and spot-checked in code
- ◐ realised with deviation
- ✗ not realised
- ? claimed but not verifiable here

## 1. Critical blockers (§2.2)

| Blocker | Status | Evidence |
|---|---|---|
| **1.1** Named displays flattened to `"status"` across `PluginKernel` | ✅ | `weave-provider/src/kernel.rs:126-150` routes `display(name, …)`, `progress`, `stream` and `pulse` through the host. The 1.3 WIT carries named displays. |
| **1.2** Dynamic structure doesn't cross `PluginKernel` | ✅ | `PluginKernel::hooks()` is implemented at `kernel.rs:509` (`facts`, `shape`, `on_action`, `on_finished`). |
| **1.3** Actions, `on_finished` and `ui.pulse` dropped | ✅ | Same hook path. `on_action` / `on_finished` exist in all backends: `library.rs`, `wasm.rs`, `process.rs`, and the worker in `weave-node-py`. The implementations are near-clones (see [05 §1](05-CROSS-CUTTING.md)). |
| **1.4** Mid-compute effects buffered until `finish` | ✅ | `LiveEffect` over `std::sync::mpsc`, drained by `Flight::step` (`weave-control/src/flight.rs:97-98`). |
| **2.1** `Catalog` strips control schemas | ✅ | `Entry` carries `declaration` (`weave-core/src/kernels/mod.rs:24`). |
| **2.2** `#[derive(Node)]` lacks idioms | ✅ | `weave-node-macros/src/lib.rs` parses `choice`, `path`, `code`, `markdown`, `table`, `tree`, `list`, `permission_tree`, `display`, `progress`, `action`, `separator`, `heading`, `show_when` and `dynamic`. The cost is one 630-line `expand` function (cyclomatic complexity 122, nesting 15). See [03 §8](03-WEAVE-FINDINGS.md#8-sdkrust-weave-node-and-weave-node-macros). |
| **3.1** CRLF breaks contract hashes | ✅ | `.gitattributes` forces LF on the WIT files. |
| **3.2** `$PLUGIN_DATA` ignores `USERPROFILE` | ✅ | Fallback at `weave-provider/src/lib.rs:289`. |
| **3.3** `DemoSpin` races on high core counts | ✅ | `DemoSpin` uses `broadcast`. |
| **3.4** Headless Python worker bugs | — (moot) | The files were deleted with the Qt/Python tree in M9. |

## 2. Phases

### Phase 0: baseline and unified workspace (◐)

- The unified workspace was built.
  - It was later **moved from `rust/` to the repo root** (commit `2d4e1b5`).
  - This is a good change, but it was not propagated to Silk's CI, to `xtask`, or to about 90 path references in the plans (see [05 §4](05-CROSS-CUTTING.md#4-documentation-drift)).
- The "Done when" commands in the plan still read `cargo test --manifest-path rust/Cargo.toml`. They are stale.

### Phase 1: core seams (✅)

- **All four scope items exist:**
  - the full `Declaration`;
  - the 1.3 contract with `PluginKernel` parity;
  - live streaming with `register_namespace`;
  - `weave-gpui-ext` and the `weave-dev` CLI, with all subcommands present (`scaffold`, `build`, `check`, `conform`, `prove`, `bench`, plus the later `compile`, `serve` and `sidecar`).
- **The ≥ 20 Hz live progress gate** is met by the live-effect drain. Silk effects are additionally coalesced to 30 Hz (`weave-silk/src/live.rs:18-53`, with a test in `weave-silk/tests/throughput.rs`).
- **Gap:** "Conformance identical across compiled-in, cdylib, wasm32-wasip2 and worker" is enforced by `weave-provider/tests/` and `conform.rs`. But CI does not run the `weave-node` or `demo-kernels` crate tests (see [05 §2](05-CROSS-CUTTING.md#2-ci-and-test-coverage-gaps)), so the SDK side of that parity is not gated.

### Phase 2: stdlib and scientific suites (◐)

- **2a stdlib:** ✅ 39 nodes, with a V6 round-trip proof (`tests/v6_session.rs`).
- **2b numpy/polars:** ◐. The documented deviations are:
  - `weave-numpy` sits in `crates/`, not `plugins/`;
  - there is no `polars` crate, so reads use `calamine` and writes use `rust_xlsxwriter`.

  Both deviations are reasonable and recorded in the plan itself.
  - **Undocumented:** there are now three suite `lib.rs` files with an identical `table()` helper (numpy, stdlib, polars) and two `native_decl` helpers in `weave-core`.
- **2c `weave:fn` runner:** ✅ (`weave-provider/src/function.rs`).
  - Standing Rule 4's invariant (empty sandbox) holds.
  - However, a second, independent `weave:fn` host was built in Silk (`silk-tools/src/wasm.rs:129`). The plan said "shared with Silk's `ToolLoader`", but the code is duplicated, not shared (see [05 §1](05-CROSS-CUTTING.md)).

### Phase 3: Silk core, ledgers, sandbox, ACP (◐)

| Item | Status | Note |
|---|---|---|
| Workspace and crates | ✅ | Plus `silk-wire`, `silk-runtime`, `silk-okf` and `silk-mcp` beyond the plan's list |
| `AgentLoop`, compaction, `PrefixGuard`, `RunControl`, hooks, decisions, limits | ✅ | `silk-core`. `AgentLoop::rounds` is the hotspot (see [04 §2](04-SILK-FINDINGS.md#2-silk-core)). |
| Ledgers on `macrame` | ✅ | `SqliteTaskStore` was dropped by decision (SILK_RUST_PLAN §7.6, R5). |
| `silk-sandbox` with `cap-std` | ◐ | **`cap-std` is not used.** The implementation canonicalises paths and verifies handles after opening (`handle.rs`, `sandbox.rs:277`). It is sound for reads and atomic writes. One create-before-verify gap remains (see [04 §4](04-SILK-FINDINGS.md#4-silk-sandbox)). |
| About 45 native tools | ✅ (exceeded) | About 84 (R8). `WeaveControlClient` exists (`silk-runtime/src/runtime.rs:49,247,1173`). Graph authoring implements D69–D73 (`silk-tools/src/graph.rs`). |
| `ToolLoader` (`weave:fn`) | ✅ | Separate host (see above). |
| `silk-acp` | ✅ | Plus the `AcpClient` worker added in M-S10. |

### Phase 4: models, sidecars, OKF, MCP (✅)

- **`silk-models`:** all four HTTP client families, `gguf_meta`, `LlamaPoolManager` with Job Objects or process groups, HF cache, classifier chain, ensemble and pricing.
- **`silk-onnx-serve`:** ✅. onnxruntime is absent from library crates. Weave CI's `cargo tree` "dependency hygiene" step checks this on the linked Silk crates; Silk's own CI has no equivalent tree gate.
- **`silk-okf`:** ✅. Per-DB daemon with leases and idle exit, using okfgraph 0.18.1 with the `client` feature only.
- **`silk-mcp`:** ✅. stdio and HTTP, supervisor, aggregator, and resources and prompts (M-S10).

### Phase 5: nodes, GPUI, integration (◐)

| Item | Status | Note |
|---|---|---|
| `silk-nodes` kinds | ✅ | 53 kinds: 38 by M-S9, plus 14 in M-S10, plus `vram_manager`. |
| V6 guard | ✅ | `NodeFactory::reject_class` and `PersistError::UnsupportedLegacy`, registered by `weave-silk/src/kinds.rs` |
| `silk-gpui` docks and strips | ✅ | `DecisionInboxDock`, `GrantManagerDock`, `DecisionStrip`, `RunQueueView`, `StopEscalation`, prompt composer |
| `crates/weave-silk` | ◐ | It works, but it is **7,175 lines against the plan's ~300**. Its doc comment still says 38 kinds. |
| "Live interactive window UX and visual sign-off pass" | ? | It cannot be verified from code. The GPUI shell test suites that partly cover it (`shell.rs` 3,280 lines, `silk_shell.rs`) **are not run in CI**. |

### Phase 6: compiler, installer, Python retirement (◐)

| Item | Status | Note |
|---|---|---|
| M7, M7.1, M7.2 compiler | ✅ | `weave-dev/src/compile/*`. The `compiler-gates` CI job exists. |
| M8 installer and sidecar manifest | ✅ | `packaging/`, `packaging/sidecars.json` (12 pinned assets), `weave-dev sidecar verify --strict`. |
| M8 "no bundled Python runtime" | ◐ | That is true of the installer. But `weave-provider/src/process.rs:82` (`bundled_python`) still looks for `runtime/python`, and the SDK README contradicts itself. |
| M9 retire Python/Qt in **Weave** | ✅ | Tag `legacy-qt-v0.1`. `weave-py` and `legacy.rs` are dropped. There are 0 `pyo3` crates. |
| M9 retire the Python Silk submodule | ✅ in Weave | The submodule was removed from Weave. |
| Python retirement **in Silk itself** | ✗ | The plan's §7.1 lists Python Silk as superseded and archived at `v0.1-python-archive`. But `dev_rustify` and `v0.3.0` still contain about 88k lines of Python, `pyproject.toml` (PySide6), `weave-plugin.toml` (Python plugin, contract 1.1) and `checks.yml` (PySide6 and ruff). See [04 §1](04-SILK-FINDINGS.md#1-the-python-tree-is-still-shipped). |

## 3. Standing engineering rules (§8)

| Rule | Status | Comment |
|---|---|---|
| 1. Zero Python and Qt in core | ✅ in Weave Rust. ◐ in the Silk repo | No `pyo3` anywhere. The Silk repo still ships the Python package side by side. It is not linked, but it is distributed and has its own CI. |
| 2. Weave → Silk only, identical gpui-kit and lace pins | ◐ | The dependency direction holds. **Pin parity is no longer enforced**: `cargo xtask pins` reads `../../../rust/Cargo.lock` (`xtask/src/main.rs:326`), and Silk CI skips with a warning when it is missing (`rust.yml:86-91`). Weave also repeats the pins per crate (see [05 §5](05-CROSS-CUTTING.md#5-dependency-pins-and-workspace-hygiene)). |
| 3. ML runtimes in sidecars | ✅ | ORT is only in `silk-onnx-serve`, ggml only in `llama-server`. `okf serve` owns the DBs. |
| 4. Capability sandbox by default | ◐ | `FileGrants` and `ApprovalFloor` are enforced. `cap-std` was replaced by handle verification. `WasmFunctionNode` stays at `Sandbox::default()` ✅. |
| 5. One contract and control seam | ✅ | All providers speak `weave-declaration-1` and 1.3. All front ends go through `Control::dispatch`. The cost is the size of `dispatch` itself. |

## 4. Silk milestones (SILK_RUST_PLAN §20)

| Milestone | Claimed | Spot-check |
|---|---|---|
| M-S0 – M-S5 (core, ledger, sandbox, tools, ACP, parity) | Done | Crates present. The 40/40 parity scenarios are in `tests/`. |
| M-S6 `silk-models` | Done | ✅ |
| M-S7 `silk-onnx-serve` | Done | ✅. The ORT `cargo tree` gate is in Weave's CI. |
| M-S8 OKF, MCP, web tools | Done | ✅ |
| M-S9a – M-S9d | Done (tags `v0.2.0`, `v0.2.1`) | ✅. 28 declarative kinds plus Form C kinds, detached runs, the V6 guard. |
| M-S10 (14 kinds, VRAM telemetry, MCP resources, `AcpClient`) | Done (`v0.3.0`) | ✅. 53 kinds; `silk.vram_manager` exists. |
| §4.1 open items | Partly | The vision partner `max_length` item was closed in v0.2.2. Linux is checked only in CI. |

## 5. Deviations summary

| Deviation | Documented? | Assessment |
|---|---|---|
| Workspace at the repo root, not `rust/` | In commits, **not in the plans** | Good change. Fix the plans, Silk CI and `xtask`. |
| `weave-numpy` in `crates/` | Yes | Fine |
| No `polars` crate (`calamine` / `rust_xlsxwriter`) | Yes | Fine. The parity tests cover it. |
| No `cap-std` in `silk-sandbox` | Partly (`handle.rs` docs) | Acceptable. Close the `create(true)` gap. |
| `weave-silk` about 24× its planned size | No | Fine structurally. Update the plan and crate docs. |
| Two `weave:fn` hosts | No (the plan says "shared") | Consolidate or add a shared conformance suite. |
| Python still in Silk | No (plan implies archived) | Remove from `dev_rustify` and `main`. The archive tag already exists. |
| gpui-kit and lace pins not centralised in Weave | No | Move them to `[workspace.dependencies]`. |

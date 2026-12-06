# M7 Plan: Native Graph Compiler (`weave-dev compile`)

**Date:** 2026-12-06  
**Companion to:** [`RUST_MASTER_PLAN.md`](RUST_MASTER_PLAN.md) (§6.3, Phase 6) and [`SILK_RUST_PLAN.md`](SILK_RUST_PLAN.md)  
**Baseline:** Phases 0–5 Complete (Weave `weave-stdlib`, `weave-numpy`, `weave-polars`, `veil-kernels`, `weave:fn@1.0`, `weave-gpui-ext`, and Silk `v0.2.1` git-tag cutover)

---

## 1. Purpose & Design Goals

Now that Weave's core engine, standard library (`weave-stdlib`), scientific suites (`weave-numpy`, `weave-polars`), optical kernels (`veil-kernels`), and agent runtime (`Silk`) are native Rust crates, a `.weave` graph no longer requires an embedded Python runtime or the full node-canvas editor to run.

**`weave-dev compile`** turns a `.weave` graph into a standalone compiled artifact:
1. **Minimal static linking:** Links only `weave-core` and the specific kernel crates used by the graph, compiled with Link-Time Optimization (LTO).
2. **Parallel execution:** Compiles the graph's topological pull plan into a static schedule executing independent branches in parallel on `rayon`.
3. **Five targets across three clean milestones:**
   - **Headless targets (`M7 v1`):** `exe`, `lib`, `node`, and `wasm` for pure-compute and in-process Rust graphs.
   - **Headless Silk executables (`M7.1`):** `--target exe --features silk` with sidecar discovery and non-interactive approval policies.
   - **Standalone GPUI desktop apps (`M7.2`):** `--target app` (and `--target app --features silk`) rendering the graph's **mirror contract** (`Bindings` / `Surfaces`) through `weave-view`, `weave-gpui-ext`, and `lace-gpui` with the node-canvas editor stripped out.
4. **Fail-loud compile-time validation:** Refuses unsupported nodes, missing boundaries, or invalid target combinations in `< 100 ms` *before* invoking `cargo`, listing every offending node with an actionable fix.

---

## 2. CLI Interface

```text
weave-dev compile <graph.weave> --target <exe|lib|node|wasm|app> [OPTIONS]

Options:
  -o, --out <PATH>               Output file or directory (default: ./dist/<graph-stem>)
      --name <IDENT>             Override artifact/crate/node identifier
      --features <LIST>          Optional feature sets (e.g., `silk` in M7.1 / M7.2)
      --wit <node|fn>            WIT export contract for `--target wasm` (default: `node` = weave:node@1.3)
      --io-manifest <FILE>       Explicit input/output port mapping for headless targets
      --headless-actions         Auto-fire `Action`-gated saver nodes once per headless evaluation
      --auto-surface             For `--target app`: auto-expose top-level inputs & display sinks if no mirror exists
      --policy <MODE>            For M7.1 Silk `exe`: `deny-all` | `grants-file:<path>` | `stdio`
      --debug                    Skip LTO / release optimizations for fast iteration
      --check                    Run graph validation and target capability checks only (no codegen/build)
      --emit-project <DIR>       Write generated Rust project without building (debugging / inspection)
      --json                     Emit machine-readable diagnostics and artifact metadata (for CI & Silk agents)
```

---

## 3. Target Capability Matrix

Every node kind in a `.weave` graph falls into one of six kernel classes. `weave-dev compile` evaluates every node against this matrix before code generation.

| Kernel Class | Examples | `--target exe` | `--target lib` | `--target node` (`cdylib`) | `--target wasm` (`wasm32-wasip2`) | `--target app` (GPUI) |
|---|---|---|---|---|---|---|
| **1. Pure compute (in-process Rust)** | `weave-core` math, `weave-stdlib` (non-I/O), `weave-numpy`, `veil-kernels`, static Rust plugins | **v1** | **v1** | **v1** | **v1** | **M7.2** |
| **2. Filesystem / Table I/O (in-process Rust)** | `weave-stdlib` path/file loader/search, `weave-polars` (`calamine`, `rust_xlsxwriter`) | **v1** | **v1** | **v1** | **v1** *(WASI preopens declared)* | **M7.2** |
| **3. Display-only sinks** | `GenericDisplayNode`, `MarkdownDisplayNode`, `CodeDisplayNode`, `PolarsTableView` | **v1** *(pruned as dead code)* | **v1** *(pruned)* | **v1** *(pruned)* | **v1** *(pruned)* | **M7.2** *(rendered if mirrored)* |
| **4. Interactive / `Action`-gated / Timer nodes** | `TextFileSaveNode`, `AdvancedTextSaverNode`, `CountdownTimerNode` | **Refused (`WC003`)** *(unless `--headless-actions` for savers)* | **Refused (`WC003`)** | **Refused (`WC003`)** | **Refused (`WC003`)** | **M7.2** *(rendered via mirror)* |
| **5. Silk (`silk.*`)** | `silk.agent`, `silk.orchestrator`, `silk.knowledge_graph`, `silk.gguf_loader`, `silk.mcp_server` | **M7.1** *(opt-in `--features silk`)* | **Refused (`WC001`)** | **Refused (`WC001`)** | **Refused (`WC001`)** | **M7.2** *(opt-in `--features silk`)* |
| **6. External / Dynamic providers** | `WasmFunctionNode`, `weave-node-py` (Python workers), external `process` / binary-only `cdylib` plugins | **Refused (`WC001`/`WC002`)** | **Refused** | **Refused** | **Refused** | **Refused** *(v1–M7.2)* |

### Key Matrix Rules
* **Display sinks vs. interactive nodes:** Display-only sinks carry no downstream side effects, so headless targets silently prune them (logging an info note in `--json`). `Action`-gated savers and wall-clock timers are refused by default (`WC003`) so headless binaries never silently drop a save or hang waiting for a click.
* **WASI capabilities on `--target wasm`:** If a graph contains Class 2 filesystem nodes, the emitted `weave-plugin.toml` / component metadata explicitly declares required filesystem capabilities so the host (`weave` or `wasmtime`) grants preopens explicitly.
* **No nested WASM or embedded Python:** `WasmFunctionNode` and `weave-node-py` are refused across all compiled targets. Users are guided to either inline the guest's Rust crate as a static plugin or run the graph inside `weave` / `weave-control`.

---

## 4. Phased Delivery Plan

### Phase M7 v1 — Pure-Compute Headless Compiler (`exe | lib | node | wasm`)
**Scope:** Strictly Class 1, Class 2, and pruned Class 3 nodes (`weave-core`, `weave-stdlib`, `weave-numpy`, `weave-polars`, `veil-kernels`, and static Rust plugin crates).
* **Why first:** Zero sidecar orchestration, zero `tokio`, zero `silk-*`, and zero GPUI overhead in compiled headless binaries. Unblocks `M8` (installers) and `M9` (Python retirement) immediately.

### Phase M7.1 — Headless Silk Executables (`--target exe --features silk`)
**Scope:** Adds opt-in `--features silk` support for `--target exe` only.
* Links `silk-runtime` and `silk-nodes` alongside `tokio`.
* Uses the existing `SilkRuntime` sidecar discovery (`SILK_LLAMA_SERVER`, `SILK_ONNX_SERVE`, `SILK_OKF`, `~/.weave/silk/bin/`, `PATH`) and `SecretResolver` (`~/.weave/silk/secrets.json` + env).
* Requires an explicit non-interactive decision policy (`--policy deny-all`, `--policy grants-file:<path>`, or `--policy stdio` for terminal prompts, matching `silk-cli run`).
* Excludes canvas-editing (`place_node`, `connect`, etc.) and `node_dev_*` tools, which expect the Weave editor/CLI.
* Emits an explicit compile-time notice that linking `silk-*` places the resulting executable under `AGPL-3.0-only`.

### Phase M7.2 — Compiled GPUI Desktop Apps (`--target app`) via the Mirror Contract
**Scope:** Compiles a `.weave` graph into a standalone, native GPUI desktop application without the node-canvas editor, palette, or graph-editing chrome.
* **Driven by the Mirror Contract:** Uses Weave's existing `Bindings` / `Surfaces` mirror contract to define the entire application UI:
  - Every mirrored parameter, `Action` button, `Progress` bar, and `Display` (`plot`, `table`, `markdown`, `code`, `diff`) is rendered through `weave-view`, `weave-gpui-ext`, and `lace-gpui` — the exact same `FieldCtx` / `ExtensionHost` seam used by `weave.exe`.
  - All non-mirrored nodes remain hidden inside the compiled engine, executing transparently on `rayon` (or detached on `tokio` for Silk).
* **Silk in Compiled GUI `.exe` (`--target app --features silk`):**
  - Links `silk-runtime`, `silk-nodes`, `silk-gpui`, and `weave-silk` directly, giving the full in-process Silk UI and runtime (`AgentBodyView`, `PromptComposer`, `DecisionStrip`, `RunQueueView`, `DecisionInboxDock`, `GrantManagerDock`, `macrame` ledgers, in-process `gossamer-web` tools, MCP client, and WASM `ToolLoader`) with the node-canvas editor stripped out.
  - **Three explicit boundaries:**
    1. **Local ML/DB sidecars stay external (Standing Rule 3):** Graphs using local GGUF models, ONNX/Bobine, or OKFgraph still talk to `llama-server`, `silk-onnx-serve`, and `okf serve` as separate sidecar binaries (discovered on the machine or shipped in a sibling `sidecars/` folder). Graphs using cloud APIs + native Rust tools + `macrame` ledgers compile into a true single standalone `.exe`.
    2. **Canvas-editing tools excluded:** Silk's graph-authoring tools (`place_node`, `connect`, etc.) and `node_dev_*` tools expect the Weave editor/CLI and are disabled/excluded in canvas-free compiled apps.
    3. **License (`AGPL-3.0-only`):** Statically linking Silk places any `--target app --features silk` executable under `AGPL-3.0-only`.
* **Interactive Support:** `Action` buttons (`TextFileSaveNode`), live timers (`CountdownTimerNode`), and streaming displays work identically to `weave.exe`.
* **Empty-Mirror Rule:** If a graph has no mirrored bindings/surfaces, `weave-dev compile --target app` refuses with `WC005` ("no mirrored controls or displays found") unless `--auto-surface` is passed (which generates a default two-pane Lace form from top-level input nodes and display sinks).
* **Layout Metadata:** Uses mirror surface ordering and optional group/tab tags to arrange controls into Lace sections or docks, keeping window close cleanup (`prune_window` + `SilkRuntime::shutdown_blocking`) intact.

---

## 5. Architecture & Compilation Pipeline

`weave-dev compile` runs as a five-stage pipeline inside `crates/weave-dev/src/compile/`:

```text
graph.weave
   │
   ▼
[1. Load & Verify]         Parse weave-document-1 (or supported non-Silk V6); reject V6 Silk via guard
   │
   ▼
[2. Capability Check]      Classify every node against §3 matrix; collect ALL WC001–WC006 errors (< 100 ms)
   │
   ▼
[3. Boundary & Prune]      Resolve I/O ports (mirror / --io-manifest); prune dead display sinks (headless)
   │
   ▼
[4. Schedule & Dep Graph]  Compute static topological levels (parallel batches) + minimal Rust crate set
   │
   ▼
[5. Codegen & Build]       Emit ephemeral Cargo workspace crate → cargo build --release (LTO) → package artifact
```

### Stage Details
1. **Minimal Dependency Resolution:** If a graph uses only `weave-stdlib` and `weave-numpy`, the generated `Cargo.toml` does **not** depend on `weave-polars`, `veil-kernels`, `silk-*`, `tokio`, or `gpui-kit`.
2. **Static Parallel Schedule:** `weave-core`'s topological pull planner groups nodes into dependency levels. Within each level, independent pure/I/O nodes execute in parallel via `rayon` (or a sequential fallback on single-threaded `wasm32-wasip2`). Dynamic-structure nodes (`TypeAdapterNode`, `Multi*OutputNode`, `NumpyArraySlicerNode`) bake their resolved `facts` / `structure` from the saved `.weave` document while preserving runtime validation.
3. **Embedded Constant State:** All non-exposed node parameters and default values from the `.weave` file are serialized into the generated crate (`include_bytes!` or typed Rust literals) so the compiled artifact is self-contained with zero external `.weave` file required at runtime.
4. **Build Cache Reuse:** Ephemeral build projects share a persistent target directory (`~/.weave/cache/compile-target` or `CARGO_TARGET_DIR`) so incremental recompiles of graphs reuse compiled `weave-core`, `weave-stdlib`, and `weave-numpy` rlibs.

---

## 6. Compile-Time Diagnostics & Refusal Contract

All validation failures exit with **`EX_UNSUPPORTED = 2`** before invoking `cargo`, reporting **every** offending node in a single pass.

### Error Codes
| Code | Meaning | Example Fix Hint |
|---|---|---|
| **`WC001`** | Kernel class unsupported for target (e.g., `silk.*` on `wasm`/`node`/`lib`, or `WasmFunctionNode` / `weave-node-py` on any target) | *"Run in `weave` / `silk-cli`, or use `--target exe --features silk` (M7.1) / `--target app --features silk` (M7.2)"* |
| **`WC002`** | External `cdylib` or `process` plugin without static Rust crate source | *"Provide crate path in `weave-plugin.toml` `[build.static]` or run in `weave`"* |
| **`WC003`** | Interactive / `Action`-gated / timer node in headless target | *"Wire data to a graph output, pass `--headless-actions`, or use `--target app`"* |
| **`WC004`** | Ambiguous or missing boundary ports (`lib` / `node` / `wasm`) | *"Mirror graph inputs/outputs or supply `--io-manifest <file>`"* |
| **`WC005`** | Empty mirror surface on `--target app` | *"Mirror at least one control/display in Weave, or pass `--auto-surface`"* |
| **`WC006`** | Legacy V6 Silk node detected | *"V6 Silk graphs are unsupported in v7; recreate the node using its `silk.*` replacement"* |

### Example Diagnostic Output
```text
error[WC001]: target `wasm` does not support 2 node(s) in `research_pipeline.weave`
  - node `n_04` (`silk.agent` — "Researcher"): Silk nodes require SilkRuntime and native sidecars
    fix: run with `weave` / `silk-cli` (or `--target exe --features silk` in M7.1 / `--target app --features silk` in M7.2)
  - node `n_09` (`WasmFunctionNode` — "Custom Filter"): nested WASM component loading is not supported
    fix: inline the component's Rust crate as a static plugin or run in `weave`
```

---

## 7. Target Artifact Specifications

| Target | Output Artifacts | Runtime Contract |
|---|---|---|
| **`exe`** | `<name>[.exe]` | CLI reading inputs from `--input <json\|arrow>` or stdin, writing outputs to `--output` or stdout; exit 0 on success, non-zero with structured error on failure. |
| **`lib`** | `lib<name>.a` / `<name>.lib` + `<name>.h` (C ABI via `weave_node.h` types) + optional Rust `rlib` | Single `evaluate(inputs, outputs)` entry point; zero-copy Arrow C Data for N-D arrays and tables. |
| **`node`** | `<name>.dll`/`.so`/`.dylib` + `weave-plugin.toml` + `weave-declaration-1` JSON | Drop-in compiled Weave node (`weave-node 1.3` `library` provider) collapsing the entire subgraph into one reusable node. |
| **`wasm`** | `<name>.wasm` (`wasm32-wasip2`) + `weave-plugin.toml` + SHA-256 pin | Exports `weave:node@1.3` (`--wit node`, default) or `weave:fn@1.0` (`--wit fn`, usable in both `WasmFunctionNode` and Silk's `ToolLoader`). |
| **`app`** *(M7.2)* | `<name>[.exe]` (standalone GPUI desktop app) | Launches a single `lace-gpui` window rendering the graph's mirror surface (and optional Silk UI/docks with `--features silk`). No canvas, no node palette, no Python. |

---

## 8. Licensing & Security Invariants

1. **License Transparency (`AGPL-3.0-only`):** Pure-compute targets (`M7 v1`) never depend on `silk-*` crates, `tokio`, or GPUI. Because Weave's core workspace (`weave-core`, `weave-stdlib`, etc.) and Silk are both `AGPL-3.0-only`, compiled binaries statically linking Weave/Silk crates inherit `AGPL-3.0-only` (and `--features silk` prints an explicit notice); if permissive user binaries are ever desired for pure-compute graphs, only the pure-compute runtime crates would need dual-licensing.
2. **Zero Python & Zero Qt:** Compiled artifacts never link `pyo3`, `libpython`, or Qt.
3. **Explicit Sandbox Metadata:** `--target wasm` artifacts never inherit ambient filesystem or network access; required preopens for Class 2 nodes are declared in the generated manifest.
4. **No Accidental Sidecar Bundling (Standing Rule 3):** M7.1 / M7.2 `--features silk` binaries discover `llama-server`, `silk-onnx-serve`, and `okf` at runtime (or from a sibling `sidecars/` folder) rather than embedding `onnxruntime` or `ggml` in-process.
5. **No Canvas-Editing Tools in Compiled Apps:** Graph-authoring (`place_node`, `connect`, etc.) and `node_dev_*` tools are excluded from compiled M7.1 / M7.2 binaries.

---

## 9. Acceptance Gates

### M7 v1 Gate (Required for Phase 6 / M8)
1. **Multi-suite compilation:** A test graph mixing `weave-stdlib`, `weave-numpy`, `weave-polars`, and `veil-kernels` compiles cleanly to all four headless targets (`exe`, `lib`, `node`, `wasm`) with **zero Python on `PATH`**.
2. **Bit-identical parity:** Outputs of `exe`, `lib`, `node`, and `wasm` match `weave-control`'s direct evaluation of the source `.weave` file bit-for-bit (including `weave-array` tensors and `Frame` tables).
3. **Round-trip conformance:** Both `--target node` and `--target wasm` outputs pass `weave-dev conform` and load back into `weave-gpui` / `weave-control` as working single nodes.
4. **Fail-fast refusal:** Compiling any v7 Silk fixture, a graph containing `WasmFunctionNode`, a graph containing a Python worker, or an `Action`-gated saver without `--headless-actions` exits with code `2` in `< 100 ms` (before invoking `cargo`) and reports all offending node UIDs in both text and `--json` modes.
5. **Dependency hygiene:** `cargo tree` on a generated M7 v1 project contains **0** `silk-*`, `gpui*`, `ort`, `lbug`, or `pyo3` crates.

### M7.1 Gate (Headless Silk `exe`)
* Compiling `fixtures/v7/prompt_agent_chat.weave` with `--target exe --features silk --policy deny-all` produces a working standalone executable that streams a scripted/local-LLM run, excludes graph-authoring/`node_dev_*` tools, and shuts down `SilkRuntime` cleanly.

### M7.2 Gate (Compiled GPUI `app`)
* Compiling a mirrored pure-compute graph (inputs + `Action` saver + `Display(plot|table|markdown)`) with `--target app` produces a standalone GPUI binary verified in a `TestAppContext` shell test (edits commit, actions fire, displays update, window close prunes cleanly).
* Compiling a mirrored v7 Silk fixture with `--target app --features silk` renders `AgentBodyView`, `PromptComposer`, `DecisionStrip`, and Silk docks with zero canvas chrome, canvas-editing/`node_dev_*` tools disabled, and clean `prune_window` / `SilkRuntime` teardown.

---

## 10. Micro-Decisions to Lock Before Coding M7 v1

1. **Default boundary inference for `exe` / `lib` / `node` / `wasm`:** When `--io-manifest` is omitted, infer inputs/outputs from **mirrored ports** first, fall back to **unwired top-level input nodes & terminal output ports** for `exe`, and require explicit mirror or `--io-manifest` for `lib` / `node` / `wasm`.
2. **Static linking of user Rust plugins:** Add an optional `[build.static]` crate-path entry to `weave-plugin.toml` so third-party Rust plugins can opt into M7 static linking rather than hitting `WC002`.
3. **Mirror layout hints for M7.2 (`--target app`):** Check whether Weave's existing `Surfaces` struct already carries group/section ordering or needs a small optional `section: Option<String>` + `order: i32` field.

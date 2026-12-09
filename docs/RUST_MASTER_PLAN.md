# Weave & Silk: Clean-Slate Rust Master Plan

**Date:** 2026-11-25  
**Baseline Snapshot:** Weave `2f3407a` (`dev_gui`), Silk submodule (`dev`), Lace-gpui `v0.0.8`  
**Supersedes:** [`RUST_APP_PLAN.md`](RUST_APP_PLAN.md) (retained as historical record of M0–M4 implementation notes and M5/M7 background)  
**Builds on:** [`RUST_UNTANGLE_PLAN.md`](RUST_UNTANGLE_PLAN.md) (R3–R9 / P0–P9), [`RUST_CORE_AND_GPUI_REVIEW.md`](RUST_CORE_AND_GPUI_REVIEW.md), and [`AGENT_PROTOCOLS_ACP_AHP_REVIEW.md`](AGENT_PROTOCOLS_ACP_AHP_REVIEW.md)

---

## 1. Purpose & What Changes from `RUST_APP_PLAN.md`

[`RUST_APP_PLAN.md`](RUST_APP_PLAN.md) assumed a **permanent Python-hybrid product**: `weave-gpui.exe` would ship a bundled `python-build-standalone` runtime (`runtime/python` + `runtime/site-packages`) just to run Weave's own standard node library (`weave.library`), every new UI control kind would be implemented twice (in PySide6 `spec_render.py` and in GPUI), `weave.sdk.rust` in Python would remain part of the developer loop, and Silk would run indefinitely as a long-lived Python service.

Deep-dive audits of both `Weave` and `Silk` at `2f3407a` showed that:
1. **The Rust host stack in this workspace (`58,637` lines across 15 crates) already owns the hard computer-science core:** graph engine, topological pull planner, scoped evaluation fence, undo/redo history state machine, document op log, bindings/surfaces, Arrow C Data zero-copy arrays, frozen WIT/JSON contracts, capability/grant plugin host, JSON-RPC + MCP control server, toolkit-free canvas/form view model (`weave-view`), and GPUI desktop shell (`weave-gpui` on `gpui-kit 0.8` + `lace-gpui` / `lace-widgets v0.0.8`).
2. **Almost every heavy engine Silk calls from Python is *already* an `opticsWolf` Rust crate wrapped in PyO3 just so Python could call it:** `macrame` (`libSQL` bitemporal ledgers), `embroider` (ONNX embeddings/rerankers/vision/deciders), `bobine` (PDF/Office/formula OCR → Markdown), `gossamer` (web fetch/search/JATS), `mordant` (GFM Markdown), `okfgraph` (now ported to a native Rust crate and CLI at [`opticsWolf/OKFgraph`](https://github.com/opticsWolf/OKFgraph)), `navette` (optical TMM), and `lace-gpui` (OKLCH theme engine + docking + widgets).
3. **Keeping Python in the middle of core Weave and Silk is now pure friction:** it forces dual-renderer UI maintenance, requires bundling CPython for trivial primitives (`Int`, `String`, `Path`, `Markdown`, `CodeDiff`), hits GIL/PyO3 boundaries, and leaves Silk coupled to 24 private Python Weave hooks (`weave_contract.py`).

### 1.1 Explicit Supersession Matrix (`RUST_APP_PLAN.md` → `RUST_MASTER_PLAN.md`)

| Area | Old Assumption in [`RUST_APP_PLAN.md`](RUST_APP_PLAN.md) | New Direction in `RUST_MASTER_PLAN.md` |
|---|---|---|
| **Core Weave Deployment (§1, M2, M8)** | Bundle `python-build-standalone` + `site-packages/weave` inside every Weave install. | **100% pure-Rust core Weave.** `weave-gpui`, `weave-control`, `weave-stdlib`, and `weave-dev` ship with **zero Python and zero Qt**. Python (`weave.sdk.worker`) is strictly an optional external plugin provider (`uv`-managed on demand only when a user loads a `.py` plugin set). |
| **Built-in Standard Library (M4)** | Convert `weave.library` to Python `NodeDef` and run it in Python child workers. | **Port the ~38 `weave.library` nodes to native Rust (`crates/weave-stdlib`)** linked directly into `weave-core` / `weave-gpui`, so standalone `weave-gpui` has a complete palette out of the box. |
| **UI Renderer Policy (M3, M4.4)** | Implement every new control kind and feature in **both** PySide6 (`spec_render.py`) and GPUI; consider `Engine.pull` for Qt (`M4.4`). | **Freeze Python/Qt UI feature parity immediately.** Drop `M4.4` permanently. Qt remains frozen strictly as a legacy reference (`--legacy`) until cutover (`Phase 6`). All new UI work lands in `weave-view` + `weave-gpui` + `weave-gpui-ext`. |
| **Cargo Workspace Layout** | A `rust/` subdirectory workspace excluded `apps/weave-gpui`, which maintains a separate 9,467-line `Cargo.lock` and duplicate `target/`. | **Single unified `Cargo.toml` workspace** (`Cargo.lock`, `target/`), using `default-members` so headless CI builds skip GUI system libraries unless `-p weave-gpui` or `--workspace` is requested. |
| **Silk Architecture (M6)** | Keep Silk in Python (`functions/`) as a long-lived Python background process on the bundled runtime. | **Port Silk 100% to Rust in its own `opticsWolf/Silk` repository**, consumed by `Weave` via **tagged git dependencies** (identical to `Lace-gpui`), with strictly unidirectional dependencies (`Weave -> Silk`, never `Silk -> Weave`). |
| **Local GGUF & ONNX Inference** | Python `llama-cpp-python[server]` + `FastAPI` (`llama_server.py`, `rerank_server.py`) and Python `embroider.serve` / `bobine_server.py`. | **Isolated native sidecars, zero Python:** upstream C++ **`llama-server` (`b11361+`)** for GGUF (`/v1/chat/completions`, `/v1/embeddings`, `/v1/rerank`, `/tokenize`, `/v1/systemone`), and a tiny Rust **`silk-onnx-serve`** binary linking `embroider` + `bobine` crates directly (keeping `onnxruntime` out of `weave-gpui.exe`). |
| **Silk Tools, `tool_loader` & MCP** | Python `@tool` classes, unsandboxed `exec_module` in `tool_loader.py`, and Python `asyncio` thread-per-MCP-server loops. | **Three-tier Rust tool architecture:** (1) ~45 compiled-in native Rust tools (`silk-tools`) sandboxed via `cap-std` + `FileGrants` + `ApprovalFloor`; (2) dynamic tools in `ToolLoader` executed as **sandboxed WASI Preview 2 WASM components** (`silk:tool@1.0`, unified with Weave's `weave:fn@1.0`) on `wasmtime`; (3) Rust **MCP Client** (`silk-mcp` via `rmcp` over `stdio` & Streamable HTTP/SSE). Internal Silk tools are **not** wrapped as MCP servers. |
| **`okfgraph` Integration** | Subprocess CLI probes (`okf model-info`) + duplicated Python model tables + HTTP calls to Python/CLI `okf`. | **Hybrid Control-Crate + Shared-Daemon (`okf serve`)** over Rust [`okfgraph`](https://crates.io/crates/okfgraph): link `okfgraph` with the `client` feature (metadata/pin types on `embroider`'s ORT-free `registry`) at compile time; run Rust `okf serve` as a per-DB daemon owning LadybugDB's exclusive file lock on `.okfgraph/okfgraph.db`. |
| **Node Build & Proof Tooling (M5, M6)** | `weave.sdk.rust` in Python drives scaffolding/builds; Python reference functions act as proof oracles. | **`crates/weave-dev` native Rust CLI** owns `scaffold`, `build`, `check` (tiers 1–3), `conform`, `prove`, `bench`, `compile`, and `serve` with zero Python dependency. |

---

## 2. Ground-Truth Baseline & Critical Blockers (`2f3407a`)

### 2.1 Measured Codebase Footprint

#### Rust Workspace (130 `.rs` files, 58,637 lines)

| Crate / App | Files | Lines | Current Role & Status |
|---|---:|---:|---|
| `apps/weave-gpui` | 20 | 12,079 | GPUI desktop shell (`edition = "2024"`, `gpui-kit 0.8.0`, `lace-gpui` / `lace-widgets v0.0.8`); File lifecycle, Lace dock, menus, all M3 control kinds |
| `crates/weave-core` | 21 | 11,770 | Graph engine, topological pull planner, `Document` ops, `History`, scoped `Fence`, `Bindings`, `Declaration`, dynamic `structure` |
| `crates/weave-view` | 17 | 9,596 | Toolkit-free view model: canvas gestures, subway/bezier routing, culling, forms, field menus, permissions, minimap |
| `crates/weave-control` | 14 | 5,233 | JSON-RPC 2.0 + MCP server, `Flight` background scheduler, `$table` windowing, `fs.list`, `NativeSession` |
| `crates/weave-py` | 10 | 5,227 | Transitional `weave_rs` PyO3 bridge for Qt app and Python parity tests (retires in Phase 6) |
| `crates/weave-provider` | 17 | 5,006 | Out-of-build kernel providers: `library` (`weave_node.h`), `wasm` (`wasmtime 49`), `process` (pipes + shared memory), `conform` |
| `crates/weave-plugin` | 6 | 3,166 | `weave-plugin.toml` resolver, capabilities, `.weave/grants.json`, WASM SHA-256 pins, namespaces |
| `sdk/weave-node` + `macros` | 8 | 2,037 | Guest SDK (`#[derive(Node)]`) compiling one Rust struct to `cdylib`, `wasm32-wasip2`, `process`, or static |
| `crates/weave-array` | 4 | 1,419 | 64B-aligned N-D array + zero-copy Arrow C Data Interface (`FixedShapeTensor`, interleaved complex) |
| `crates/weave-lint` + `-rust` | 6 | 1,689 | Tier-1 declaration/manifest linter (SARIF) + Tier-3 Rust source/Clippy linter |
| `crates/weave-contracts` | 2 | 656 | Frozen WIT (`weave:node` 1.0, 1.1, 1.2-draft) & JSON schemas (`weave-control`, `weave-ops`, `weave-plugin`) |
| `plugins/veil-kernels` + `demo` | 5 | 759 | Native `veil.solve` (`navette`) + `demo-kernels` |

#### Python Tree (`weave/` — 546 `.py` files, 170,772 lines, AST-verified `PySide6` imports)

| Area | Files | Qt-Importing Files | Total Lines | Lines in Qt Files | Clean-Slate Disposition |
|---|---:|---:|---:|---:|---|
| `weave/plugins/silk` (submodule) | 267 | 74 | 88,665 | 25,179 | `functions/` (43.4kL, 0% Qt) + `nodes/` & `widgets/` (19.7kL Qt) → **Port 100% to Rust in `opticsWolf/Silk`** |
| `weave/library` | 44 | 9 | 6,727 | 3,012 | 42 `NodeDef` nodes (4 held-back Qt demos) → **Port ~38 core nodes to `crates/weave-stdlib`** |
| `weave/plugins/numpy` + `polars` | 39 | 2 | 9,718 | 1,106 | 36/36 `NodeDef` → Fix worker packaging in Phase 1; port natively to `weave-numpy` / `weave-polars` in Phase 2b |
| `weave/canvas` + `node` + `themes` + `widgets` + `widgetcore` + `panel` + `group` | 140 | 119 | 53,692 | 48,527 | Legacy PySide6 host & bridges → **Freeze immediately; archive/retire in Phase 6** |
| `weave/engine` + `spec` + `sdk` + `registry` + `control` + `plugin` | 56 | 5 | 11,970 | 1,347 | Keep minimal ~400-line standalone `weave/sdk/worker.py` + `NodeDef` shim for optional external `.py` plugins; retire rest in Phase 6 |

---

### 2.2 Critical Seam Blockers Uncovered by the Audit (Must Close in Phases 0–1)

Before porting standard library or Silk nodes, three architectural choke points in the Rust tree must be fixed:

#### Blocker 1 — The `PluginKernel` / `weave-node 1.1` Choke Point
While `weave-core` (`Engine` + `Hooks`) and `weave-gpui` (`weave-view::Form`) support rich controls, dynamic ports/controls, actions, pulses, and formatted displays, **the out-of-process and plugin boundary (`weave:node@1.1`, `crates/weave-provider/src/kernel.rs`, and `weave/sdk/worker.py`) was never upgraded past P4/P5**:
1. **Named displays (`plot`, `table`, `markdown`, `code`, `diff`, `permission_tree` scope) are flattened into `"status"`:**
   - `weave/sdk/worker.py:53` serializes `ctx.display(name, value)` as `{"op": "status", "text": f"{name}: {value}"}`.
   - `weave-provider/src/kernel.rs:123` (`EngineHost::status`) hardcodes `self.ctx.display("status", Value::str(text))`.
   - Every plugin or worker node driving `Display(format="plot"|"table"|"markdown"|"code"|"diff")` or `PermissionTree` scope fails to update its display in `weave-gpui`.
2. **Dynamic structure (`facts` / `structure`) does not cross `PluginKernel`:**
   - `PluginKernel` leaves `Kernel::hooks()` as `None`, breaking all 23+ dynamic nodes (`MultiOutput`, `AdvancedPathNode`, `TypeAdapterNode`, `Code*Node`, `NumpyArrayNode`, `NumpyArraySlicerNode`, `NumpyRangeNDNode`, `AxisFollowsInput` nodes) whenever loaded via WASM, `cdylib`, or worker processes.
3. **`Action` buttons (`on_click`), `on_finished`, and `ui.pulse` are dropped:**
   - Saver/writer and manual action nodes (`TextSaverNode`, `AdvancedTextSaverNode`, `CountdownTimerNode`, `FileKeywordSearchNode`, `PolarsExcelWriterNode`) cannot receive button presses or emit `on_saved` pulses across `PluginKernel`.
4. **Mid-compute `displays`, `streams`, and `progress` are buffered until `Job` completion:**
   - `weave_core::node::Context` (`crates/weave-core/src/node.rs:308`) accumulates `displays`, `streams`, and `progress` in a `Vec` and applies them only inside `Engine::finish(job)`. Long-running nodes (`SlowTask`, `SilkAgentNode`) show nothing until `compute()` exits.

#### Blocker 2 — Lossy Rust Node Authoring (`Catalog` & `#[derive(Node)]`)
1. **Compiled-in `Catalog` kernels strip control schemas:** `Catalog::Entry` stores only `NodeSpec` (`ParamSpec { name, role, default, persist, enabled, history }`), and `Declaration::from_spec` (`declaration.rs:354`) guesses widget kinds from `default`'s runtime `Value`. As a result, `weave.math.arithmetic`'s `"op"` choice renders as a plain `"text"` field, and compiled-in Rust nodes lose `Choice` options, numeric `min`/`max`/`step`/`decimals`, `show_when`, `Separator`, `Heading`, `Path`, `Code`, `Markdown`, `Table`, `Plot`, and `PermissionTree`.
2. **`#[derive(Node)]` (`sdk/weave-node-macros`) lacks core Weave idioms:** It rejects fields carrying both `#[input]` and `#[param]` (preventing `BIDIRECTIONAL` input-backing widgets), hardcodes `"role": "INTERNAL"`, and has no attributes for `Display`, `Progress`, `Action`, `Separator`, `Heading`, `Path`, `Code`, `Markdown`, `Tree`, `Table`, `List`, `PermissionTree`, `show_when`, or dynamic `Hooks`.

#### Blocker 3 — Immediate Baseline & Portability Bugs (Phase 0 Targets)
1. **`weave-contracts` `revisions.rs` CRLF failure on Windows:** `include_str!` hashes `weave-node/1.0/*.wit` with `\r\n` when checked out under Windows `core.autocrlf`, breaking `a_frozen_revision_is_what_it_was_frozen_as`. Requires `.gitattributes` (`*.wit text eol=lf`) + LF normalization.
2. **Windows `$PLUGIN_DATA` lookup (`weave-provider/src/lib.rs:229`):** `Place::plugin_data()` checks only `HOME` and ignores `USERPROFILE`, returning `None` on Windows.
3. **High-core-count test races (`demo-kernels` / `weave-provider`):**
   - `DemoSpin` uses work-stealing `into_par_iter()` over short loops; on 32-core CPUs, 29–30 threads steal all chunks before the remaining 2–3 OS threads wake up (`native.rs:232,344`), and `60_000_000` total iterations finishes in ~55–62 ms (`< cancel_after + cancel_grace`), causing `conform.rs:84` (`WL208`) to race. Switching `DemoSpin` to `ctx.pool().broadcast(...)` + sizing its conformance example fixes both deterministically.
4. **Headless Python worker bugs (`suite_loader.py`, `registration.py`, `sdk/__init__.py`):**
   - `suite_loader.py:124,136` calls `iterdir()` without catching `OSError` / `PermissionError`.
   - `registration.py:30` `_qt_missing()` checks `PySide6` only, missing `shiboken6`.
   - `sdk/__init__.py:252` (`package_definitions`) imports `folder.name` (`"numpy"` / `"polars"`), colliding with PyPI `numpy`/`polars`, and walks `widgets/` subpackages that import Qt.

---

## 3. Target Multi-Repository & Workspace Architecture

### 3.1 Strict Unidirectional Dependency Graph

`Silk` remains in its separate repository (`https://github.com/opticsWolf/Silk`) and is consumed by `Weave` via **pinned git tags**, matching `Lace-gpui` (`https://github.com/opticsWolf/Lace-gpui`). Dependencies flow strictly **upward** (`Sibling Crates -> Silk -> Weave`, **never** `Silk -> Weave`):

```text
opticsWolf/Lace-gpui  (git tag v0.0.8+) ──┬──────────────────────────────────────┐
opticsWolf/OKFgraph   (crates.io / tag) ──┼──► opticsWolf/Silk (git tag v0.2+) ──┼──► opticsWolf/Weave
opticsWolf/macrame    (crates.io / tag) ──┤      ├─ silk-core                    │      ├─ crates/weave-contracts
opticsWolf/embroider  (crates.io)       ──┤      ├─ silk-ledger                  │      ├─ crates/weave-array
opticsWolf/bobine     (crates.io)       ──┤      ├─ silk-sandbox                 │      ├─ crates/weave-core
opticsWolf/gossamer   (crates.io / tag) ──┤      ├─ silk-tools                   │      ├─ crates/weave-stdlib      [NEW]
opticsWolf/mordant    (crates.io)       ──┘      ├─ silk-models                  │      ├─ crates/weave-plugin
opticsWolf/navette    (crates.io / tag) ─────────┤  silk-mcp                     │      ├─ crates/weave-provider
                                                 ├─ silk-okf                     │      ├─ crates/weave-lint{,-rust}
                                                 ├─ silk-acp                     │      ├─ crates/weave-control
                                                 ├─ silk-nodes                   │      ├─ crates/weave-view
                                                 ├─ silk-gpui                    │      ├─ crates/weave-gpui-ext    [NEW]
                                                 ├─ bins/silk-onnx-serve         │      ├─ crates/weave-silk        [NEW]
                                                 └─ bins/silk-cli                │      ├─ crates/weave-dev         [NEW]
                                                                                 │      ├─ plugins/veil-kernels
                                                                                 │      ├─ plugins/weave-numpy      [NEW]
                                                                                 │      ├─ plugins/weave-polars     [NEW]
                                                                                 │      ├─ sdk/weave-node{,-macros}
                                                                                 │      └─ apps/weave-gpui
```

**Version-Pin Invariant:** Whenever `Silk`'s `silk-gpui` crate bumps `gpui-kit` or `lace-gpui` / `lace-widgets`, `Weave`'s `Cargo.toml` `[workspace.dependencies]` pins the exact same tag so Cargo unifies `gpui`, `gpui-kit`, `lace-gpui`, and `lace-widgets` into a single crate instance inside `weave-gpui.exe`.

### 3.2 Unified `Weave` Cargo Workspace (`Cargo.toml`)

`Cargo.toml` owns every Rust crate and binary in `Weave`:
- `members` includes `apps/weave-gpui` alongside `crates/*`, `plugins/*`, and `sdk/*`.
- `default-members` lists all headless crates (omitting `apps/weave-gpui` and `crates/weave-silk/gpui`) so `cargo check` and `cargo test` on headless Linux/CI runners never require Wayland/Vulkan/XKB libraries unless `-p weave-gpui` or `--workspace` is passed.
- Common dependencies (`serde`, `serde_json`, `indexmap`, `rayon`, `sha2`, `thiserror`, `gpui-kit`, `lace-gpui`, `lace-widgets`, `wasmtime`, `arrow-array`) are pinned once in `[workspace.dependencies]`, eliminating duplicate `wasmtime`/`cranelift`/`arrow` builds.

### 3.3 `Silk` Cargo Workspace (`opticsWolf/Silk`)

`Silk` is structured so that `silk-nodes` and `silk-gpui` have **zero dependency on `weave-core` or `weave-gpui`**:
- **`silk-core`:** Event-driven `AgentLoop`, `GraphEngine` topologies, `Compaction` (`I9`), `PrefixGuard` (`I11`), `RunControl`, `ToolRegistry` / `ToolSet` / `Role` / `Hooks`, `DecisionSeam` / `DecisionRegistry` (`D48`, `D77`, `D82`), `StreamEvent` wire types, `UsageLimits`.
- **`silk-ledger`:** Direct Rust `macrame` (`TaskLedger`, `HistoryLedger`, and full-content `SessionStore` / `TranscriptLedger` for ACP/AHP replay), `rusqlite` `SqliteTaskStore`, `SpillStore`, and redacted `EventSink` telemetry.
- **`silk-sandbox`:** `FileGrants` (nearest-ancestor `Blocked | Read | ReadWrite` rules), handle-verified opens (`silk-sandbox::handle`: `GetFinalPathNameByHandleW` on Windows, `/proc/self/fd/<n>` on Linux; a file with more than one hard link is refused), per-canonical-path write locks, scrubbed child-process environments, `ApprovalFloor`, and `SuitePins` (`D3` SHA-256 verification).
- **`silk-tools`:** All ~45 built-in native Rust tools (`serde` + `schemars::JsonSchema`) + the `wasmtime` WASI Preview 2 `ToolLoader` (`silk:tool@1.0`) + `WeaveControlClient` (JSON-RPC client speaking `weave-control` over TCP/stdio/in-memory channel, replacing all 24 private Python hooks in `weave_contract.py`).
- **`silk-models`:** HTTP/SSE streaming clients (`reqwest` + `eventsource-stream`) for OpenAI, Anthropic, Gemini, Ollama, and custom endpoints; pure-Rust GGUF header parser (`gguf_meta`); HuggingFace Hub/cache resolver; `llama-server` (`b11361+`) process pool with `D47` `SessionAffinity` & `/v1/systemone` client; `Classifier` & `Ensemble` routing.
- **`silk-mcp`:** Rust MCP **client** (`rmcp` over `stdio` and Streamable HTTP / SSE) on a shared `tokio` runtime (`D19–D22` node-owned persistent sessions, credential-by-name injection, `<server_id>_` prefixing, `mcp_reach` audit).
- **`silk-okf`:** Hybrid compile-time `okfgraph` (`client` feature) model/space/pin integration + async HTTP `/ops/*`, `/jobs/*` & daemon lifecycle manager for Rust `okf serve`.
- **`silk-acp`:** ACP (`agent-client-protocol` crate) server and subagent client adapter over `silk-core` + `SessionStore` (`silk-cli acp`).
- **`silk-nodes`:** Declarative `weave-declaration-1` schemas, state migration hooks, and async/sync compute implementations for Silk's 53 node kinds, backed by `Arc<SilkRuntime>`; the 40 V6 class names are refused by `LEGACY_V6_CLASSES`, not aliased (§18).
- **`silk-gpui`:** Pure `gpui-kit` + `lace-gpui` / `lace-widgets` views for `DecisionInboxDock`, `GrantManagerDock`, and `SilkAgentNode`'s inline `DecisionStrip` + `RunQueueView` + `StopEscalation` bar (communicating strictly via a small `SilkUiBackend` trait).
- **`bins/silk-onnx-serve`:** Standalone Rust sidecar binary linking `embroider` and `bobine` directly so `onnxruntime` never enters `weave-gpui.exe`.
- **`bins/silk-cli`:** Standalone headless CLI (`silk run`, `silk acp`, `silk mcp-check`, `silk models`).

In `Weave`, **`crates/weave-silk`** (~300 lines, gated behind `--features silk` on `weave-gpui` and `weave-control`) adapts `silk-nodes` to `weave_core::Kernel` + `NodeFactory`, exposes `silk.*` control methods on `weave-control`, and registers `silk-gpui`'s docks and node body views into `weave-gpui-ext`.

---

## 4. Core Weave Contract & Engine Upgrades (Phase 1 Specifications)

### 4.1 Contract `weave-node 1.3` & Full `PluginKernel` Parity

Freeze a new contract revision **`weave-node 1.3`** across all three binders (`WIT` for WASM, `weave_node.h` for `cdylib`, and `process.md` for child processes / `weave.sdk.worker`), upgrading `PluginKernel` (`crates/weave-provider/src/kernel.rs`) so out-of-process, WASM, and `cdylib` nodes have **100% feature parity** with compiled-in `weave-core` kernels:

1. **Named & Typed Displays, Progress, Streams, and Pulses (`host` interface):**
   - `display(name: string, value: value)` replaces status-only reporting (`ctx.status(s)` becomes convenience sugar for `ctx.display("status", Value::Str(s))`). Array-backed table displays transfer via Arrow C Data (`library`), shared memory (`process`), or binary tensor buffer (`wasm`) without JSON stringification.
   - `progress(fraction: float64, message: option<string>)` updates the node's `Progress` bar and status live.
   - `stream(port: string, value: value)` emits live stream chunks to downstream `on_stream` consumers while `compute` is still running.
   - `pulse(port: string)` fires executive output ports (`UiEffect::Pulse`).
2. **Dynamic Structure & Lifecycle Hooks (`node` interface):**
   - `facts(inputs_json: string, params_json: string) -> result<string, string>` and `shape(facts_json: string) -> result<string, string>` (`DynamicPatch` JSON matching `weave_core::structure`).
   - `on_action(action: string, state: option<string>) -> result<action-outcome, string>` (allowing `Action` buttons to mutate state/intent flags, emit pulses, or request immediate evaluation).
   - `on_finished(state: option<string>) -> result<ui-effects, string>`.
   - `PluginKernel` implements `Kernel::hooks()` whenever a kind's `Declaration` sets `"dynamic": true` or declares `action` controls / `on_finished`.

### 4.2 Live Mid-Compute Streaming & Inbound Control (`Context` → `Flight` → `weave-gpui`)

To support interactive long-running nodes (`SlowTask`, `FileKeywordSearchNode`, `SilkAgentNode`, `SilkOrchestratorNode`):

1. **Outbound Live Effects Channel in `weave-core` & `weave-control`:**
   - Extend `weave_core::node::Context` with an optional bounded/unbounded sender `live: Option<Sender<LiveNodeEffect>>` (`Display { name, value }`, `Progress { value }`, `Stream { port, value }`).
   - When `Flight` (`crates/weave-control/src/flight.rs`) prepares a background `Job`, it attaches a `(NodeId, Sender<LiveNodeEffect>)` to the `Job`'s `Context`.
   - On every `Flight::step` poll (driven every 50 ms by `weave-gpui` or SSE/WebSocket clients), `Flight` drains pending `LiveNodeEffect`s **while the `Job` is still in flight**, immediately updating `Engine`'s live node display/progress map, forwarding `Stream` chunks to downstream `on_stream` nodes, and appending a coalesced `node.live` control event so `weave-gpui` repaints streaming Markdown, plots, tables, and progress bars at 20–60 Hz mid-run.
   - When `Job::run()` finishes, `Engine::finish(job)` reconciles final outputs and any trailing effects atomically without duplicating already-applied stream chunks.
2. **Inbound Mid-Compute Control Methods:**
   - Add extensible namespace dispatch to `weave-control` (`Session::register_namespace("silk", handler)`), allowing `weave-silk` to serve:
     - `silk.run_action { uid, action: "queue" | "steer" | "interrupt" | "soft_stop" | "force_stop" | "clear", message? }`
     - `silk.decisions.list {}`
     - `silk.decisions.answer { request_id, decision: "deny" | "allow_once" | "allow_run" | "allow_always", reason? }`
   - Because these act on `Arc<SilkRuntime>`'s lock-free `RunControl` / `DecisionRegistry` channels rather than acquiring the `Engine` mutex held only during `prepare`/`finish`, they wake a blocked `SilkAgentNode` inside `Flight`'s worker pool instantaneously without deadlocking the graph fence.

### 4.3 Full-Fidelity Rust Node Authoring (`Catalog` & `#[derive(Node)]`)

1. **`Catalog::Entry` Carries Full `Declaration`:**
   - Update `weave_core::kernels::Entry` (`crates/weave-core/src/kernels/mod.rs`) to store `declaration: Declaration` alongside `spec: NodeSpec` (`spec` is derived via `declaration.to_spec()`, **never** the reverse lossy `Declaration::from_spec`).
   - Immediately upgrade existing built-in kernels (`weave.math.arithmetic`, `weave.math.unary`, `weave.core.constant`, `weave.demo.slow`) so `"op"` is a true `Choice` dropdown with labels and ranges.
2. **Upgraded `#[derive(Node)]` (`sdk/weave-node-macros`):**
   - Support **all** `weave-declaration-1` control kinds and roles directly in Rust attributes:
     - `#[input(default = 0.0, min = -10.0, max = 10.0, label = "Gain")]` → emits **both** an `InputDecl` port and a `ControlDecl` with `role = Bidirectional`!
     - `#[param(...)]` → node-local control with `role = Internal`.
     - Control kind selectors: `choice = &[("Add", "add"), ...]`, `multiline`, `path(mode = "file" | "folder" | "save_file", filters = "...", history = 12)`, `code(language = "rust")`, `markdown`, `list(mode = "folder", editable = true)`, `tree(checkable = true)`, `table(columns = &[...], editable = true)`, `permission_tree`, `show_when = "mode == 'custom'"`.
     - Layout & non-value rows: `#[separator]`, `#[heading("Section")]`, `#[display(format = "plain" | "markdown" | "code" | "diff" | "table" | "plot", language = "...")]`, `#[progress]`, `#[action(label = "Save", handler = Self::on_save)]`.
     - Optional `#[node(..., dynamic = true, resident = true)]` implementing a safe `DynamicNode` trait (`facts` + `structure` + `on_finished`).

### 4.4 `crates/weave-gpui-ext` (`M3b` Extension Registry)

Create `crates/weave-gpui-ext` (depending only on `gpui-kit`, `lace-gpui`, `lace-widgets`, `weave-view`, and `serde_json`):
- **`ControlRenderer`:** Registers custom `x-<vendor>.<kind>` form controls (`build(ctx: &FieldCtx, window, cx) -> AnyView`). Reads `value`, `displays`, and `scope`; commits edits strictly through `FieldCtx::set_param(name, value)` so undo/redo, Copy/Paste Value, Reset, and `.weave` session files remain 100% uniform.
- **`BodyRenderer`:** Registers custom below-form or full-body views for specific node `kind`s (e.g., `SilkAgentNode`'s `DecisionStrip` + `RunQueueView` + `StopEscalation` bar), rendered both on the canvas node body (when expanded) and inside docked Inspector/Node panels.
- **`DockExtension`:** Registers application-level Lace sidebar/dock panels (e.g., Silk's `DecisionInbox` and `GrantManager` docks) into `WeaveWindow`'s `Sidebars` + Layouts menu.
- **Graceful Fallback:** Opening a `.weave` graph containing `x-silk.*` controls in a `weave-gpui` build compiled *without* `--features silk` renders clean read-only JSON fallback rows and ghost/placeholder nodes without failing to load or corrupting saved state on round-trip.

---

## 5. Silk 100% Rust Architecture (`opticsWolf/Silk`, Phases 3–5)

### 5.1 Serializable Wire Descriptors + `Arc<SilkRuntime>`

Python Silk passed live mutable Python objects (active thread pools, sockets, `RLock`s, closures) across 14 custom port types (`silk_ports.py`), preventing out-of-process execution and wire inspection. In Rust Silk, **every port value on a Weave wire is a pure, `Serialize + Deserialize + Clone` descriptor (`Value::Map` / JSON)**, while live OS resources live inside a host-owned **`Arc<SilkRuntime>`**:

| Silk Port Type | Rust Wire Value (`Serialize + Deserialize`) | Backing Actor in `Arc<SilkRuntime>` |
|---|---|---|
| `model_handle` | `ModelHandle { route: Pool(PoolId) \| Endpoint(EndpointSpec) \| Chain(Vec<ModelHandle>), capabilities, context_len, pricing }` | `LlamaPoolManager` + HTTP `ClientPool` |
| `silk_toolbox` / `silk_toolset` | `ToolSetSpec { base_tools: Vec<ToolId>, wasm_tools: Vec<WasmToolPin>, mcp: Option<McpBundle>, grants: FileGrants, floor: ApprovalFloor, hooks: Vec<HookSpec>, plan_ledger: Option<LedgerRef> }` | Stateless builder resolved per run against `SilkRuntime` registries |
| `mcp_servers` | `McpBundle { servers: Vec<McpSessionRef>, disabled_tools: BTreeSet<String> }` | `McpSupervisor` (`tokio` tasks per `(node_uid, server_id)`) |
| `okf_graph` | `OkfHandle { db_path: PathBuf, daemon_url: String, space: String, model_lane: OkfLaneSpec }` | `OkfDaemonManager` (1 shared `okf serve` per canonical `db_path`) |
| `silk_classifier` | `ClassifierSpec { mode: Rules \| Onnx(OnnxRef) \| Llm(Box<ModelHandle>), bands: Vec<Band>, thresholds }` | `OnnxSidecarManager` / `LlamaPoolManager` |
| `silk_memory` / `silk_ledger` | `LedgerRef { db_path: PathBuf, namespace: String, embedder: Option<EmbedderRef> }` | `LedgerRegistry` (**one** `macrame` handle per canonical `db_path`, eliminating multi-node lock races) |
| `agent_message` / `silk_events` | `AgentMessage` / `StreamEvent` (typed JSON envelopes) | Pure data on wires and streams |

### 5.2 Local GGUF Sidecar (`llama-server` `b11361+`) & ONNX/Doc Sidecar (`silk-onnx-serve`)

1. **`llama-server` (`b11361+`) Native Sidecar (`silk-models::llama_pool`):**
   - Replaces `llama-cpp-python`, `FastAPI`, `llama_server.py`, and `rerank_server.py` completely.
   - **Pre-boot GGUF Header Reader (`gguf_meta.rs`, ~150 lines):** Reads GGUF v2/v3 binary headers directly from disk without loading weights — extracting `general.architecture`, `<arch>.context_length`, `<arch>.embedding_length`, `<arch>.pooling_type`, chat templates, and rerank templates for instant validation and VRAM/slot sizing.
   - **Process Lifecycle & Crash Isolation:** Spawns `llama-server` on `127.0.0.1:0` (or ephemeral port), bound to a **Win32 Job Object** (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) on Windows and process group / `PR_SET_PDEATHSIG` on Unix so crashed or closed `weave-gpui` windows never orphan GPU processes.
   - **Endpoints Served Natively by `llama-server` (`b11361+`):**
     - `POST /v1/chat/completions` (streaming SSE + grammar/JSON schema + tool calls + `cache_prompt` slot affinity `D47` via `SessionAffinity` LRU mapping `(conversation_id -> slot_id)`).
     - `POST /v1/embeddings` (dense vectors).
     - `POST /v1/rerank` (cross-encoder reranking; plus a lightweight client-side `/v1/completions` `logprobs` scorer for causal Qwen3 reranker GGUFs exported without a classification head).
     - `POST /tokenize` (exact token count & preflight context budgeting).
     - `POST /v1/systemone` (fast System-1 logit/classification probes).

2. **`silk-onnx-serve` Isolated Rust Sidecar (`bins/silk-onnx-serve`):**
   - Keeps `onnxruntime.dll` / `.so` / `.dylib` strictly out of `weave-gpui.exe` (preventing symbol/allocator/TLS collisions with GPU drivers), while eliminating Python `embroider.serve` and `bobine_server.py`.
   - Links `embroider` (`=0.16.0`, the version `okfgraph` pins) and `bobine` (`0.10`) Rust crates directly on `axum` + `tokio`, exposing:
     - `GET /v1/models`, `POST /v1/embeddings`, `POST /v1/images/embeddings`, `POST /v1/rerank`, `POST /v1/systemone`, `POST /tokenize` (`embroider`);
     - `POST /v1/convert` (`bobine` PDF / DOCX / PPTX / XLSX / HTML / formula OCR → Markdown).
   - Managed on demand by `SilkRuntime::onnx_pool` with idle timeout, health checks, and shared model ref-counting across nodes.

### 5.3 Three-Tier Sandboxed Tool Architecture & Unified WASM (`silk:tool@1.0` = `weave:fn@1.0`)

Every tool executed by Silk passes through `SilkSandbox` (`FileGrants` ceiling + `ApprovalFloor` + `DecisionSeam` human gate + `HookChain` pre/post hooks):

1. **Tier 1 — Compiled-In Native Rust Core Tools (`silk-tools`, ~45 tools across 15 modules):**
   - Schemas generated at compile time via `#[derive(Deserialize, schemars::JsonSchema)]` (replacing `pydantic`).
   - **Capability-Enforced Filesystem Access:** File read/write/edit/patch/glob/ripgrep tools resolve paths through `FileGrants` (nearest-ancestor match: `Blocked | Read | ReadWrite`, symlinks canonicalized on disk before grant check) and operate through handle-verified opens (no `cap-std` and no `dirfd`: the opened handle's final path and link count are what get checked) + per-file locks in `PathLocks` + unified diff generation (`similar` crate).
   - **Subprocess Toolchain Execution (`toolchains`):** Git/Cargo/compiler invocations run only against declared `ToolchainSpec` allowlists with scrubbed environments (stripping `API_KEY`/secret env vars), bounded output (`SpillStore` on overflow), timeout kill-trees, and mandatory `ApprovalFloor` checks.
   - **Sibling Rust Crate Tools:** Web fetch/search via `gossamer`; PDF/Office ingestion via `silk-onnx-serve` (`bobine`); knowledge-graph search/ingest via `silk-okf`; task & memory recall via `silk-ledger` (`macrame`); graph inspection/authoring & Rust/WASM node development via `WeaveControlClient` + `weave-dev`!

2. **Tier 2 — Sandboxed Dynamic Tools via WASI Preview 2 WASM (`ToolLoader` + `weave:fn@1.0`):**
   - Replaces Python Silk's unsandboxed `tool_loader.py` (`importlib.exec_module` on arbitrary `.py` files).
   - Unifies Weave M6's `weave:fn` and Silk's `ToolLoader` into **one shared WIT contract (`weave:fn@1.0` / `silk:tool@1.0`)** in `weave-contracts`:
     ```wit
     package weave:fn@1.0.0;

     interface types {
         record fn-decl {
             name: string,
             description: string,
             params-schema-json: string,
             returns-schema-json: string,
             side-effects: bool,
         }
     }

     world tool-component {
         import wasi:cli/environment@0.2.0;
         import wasi:filesystem/types@0.2.0;
         import wasi:filesystem/preopens@0.2.0;
         export list-functions: func() -> list<types.fn-decl>;
         export call: func(name: string, args-json: string) -> result<string, string>;
     }
     ```
   - **Execution Guarantees (`wasmtime`):**
     - Each tool call instantiates a fresh `Store` with a `WasiCtx` built **strictly from the calling agent's `FileGrants`** (`DirPerms::READ` + `FilePerms::READ` for `Read` roots; `MUTATE` added only for `ReadWrite` roots; `Blocked` subpaths denied by a virtual filtering filesystem wrapper), **no** ambient `std::env`, network sockets disabled unless explicitly granted, linear memory capped (default 64 MiB), and wall-clock timeout enforced by `wasmtime` epoch interruption.
     - Unreviewed WASM tools written by `SilkToolWorkshopNode` or placed in `<project>/.silk/tools/*.wasm` require human approval + SHA-256 build-pin verification (`SuitePins` `D3`) before loading, and **any `weave:fn@1.0` component can also be dropped directly onto the Weave canvas as a graph node (`WasmFunctionNode`)**!

3. **Tier 3 — Model Context Protocol *Client* (`silk-mcp`):**
   - Ports Python Silk's `mcp_session.py` and `mcp_toolset.py` (`SilkMCPServerNode` + `SilkMCPAggregatorNode`) to Rust using `rmcp` over `stdio` and `Streamable HTTP` / `SSE` on a single shared `tokio` runtime (eliminating Python's background-thread-per-event-loop workaround).
   - Preserves all Silk security invariants (`D19–D22`): persistent node-owned sessions, credential injection by secret **name** (never storing raw tokens in `.weave` files), mandatory `<server_id>__<tool>` namespacing, tool filtering, `ApprovalFloor` enforcement (`ReadOnly` vs `Mutating` / `External`), and `mcp_reach` capability reporting.
   - Internal Silk tools are **never** wrapped as loopback MCP servers — they stay zero-overhead in-process Rust traits (`Tool`) or `wasmtime` components.

### 5.4 Interfacing with Rust `okfgraph` (`crates.io/crates/okfgraph`, `opticsWolf/OKFgraph`)

Because `okfgraph` is now a native Rust crate and CLI (`okf` / `okf-mcp`), `silk-okf` uses a **Hybrid Control-Crate + Shared-Daemon (`okf serve`)** architecture:

1. **Compile-Time Control & Registry Sharing (In-Process Crate):**
   - `silk-okf` links `okfgraph` with the `client` feature only (no LadybugDB, no ORT, no SQLite inside `weave-gpui.exe`) and builds its model tables from `okfgraph::meta::models`, itself built on `embroider`'s ORT-free `registry` feature, so `KNOWN_MODELS`, `MODEL_LADDERS`, `VISION_MODELS`, space pins, and offline `.okfgraph` pin checks have **one Rust source of truth**, deleting ~1,850 lines of duplicated Python tables and eliminating `okf model-info` subprocess spawns.
2. **Runtime Execution via Shared Per-DB `okf serve` Daemon:**
   - **Why `okf serve` stays a daemon process rather than opening `.okfgraph/okfgraph.db` inside `weave-gpui.exe`:**
     1. **LadybugDB holds an exclusive OS file lock** per database directory. Running `okf serve` as one shared daemon per canonical `.okfgraph/okfgraph.db` allows `weave-gpui`, the `okf` CLI, `okf-mcp` in external IDEs, and multiple Silk nodes/windows to query and ingest into the same graph concurrently without lock errors!
     2. **`onnxruntime` isolation:** Keeps ORT out of `weave-gpui.exe` when `okf serve` runs its built-in `embroider` / `bobine` lane.
   - **Discovery:** `okf serve` writes a discovery record `<db>.serve.json` next to the database (format 1: `url`, `pid`, canonical `db_path`, `started_at`, `version`, `contract`, `auth`, `token_file`) plus a bearer token in `<db>.serve.token`, and the manager calls `okfgraph`'s async `OkfClient::connect`, which finds that record, checks `/health` and the `okf-ops/1` contract, and reads the token. `OkfDaemonManager` in `SilkRuntime` uses it.
   - When no live daemon answers, it spawns `okf serve --db <db> --port 0 --idle-exit <secs> --settings <file>` and holds a lease (`POST /leases`), so a shared daemon stops only when nobody needs it. Communication is typed `/ops/*` and `/jobs/*` HTTP.
3. **Three Clean Model Lanes into `okf serve`:**
   - **Lane A — Unwired (Zero-Config Default):** When `SilkOKFStoreNode` has no external embedder wired, `okf serve` uses its own compiled-in Rust `embroider` (`embeddinggemma-2` + optional vision partner) and warm `bobine` converter in-process inside `okf serve` — zero extra sidecars.
   - **Lane B — Shared ONNX (`OnnxLoaderNode` → `silk-onnx-serve`):** When one ONNX model is wired to multiple graph nodes (e.g., `SilkOKFStoreNode` + `SilkMemoryNode` + `SilkClassifierNode`), `silk-onnx-serve` loads the weights **once** in RAM/VRAM, and `okf serve` attaches through the settings file with `backend = external` and `embed_identity = auto` (`GET /v1/models` space pin verification, preserving `abs=0` vector parity with internal `embroider`).
   - **Lane C — Local GGUF (`EmbedderLoaderNode` / `RerankerLoaderNode` → `llama-server` `b11361+`):** `silk-models` inspects the GGUF header (`embedding_length`, `pooling_type`, `chat_template.rerank`) before boot to size the process, starts `llama-server`, and attaches `okf serve`'s external lane through the settings file with `embed_counter = server-tokenize` (`POST /tokenize`) and the deterministic pin `gguf/<stem>+p<6hex>:<dim>`, built from llama-server's `GET /v1/models` metadata rather than the file header.
   - **Settings, not flags:** every lane is configured with a settings file (`okf serve --settings <file>`), whose schema also drives the Knowledge Graph node's form.

### 5.5 Ledgers (`macrame`), Full Transcript Store & ACP/AHP Readiness

Following [`AGENT_PROTOCOLS_ACP_AHP_REVIEW.md`](AGENT_PROTOCOLS_ACP_AHP_REVIEW.md) §2.5:
1. **`macrame` Rust Crate Direct Integration (`silk-ledger`):** `LedgerRegistry` opens at most **one** `macrame` write-actor handle per canonical SQLite/libSQL file path and shares `Clone` handles across all graph threads — eliminating the Python `macrame-db` multi-thread contention seen in `test_silk_task_ledger.py`.
2. **Strict Separation of Telemetry Sink vs. Full Session Store:**
   - `EventSink` (`~/.weave/silk/runs/*.jsonl`) remains **metadata-only and redacted** (lengths and key names only) for safe post-run diagnostics.
   - A separate, explicit **`SessionStore` (`TranscriptLedger`)** keyed by `session_id` persists full user/assistant turns, steered messages, tool call arguments/results, plans, diffs, and permission outcomes with explicit retention/privacy controls.
3. **ACP Edge (`silk-acp`):** Built on the official Rust `agent-client-protocol` crate over `silk-core` + `SessionStore`, allowing `silk-cli acp` (and `weave-gpui`) to expose Silk to Zed, Cursor, Codex, Gemini CLI, and other ACP clients (`initialize`, `session/new`, `session/prompt`, `session/update`, `session/request_permission`, `session/cancel`, `session/load`), and allowing Silk's orchestrator to drive external ACP coding agents under `RelaySeam` + `FileGrants`.

### 5.6 Silk Nodes & GPUI Studio Surface (v7 Clean-Slate Rust Kinds; Temporary V6 Porting Harness Through M-S9b)

*(Amended 2026-12-04: Rust Silk targets a clean **v7** wire/graph contract — canonical `ModelHandle`, separate `embedder_model` and `events` port types, native `weave-declaration-1` controls — without carrying permanent V6 Silk migration compatibility. V6 fixtures and `supersedes` aliases stay active strictly as a porting checklist through M-S9b and are replaced by a Silk-scoped v7 version guard + native v7 fixtures post-M-S9b/c. Non-Silk V6 graphs for `weave-stdlib`, `weave-numpy`, `weave-polars`, and Veil remain supported.)*

- **Deprecated nodes retired to `supersedes` migration aliases (2):** `SilkOnnxEmbedderNode` and `SilkOnnxRerankerNode` migrate automatically on load to `OnnxLoaderNode` (`role = "embedding" | "reranker" | "vision" | "decision"`).
- **Pure declarative `weave-declaration-1` Rust nodes (~32 kinds):** Model loaders (`OpenAI`, `Anthropic`, `Gemini`, `Ollama`, `CustomEndpoint`, `LlamaCppLoader`, `EmbedderLoader`, `RerankerLoader`, `OnnxLoader`, `ModelRouter`, `FallbackChain`, `InferenceSettings`), Classifier & Ensemble (`Classifier`, `Ensemble`), Knowledge & Memory (`OKFStore`, `OKFIngest`, `OKFQuery`, `OKFTools`, `Memory`, `TaskHub`, `PlanViewer`, `HookMonitor`), MCP (`MCPServer`, `MCPAggregator`), Multi-Agent topologies (`SubAgent`, `GraphInvoke`, `Map`, `VerifyGate`, `HumanGate`, `Debate`, `ContractNet`), Toolchains (`Toolchain`, `ToolLoader`), and `ChatDisplay`. All render natively through Weave M3's existing Lace controls (`Choice`, `Path(history=N)`, `TextList`, checkable `Tree`, editable `Table`, `Markdown`, `Display(format="markdown"|"table"|"code"|"diff")`, `Progress`, `Action`).
- **Rich GPUI-extended nodes (~6 kinds) + 2 Window Docks (`silk-gpui` via `weave-gpui-ext`):**
  1. `SilkAgentNode` & `SilkOrchestratorNode`: declarative config form + custom `AgentBodyView` (`RunQueueView`, `StopEscalation` button, live token/cost badge, inline 4-action `DecisionStrip`: *Deny / Allow Once / Allow This Run / Always Allow*).
  2. `SilkPromptNode`: multi-turn composer with **Send / Queue / Steer / Interrupt** mode bar wired to `silk.run_action`.
  3. `SilkToolBoxNode`, `SilkToolSetNode`, `SilkRoleNode`: searchable checkable `ToolTree` + per-hook schema config popover + `PresetBar`.
  4. **Window Docks (`Sidebars`):** `DecisionInboxDock` (live cross-graph approval queue) and `GrantManagerDock` (project capability/path grants & build pins).

---

## 6. Native Weave Standard Library, Scientific Plugins, SDKs & Compiler

### 6.1 `crates/weave-stdlib` (~38 Compiled-In Core Nodes, Phase 2a)

Port all general-purpose `weave.library` nodes to pure Rust in `crates/weave-stdlib` (preserving exact `kind` / class names and `node_state_manifest.json` saved-state keys so existing V6 `.weave` files open seamlessly without Python!):

**Status: done (39 nodes).** The class names, ports, controls and saved state are V6's. The declarations are exported from the Python definitions (`declarations/*.json`, by `export_declarations.py`) and held to `node_state_manifest.json`. `PythonArithmeticNode` and the other math kernels were already in `weave-core`.

| Category | Nodes in `crates/weave-stdlib` | Rust Implementation Notes |
|---|---|---|
| **Inputs (6)** `basic` | `IntInputNode`, `FloatInputNode`, `StringInputNode`, `TextBoxInputNode`, `BoolInputNode`, `TextListNode` | Python `int()`/`float()`/`str()` semantics (`py.rs`); `splitlines` as Python |
| **Conversion & Flow (6)** | `FloatToIntConverterNode`, `TypeAdapterNode`, `MultiIntOutputNode`, `MultiFloatOutputNode`, `MultiTextOutputNode`, `MultiBoolOutputNode` | dynamic `structure()` on `TypeAdapter` and `Multi*`, facts and structures checked against V6's |
| **Generators (2)** | `IntRangeListNode`, `FloatRangeListNode` | numpy-style `arange` |
| **Paths (7)** | `FilePathInputNode`, `FolderPathInputNode`, `PathJoinNode`, `PathSplitNode`, `FileNameResolverNode`, `PathResolverNode`, `AdvancedPathNode` | `PyPath` (Python `pathlib` rules, paths emitted as `str(Path)`); dynamic `mode` structure |
| **File Access (3)** | `FolderListNode`, `FileSelectorNode`, `FilePermissionNode` | the `file_access` rules (longest covering rule, downselect never raises a grant); `file_permissions` / `dirpath_list` port types and the `dirpath` → list cast (`register_types`) |
| **Text & File I/O (5)** | `TextFileLoaderNode`, `TextFileSaveNode`, `AdvancedTextLoaderNode`, `AdvancedTextSaverNode`, `FileKeywordSearchNode` | utf-8 / latin-1 / ascii / utf-16 / cp1252, cancellable save delay, `Action` intent, `ui.pulse("on_saved")`, byte-counted progress |
| **Markdown & Code/Diff (7)** | `MarkdownInputNode`, `MarkdownEditInputNode`, `MarkdownDisplayNode`, `CodeInputNode`, `CodeEditInputNode`, `CodeDisplayNode`, `CodeDiffNode` | `markdown` crate (CommonMark + GFM, raw HTML escaped); dynamic `language` structure; `difflib` ported line for line |
| **Displays & Demos (3)** | `GenericDisplayNode`, `CountdownTimerNode`, `LongRunningTaskNode` | V6's `ValueConverter` text for every value kind and ndarray; streamed timer |

*(The 4 Qt-only widget gallery/example nodes — `example_simple_panel`, `example_status_badge`, and the 2 `SyncButton` galleries — stay legacy-only and retire in Phase 6.)*

### 6.2 Scientific Suites: `weave-numpy` & `weave-polars` (Phase 2b)

- **Immediate Bridge (Phase 0/1):** Fix `package_definitions` + add `weave-plugin.toml` to `weave/plugins/numpy` and `weave/plugins/polars` so existing `.weave` scientific graphs already run in `weave.sdk.worker` when a user opts into Python plugins.
- **Native Rust Replacement (`plugins/weave-numpy` & `plugins/weave-polars`):**
  - **`plugins/weave-numpy` (33 nodes):** Built directly on `weave-array` (64B-aligned N-D tensors) + `ndarray` + `realfft` / `rustfft` + `statrs` (`unary_math`, `arithmetic`, `reduction`, `logic`, `array_ops`, `linalg`, `list_to_array`, `complex_combiner`, `constants`, `array`, `statistics`, `histogram`, `correlation`, `rolling`, `outlier`, `hypothesis`, `signal_generator` 1D/2D all 18 waveforms, `range_nd`, `slicer`, `tableview`). Zero Python, full `rayon` multi-core parallelism!
  - **`plugins/weave-polars` (3 nodes):** Built on the native Rust `polars` crate (`ExcelReader` via `calamine`, `ExcelWriter` via `rust_xlsxwriter`, and `PolarsTableView` streaming Arrow record-batch windows directly into `weave-control`'s `$table` / `node.table` protocol — closing the `RUST_APP_PLAN` M4 gap where GPUI could not render Python DataFrame cells!).

### 6.3 `crates/weave-dev` CLI, Multi-Language SDKs (`M5`) & Graph Compiler (`M7`)

1. **`crates/weave-dev` (Phase 1):** Native Rust CLI replacing `weave/sdk/rust.py` and `python -m weave.sdk`:
   - `weave-dev scaffold <lang> <dir>` (`rust`, `c`, `cpp`, `ts`, `python`). C/C++ implement `weave_node.h` as a native library; TypeScript (`src/weave_node.ts` + `src/nodes.ts`) and Python (`NodeDef`) are process nodes run from source (`node` ≥ 23.6 strips the types; `WEAVE_NODEJS` names it)
   - `weave-dev build <dir> [--target wasm|library|process]` (cargo for Rust; MSVC `cl` via the registry, or `$CC`/`cc`, for C/C++; nothing to build for TS/Python)
   - `weave-dev check <dir>` (runs Tier-1 `weave-lint` + Tier-3 `weave-lint-rust` / `clang-tidy` / `tsc` / `weave.sdk.lint`, plus WL530/WL531 for TS and WL541 for C/C++ standard-output writes; a missing tool is an info note)
   - `weave-dev conform <set_dir>` (Tier-2 `weave-provider::conform`)
   - `weave-dev prove <candidate> --against <reference>` & `weave-dev bench <set_dir>`
   - `weave-dev compile <graph.weave> --target exe|lib|node|wasm` (`M7`)
   - `weave-dev serve [<set_dir>...] [--headless | --mcp] [--tcp ADDR]` (a headless Weave with the developer's sets loaded, serving the control API or MCP)
2. **Native Graph Compiler (`M7`, Phase 5/6):** Because `weave-stdlib`, `veil-kernels`, `weave-numpy`, `weave-polars`, and `silk-nodes` are all **native Rust crates**, `weave-dev compile graph.weave --target exe|lib|node|wasm` links the graph's kernels directly with LTO + `rayon` branch parallelism — no embedded CPython needed!

---

## 7. Phased Execution Roadmap & Acceptance Gates

### Phase 0 — Baseline Stabilization, Hygiene & Unified Cargo Workspace (`Weave`, 2–3 days)
- **Scope:**
  1. Add `.gitattributes` (`*.wit text eol=lf`, etc.) and normalize WIT contracts to LF so `weave-contracts` `revisions.rs` passes on Windows.
  2. Fix `Place::plugin_data()` (`HOME` → `USERPROFILE` fallback on Windows) in `weave-provider/src/lib.rs`.
  3. Switch `DemoSpin` (`demo-kernels/src/lib.rs`) to `ctx.pool().broadcast(...)` and tune its conformance example / `conform.rs` grace window so 32+ core machines pass `native.rs` and `conform.rs` deterministically.
  4. Fix headless Python worker seams (`suite_loader.py` `OSError` guard, `shiboken6` in `registration.py::_qt_missing`, dotted package resolution + `widgets/` skip in `weave/sdk/__init__.py::package_definitions`).
  5. Unify `Cargo.toml` and `apps/weave-gpui/Cargo.toml` into one Cargo workspace (`Cargo.lock`, `target/`), update `smoke_bundled.py` & `test_gpui_gate.py` target paths, remove merged worktree `weave/.claude/worktrees/wonderful-jones-0a6049`, and update `.gitignore`.
  6. **Freeze Python/Qt UI feature work** (`weave/canvas`, `weave/widgets`, `weave/widgetcore`).
- **Done when:**
  - `cargo test --manifest-path Cargo.toml` (all default headless crates) passes with **0 failures**.
  - `cargo check --manifest-path Cargo.toml -p weave-gpui --features plugins-wasm --tests` succeeds with **0 warnings/errors** using the single `Cargo.lock`.
  - `pytest tests/test_declarations.py tests/test_view_parity.py tests/test_rust_backend.py tests/test_rust_document.py` passes with no environment workarounds.

---

### Phase 1 — Close Weave's Core Rust Seam Gaps (`Weave`, 1.5–2 weeks)
- **Scope:**
  1. **Full `Declaration` in `Catalog` + Rich `#[derive(Node)]` (`weave-core`, `weave-node`, `weave-node-macros`):** Preserve full `Declaration` on `Catalog::Entry`; add `BIDIRECTIONAL` (`#[input(default = ...)]`), `Choice`, `Path`, `Code`, `Markdown`, `Tree`, `Table`, `List`, `PermissionTree`, `Display`, `Progress`, `Action`, `Separator`, `Heading`, `show_when`, and `DynamicNode` hooks to `#[derive(Node)]`.
  2. **Contract `weave-node 1.3` + `PluginKernel` Parity (`weave-contracts`, `weave-provider`, `weave/sdk/worker.py`):** Named/typed `display(name, value)`, `progress`, `stream`, `pulse`, and `Hooks` (`facts`, `shape`, `on_action`, `on_finished`) across WASM, `cdylib`, and process/worker backends; add `weave-plugin.toml` manifests to `numpy` and `polars`.
  3. **Live Mid-Compute Streaming (`weave-core` + `weave-control` `Flight`):** Live `mpsc` effect drain on every `Flight::step` tick + extensible namespace RPC hook (`Session::register_namespace`).
  4. **`crates/weave-gpui-ext` (`M3b`) & `crates/weave-dev` CLI:** Ship custom control/body/dock extension traits + native Rust `weave-dev` CLI (`scaffold`, `build`, `check`, `conform`, `prove`, `bench`).
- **Done when:**
  - Dynamic `structure()`, `Action` buttons, `ui.pulse`, `Display(format="plot"|"table"|"markdown"|"code"|"diff")`, and `PermissionTree` pass conformance identically across compiled-in Rust, `cdylib`, `wasm32-wasip2`, and out-of-process worker backends.
  - A background `SlowTask` / streaming kernel updates GPUI's progress bar and readout **live at >=20 Hz while `compute()` is still running**.
  - `weave-gpui-ext` passes M3b's custom-control + fallback shell tests, and `weave-dev` scaffolds, builds, lints, and conforms a Rust WASM/native node with zero Python on `PATH`.

---

### Phase 2 — Native Rust Standard Library & Scientific Suites (`Weave`, 2–3 weeks)
- **Scope:**
  1. **Phase 2a — `crates/weave-stdlib`:** Port all ~38 general-purpose `weave.library` nodes to native Rust, preserving exact V6 class names and saved-state schemas (`node_state_manifest.json`). Link `weave-stdlib` into `weave-core` / `weave-control` / `weave-gpui` by default.
     - **Status: done.**
       - **The port.** All 39 nodes are ported. Hosts link the library through `weave-control`'s `stdlib` feature: `NativeSession` opens on `weave_stdlib::catalog()` and registers the file port types. `weave-control` names no catalog of its own by default (W5.3), so `weave-host` turns on `full-catalog` for the `weave-control` binary, and `weave-gpui` and `weave-dev` ask for it themselves; `weave-view`'s `local` client takes the contract alone (`default-features = false`) and serves whatever host it is running in enabled. `weave-core` can't link it itself, because the stdlib depends on the core.
       - **The proof.** `tests/v6_session.rs` loads a session V6 saved (`tests/fixtures/v6_library.weave`, one of every node, wired and edited). Every node is native and every wire holds, the edits evaluate, and it saves back byte-stable. V6 opens that save again with all 39 nodes and their values.
       - **Not saved by a native host:**
         - the Qt widgets' records (`recorded: false`; the `document` part carries the state);
         - the action buttons' labels, which V6 writes as params;
         - whether a node was mid-compute.
       - **Not ported:**
         - the old pre-`facts` state of `AdvancedPathNode` / `TypeAdapterNode` (`legacy_facts`);
         - *(Ported in M8: `GenericDisplayNode` `on_stream` preview hook renders live upstream chunks mid-run.)*
       - **Differs from V6:** `MarkdownDisplayNode`'s HTML comes from the `markdown` crate, not V6's own converter, so it can differ in detail.
  2. **Phase 2b — `plugins/weave-numpy` (33 nodes) & `plugins/weave-polars` (3 nodes):** Port the NumPy and Polars suites natively to Rust (`weave-array` + `ndarray` + `realfft` + `statrs`, and `polars` + `calamine` + `rust_xlsxwriter` with native `$table` windowing in `weave-control`).
     - **Status: done.**
       - **The port.** All 33 NumPy nodes live in `crates/weave-numpy`, and all 3 Polars nodes in `plugins/weave-polars`. They keep V6's class names and saved state, checked against `node_state_manifest.json`. Parity tests compare them with V6 output.
       - **Linked in.** `weave-control`'s `numpy` and `polars` features add them to `host_catalog()`, and `full-catalog` names all four sets at once: `weave-host` turns it on for the `weave-control` binary, and `weave-gpui`, `weave-dev` and `weave-silk` ask for it too. `weave-view`'s `local` client links none of them, so a front end places a suite only when the host it runs in enabled it. `weave_rs` keeps only `stdlib`, because the Python session runs V6's own suites.
       - **The proof.** `weave-control/tests/v6_suites.rs` loads a session V6 saved (`tests/fixtures/v6_suites.weave`, one of every NumPy and Polars node, wired and edited, written by `make_v6_suites_session.py`). It checks:
         - there are no stand-ins, and every wire holds;
         - the edits evaluate;
         - every node's document part matches V6's;
         - save, load, save gives the same bytes.

         The `weave-gpui` shell test opens this session and `v6_library.weave` with no ghosts, and round-trips both byte-stable.
       - **Native tables.** A DataFrame is a native `Frame`, exposed through the core's `Table` hook (`Opaque::as_table`). `weave-control` windows it for `$table` / `node.table` without a polars dependency.
       - **Differs from the plan:**
         - There is no Rust `polars` crate. `calamine` reads, following fastexcel's and `read_excel`'s rules: header names, a single type per column (mixed columns become strings), dropping empty columns and rows, whole floats becoming Int64, and all-midnight datetimes becoming Date. Parity is checked against a workbook and frame that V6 polars made.
         - `rust_xlsxwriter` writes for every `writer` choice, and the status says so. V6's polars reads its files back with the same types and values.
         - `weave-numpy` sits in `crates/`, not `plugins/`.
  3. **Phase 2c — `weave:fn@1.0` WASM Function Runner (`M6` Core):** Ship `WasmFunctionNode` and `weave:fn@1.0` host support in `weave-provider` (shared with Silk's `ToolLoader`).
     - **Status: done.**
       - **The contract.** `weave-contracts/contracts/weave-fn/1.0/fn.wit` is a frozen Stable revision. World `tool-component` exports `list-functions` and `call(name, args-json) -> result<string, string>`.
         - The `fn-decl` record sits in the world, not in an interface: wasmtime's `bindgen!` rejects `fn`, a Rust keyword, as a module name.
         - The world declares no WASI imports. WASI 0.2 comes from the host's linker, as it does for `weave-node`.
       - **The host.** `weave_provider::function::FunctionComponent` (feature `wasm`) gives every call:
         - a fresh store and instance;
         - WASI with no environment variables, no network unless the `Sandbox` grants hosts, and only the directories it grants;
         - a 64 MiB memory cap and a 30 s wall-clock budget, both from `FnLimits`;
         - epoch interruption, which also honours a cancel flag.
       - **The node.** `WasmFunctionNode` (class `WASM`; inputs component, function, args; output result).
         - It loads a component through a cache keyed by path, modification time and size.
         - It lists the functions, marking side effects, and calls the chosen one (by default the first) with `args` given as a dict or as JSON text.
         - The node has an empty sandbox. Functions with side effects still run automatically, like any node.
         - `weave-control`'s default `wasm-fn` feature links it into the hosts.
       - **The proof.** `weave-provider/tests/function.rs` builds a Rust guest for `wasm32-wasip2` and checks: listing and calls, a fresh instance per call, no environment and no files, a granted directory, the memory and time caps, cancellation, and the node itself.
- **Done when:**
  - Standalone `weave-gpui.exe` (with **no Python installed and no `--legacy` flag**) opens with the full ~38-node standard library (+ 33 NumPy + 3 Polars + Veil nodes), loads existing V6 `.weave` graphs from `tests/`, evaluates them natively on `rayon`, and round-trips saved sessions cleanly.

---

### Phase 3 — Rust Silk Core, Ledgers, Sandboxed Tools & ACP (`opticsWolf/Silk`, 3–4 weeks)
- **Scope (in `opticsWolf/Silk` repository, zero `Weave` dependency):**
  1. Initialize Cargo workspace (`silk-core`, `silk-ledger`, `silk-sandbox`, `silk-tools`, `silk-acp`, `silk-cli`).
  2. Port `AgentLoop`, `GraphEngine`, `Compaction` (`I9`), `PrefixGuard` (`I11`), `RunControl`, `ToolSet`/`Role`/`Hooks`, `DecisionSeam`/`DecisionRegistry`, and `UsageLimits`.
  3. Port `silk-ledger` directly over the `macrame` Rust crate (`TaskLedger`, `HistoryLedger`, single actor per canonical DB path) + `SqliteTaskStore` + redacted `EventSink` + full-content `SessionStore` (`TranscriptLedger`).
  4. Implement `silk-sandbox` (`cap-std` + `FileGrants` + `ApprovalFloor` + `SuitePins`) and `silk-tools`: all ~45 native Rust tools (`gossamer`, `similar`, `ignore`/`grep-searcher`, `WeaveControlClient`, `weave-dev` driver) + WASI Preview 2 `ToolLoader` (`silk:tool@1.0` / `weave:fn@1.0` on `wasmtime`).
  5. Implement `silk-acp` (`silk-cli acp` over `agent-client-protocol` crate).
- **Done when:**
  - `cargo test` in `Silk` passes unit, property, concurrency (8-thread `macrame` stress test), sandbox escape (`cap-std` + WASM `ToolLoader` grant enforcement), and `silk-cli acp` replay (`session/load`) suites with zero Python.

---

### Phase 4 — Rust Silk Model Pools, `llama-server`, `silk-onnx-serve`, `okfgraph` & MCP (`opticsWolf/Silk`, 2–3 weeks)
- **Scope (in `opticsWolf/Silk`):**
  1. **`silk-models`:** Cloud SSE providers (OpenAI, Anthropic, Gemini, Ollama, Custom), binary `gguf_meta` reader, HF Hub/cache manager, `llama-server` (`b11361+`) sidecar pool (Job Objects, `D47` slot affinity, `/v1/chat/completions`, `/v1/embeddings`, `/v1/rerank`, `/tokenize`, `/v1/systemone`, Qwen3 logprob rerank fallback), `Classifier` & `Ensemble`.
  2. **`bins/silk-onnx-serve`:** Isolated Rust sidecar linking `embroider` + `bobine` directly.
  3. **`silk-okf`:** Compile-time `okfgraph` (`client` feature) model/space/pin types + shared per-DB `okf serve` daemon manager across all 3 model lanes (Unwired, Shared `silk-onnx-serve`, and GGUF `llama-server`).
  4. **`silk-mcp`:** Rust MCP client (`rmcp` over `stdio` and Streamable HTTP/SSE) with persistent sessions, secret-by-name resolution, and `ApprovalFloor`.
- **Done when:**
  - End-to-end integration tests verify GGUF chat/embed/rerank/`systemone` via `llama-server`, ONNX embed/rerank/vision + PDF conversion via `silk-onnx-serve`, concurrent `okf serve` + `okf` CLI access on one `.okfgraph/okfgraph.db` with `abs=0` space parity, and live stdio/HTTP MCP tool execution.

---

### Phase 5 — `silk-nodes`, `silk-gpui` & Tagged Integration into `Weave` (`Silk` + `Weave`, 2–3 weeks)
- **Scope:**
  1. In `Silk`: implement `silk-nodes` (53 declarative + dynamic Rust node kinds; temporary V6 porting harness through M-S9b, then v7 Silk cleanup + Silk-scoped V6 version guard) and `silk-gpui` (`DecisionInboxDock`, `GrantManagerDock`, `SilkAgentNode` inline `DecisionStrip` + `RunQueueView` + `StopEscalation`, `SilkPromptNode` queue/steer/interrupt composer), pinned to the same `gpui-kit` and `lace-gpui` tag as `Weave`. Tag **`Silk v0.2.0`**.
  2. In `Weave`: add **`crates/weave-silk`** referencing `https://github.com/opticsWolf/Silk` (`tag = "v0.2.0"`), wire `silk.*` live control methods into `weave-control`, and mount `silk-nodes` + `silk-gpui` into `weave-gpui` (`--features silk`, enabled in default desktop release builds).
  3. Perform a **live interactive window UX & visual sign-off pass** across `weave-gpui` (closing every *"Not checked by eye in a running window"* item from M2–M4: Lace docks, submenus, plot zoom/pan, large streamed tables, inline diffs, and Silk agent streaming/approvals).
- **Done when:**
  - `weave-gpui.exe` (built with `--features silk,plugins-wasm`, **zero Python on the machine**) opens existing V6 Veil, NumPy, Polars, and standard `.weave` graphs (and cleanly rejects legacy V6 Silk graphs with a Silk-scoped v7 error), builds/runs/saves/reopens native v7 Silk graphs, streams multi-agent runs live, gates tool calls through `DecisionStrip` / `DecisionInboxDock`, and authors and hot-loads a sandboxed WASM node/tool via `weave-dev`.

---

### Phase 6 — Native Graph Compiler (`M7`), Single Installer (`M8`) & Python Retirement (`M9`) (2 weeks)
- **Scope:**
  1. **Silk `v0.2.1` & git-tag cutover (Done 2026-12-05):** Landed Wave 1 (dropped `silk.knowledge_graph`'s `executable` port, borrow-safe per-window `prune_window(WindowId)` + `silk-gpui` `WeakEntity` cycle fixes proving `ExtensionHost` drops, `TranscriptLedger` on `silk.agent`/`silk.orchestrator`) and Wave 2 (6 in-process Tier-1 web tools on `gossamer-web 0.14`, R7). Tagged Python Silk `c85f21e` as **`v0.1-python-archive`**, bumped & tagged Rust Silk **`v0.2.1`** (`6f2813c`, `cargo deny check licenses bans sources` clean), fast-forwarded `opticsWolf/Silk` `main` → `dev_rustify`, and switched `crates/weave-silk/Cargo.toml` to `git = "https://github.com/opticsWolf/Silk", tag = "v0.2.1"`.
  2. **Native Graph Compiler (`M7`, detailed spec in [`docs/M7_COMPILER_PLAN.md`](M7_COMPILER_PLAN.md)):** Ship `weave-dev compile <graph.weave> --target exe|lib|node|wasm|app` in three clean milestones over the pure-Rust kernel crates with fail-fast `< 100 ms` capability checking (`WC001`–`WC006`):
     - **`M7 v1` (Pure-compute headless `exe | lib | node | wasm`):** Links only `weave-core` + used suites (`weave-stdlib`, `weave-numpy`, `weave-polars`, `veil-kernels`, static Rust plugins) with LTO + `rayon`, pruning dead display sinks, declaring WASI preopens on `wasm`, and refusing Silk / `WasmFunctionNode` / Python workers / unflagged interactive savers at compile time (`0` `silk-*`, `gpui*`, `ort`, `lbug`, or `pyo3` crates).
     - **`M7.1` (Headless Silk `--target exe --features silk`):** Links `silk-runtime` + `silk-nodes` + `tokio`, discovers external sidecars at runtime, requires an explicit `--policy <deny-all|grants-file:<path>|stdio>`, and excludes canvas-authoring/`node_dev_*` tools.
     - **`M7.2` (Standalone GPUI desktop `--target app` & `--target app --features silk`):** Renders the graph's **mirror contract** (`Bindings` / `Surfaces`, or `--auto-surface`) through `weave-view`, `weave-gpui-ext`, and `lace-gpui` with the node-canvas editor stripped out. With `--features silk`, links `silk-runtime`, `silk-nodes`, `silk-gpui`, and `weave-silk` in-process (full `AgentBodyView`, `PromptComposer`, `DecisionStrip`, `RunQueueView`, `DecisionInboxDock`, `GrantManagerDock`, `macrame` ledgers, `gossamer-web` tools, MCP client, WASM `ToolLoader`) subject to three boundaries: (a) local ML/DB sidecars (`llama-server`, `silk-onnx-serve`, `okf serve`) remain external per Standing Rule 3 (cloud-only graphs compile to a single `.exe`); (b) canvas-editing (`place_node`, `connect`) and `node_dev_*` tools are excluded; (c) compiled executables linking Weave/Silk crates inherit `AGPL-3.0-only`.
  3. **Single Installer, Sidecar Manifest & Cross-Platform CI (`M8` — Done 2026-12-07):**
     - **3-OS GitHub Actions CI matrix (Done):** `.github/workflows/rust-ci.yml` (`windows-latest`, `ubuntu-latest`, `macos-latest`) plus `compiler-gates` (`M7`, `M7.1`, `M7.2`, packaging script validation, Linux & Windows staging smoke runs) verified green across all 3 OSes (`#47766537587`, `#47783035607`).
     - **OS installers & release staging (Done):** `.github/workflows/release.yml`, `packaging/stage.{ps1,sh}`, Windows NSIS/WiX (`packaging/windows/weave.{nsi,wxs}`), Linux `.deb`/AppImage (`packaging/linux/`), and macOS `.dmg` (`packaging/macos/`) ship `weave`, `weave-dev`, and optional `silk-onnx-serve` (built from the pinned `opticsWolf/Silk` tag) with **no bundled Python runtime**.
     - **Pinned sidecar manifest (Done):** `packaging/sidecars.json` pins all 12 verified upstream release assets (`ggml-org/llama.cpp` `b11361` across `windows-x86_64` / `linux-x86_64` / `macos-aarch64` / `macos-x86_64` and `opticsWolf/OKFgraph` `v0.18.1` across `windows-x86_64` / `linux-x86_64` / `macos-aarch64`) with real SHA-256 checksums (`weave-dev sidecar verify --strict` passes with `12` pinned, `0` pending) and `weave-dev sidecar list|status|verify|install`.
     - **Silk `v0.2.2` M8 carry-overs & `v0.3.0` M-S10 (Done 2026-12-07, Silk `d98a9e8` / `bac950c`):** Per-sidecar VRAM telemetry (`pid`, `device`, `gpu_layers`, `estimated_vram_mb`, `vram_policy`, `VramSummary`) in `silk.runtime.status` + `SilkRuntime` policy/eviction hooks + **`silk.vram_manager`**; `silk-onnx-serve` + `OnnxSidecarManager` vision-partner `max_length` alignment; `silk-cli run` / `acp` wired to live `SilkRuntime` model clients (`--model` / `acp.toml`); plus all 14 **`M-S10`** node kinds (`silk.sub_agent` continuable, `silk.graph_invoke`, `silk.map`, `silk.verify_gate`, `silk.human_gate`, `silk.debate`, `silk.contract_net`, `silk.model_router`, `silk.okf_ingest`, `silk.okf_query`, `silk.okf_tools`, `silk.memory`, `silk.tool_loader`, `silk.acp_agent` — 53 Silk kinds total), MCP resources/templates/prompts in `silk-mcp`, and `AcpClient` external worker in `silk-acp`. `crates/weave-silk/Cargo.toml` pinned to `tag = "v0.3.0"`.
     - **`GenericDisplayNode` `on_stream` preview hook (Done):** implemented in `crates/weave-stdlib/src/display.rs` + `tests/display_stream.rs`.
  4. **Legacy Python / PySide6 Retirement (`M9` — Done 2026-12-07):** Cut annotated archive tag **`legacy-qt-v0.1`** (`d890914`), moved the 4 v7 Silk `.weave` fixtures and `silk-fn-guest` into `rust/`, extracted the standalone zero-dependency Qt-free **`sdk/weave-node-py/`** package (`weave-node 1.3`), dropped `apps/weave-gpui/src/legacy.rs`, `--legacy`, and `crates/weave-py` (0 `pyo3` crates in workspace), retired the legacy Qt/Python tree & `weave/plugins/silk` submodule (keeping `weave/resources/` and `weave_lint/node_state_manifest.json`), and replaced `.github/workflows/checks.yml` with standalone `weave-node-py` SDK CI.

### 7.1 Python Codebase Retirement Schedule

| Path in `Weave` / `Silk` | Status in Phases 0–4 | Final Disposition at Phase 6 Cutover |
|---|---|---|
| `weave/canvas/`, `weave/widgets/`, `weave/widgetcore/`, `weave/panel/`, `weave/group/`, `weave/themes/` | **Frozen at Phase 0** (no new features; `--legacy` reference only) | **Deleted from `main`** (preserved on a `legacy-qt-v0.1` archive tag) |
| `weave/node/` (V6 Qt classes & `spec_host.py`) | Frozen at Phase 0 | **Deleted from `main`** (port cast rules already live in `weave-core`) |
| `apps/weave-gpui/src/legacy.rs` & `--legacy` CLI/guard hints | Transitional Qt launch flag through Phase 5 | **Deleted in M9** (drop `--legacy` path completely; update `weave-silk/src/kinds.rs` so no error points to a removed flag) |
| `crates/weave-py` (`weave_rs` PyO3 bridge) | Maintained only for existing Python parity tests during Phases 1–2 | **Deleted from `Cargo.toml`** once `weave-qt` retires |
| `weave/library/`, `weave/plugins/numpy/`, `weave/plugins/polars/` | Superseded in Phase 2 by `weave-stdlib`, `weave-numpy`, `weave-polars` | **Deleted from core repo** |
| `weave/plugins/silk` (Python submodule) | Superseded in Phases 3–5 by tagged Rust `opticsWolf/Silk` Cargo dependency (`v0.2.1`, AGPL-3.0-only) | **Submodule removed in M9** after copying the 4 v7 Silk test fixtures & `fn-guest` out of the submodule (Python Silk `c85f21e` already tagged `v0.1-python-archive`; `opticsWolf/Silk` `main` fast-forwarded to `dev_rustify` @ `v0.2.1`) |
| `weave/sdk/worker.py` + minimal Qt-free `NodeDef` / `@node` (~600 LOC) | Upgraded to `weave-node 1.3` in Phase 1 | **Extracted as standalone lightweight `weave-node-py` package** for optional third-party Python worker plugins |

---

## 8. Standing Engineering Rules

1. **Zero Python & Zero Qt in Core Weave and Silk:** Neither `weave-gpui`, `weave-control`, `weave-dev`, nor any `silk-*` crate links `pyo3`, `libpython`, or Qt.
2. **Unidirectional Repo Boundary (`Weave -> Silk`):** `Silk` never depends on `Weave` crates; `Silk` and `Weave` lock to identical `gpui-kit` and `lace-gpui` tags (verified by `cargo xtask pins --weave`; use a gitignored local `.cargo/config.toml` `[patch]` override during day-to-day multi-repo UI iteration).
3. **Heavy ML C++ Runtimes Stay in Isolated Native Sidecars:** `onnxruntime` runs inside `silk-onnx-serve` or `okf serve`, and `ggml`/`llama.cpp` runs inside `llama-server` (`b11361+`) — never inside `weave-gpui.exe`. LadybugDB files (`.okfgraph/okfgraph.db`) are owned by one shared `okf serve` daemon per DB path.
4. **Capability Sandbox by Default:** Built-in tools enforce `FileGrants` (`cap-std`) + `ApprovalFloor`; dynamic tools and unreviewed agent-written nodes/functions execute as WASI Preview 2 WASM components (`wasmtime`) pinned by SHA-256 (`SuitePins`) until explicitly promoted after human review. `WasmFunctionNode` currently runs with an empty `Sandbox::default()` (zero dirs/network/env) — **invariant:** never wire filesystem or network grants into `WasmFunctionNode` without adding an explicit user consent / pin gate so opening an untrusted `.weave` file cannot silently run side-effecting WASM.
5. **One Contract & Control Seam:** Every provider (`compiled-in`, `library`, `wasm`, `process`) speaks `weave-declaration-1` + `weave-node 1.3`, and every front end, CLI, and agent drives graphs exclusively through `weave-control`.

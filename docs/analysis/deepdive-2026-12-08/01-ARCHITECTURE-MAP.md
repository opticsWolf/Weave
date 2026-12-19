# 01: Architecture map

These references point at Weave `main`@`7fb4a28` and Silk `v0.3.0`@`bac950c`. Line counts include tests unless marked otherwise.

## 1. Weave: workspace layout

There is one Cargo workspace at the repo root. `default-members` leaves out `apps/weave-gpui` and `crates/weave-silk`, so a headless host can build without GUI libraries or Silk.

| Unit | LOC | Kind | Responsibility |
|---|---:|---|---|
| `crates/weave-core` | 14,145 | lib | Graph model and evaluation:<br>- `Engine` (nodes, wires, dirty propagation, lazy pull, three-step evaluation)<br>- `Document` (ops, persistence, groups)<br>- `History` (undo/redo)<br>- `Fence` (cancellation)<br>- `Declaration` and `Catalog`<br>- built-in math/core kernels<br>- `weave-run` binary |
| `crates/weave-control` | 8,042 | lib + bin | The single control seam:<br>- JSON-RPC 2.0 plus an MCP adapter<br>- `Control::dispatch`<br>- the `Session` trait and `NativeSession`<br>- `Flight` (stepping and live-effect drain)<br>- `$table` windowing<br>- TCP/stdio server<br>- `fs.*`<br>- namespace registry<br>- catalog composition root (stdlib, numpy and polars features) |
| `crates/weave-view` | 11,897 | lib | Toolkit-free view model:<br>- canvas, geometry, form model, groups, minimap, panels, permissions, search<br>- the "subway" wire router (`subway.rs`, 2,188 lines)<br>- control client |
| `apps/weave-gpui` | 17,876 | bin | GPUI desktop app: `WeaveWindow` (`lib.rs` 5,831 lines), menu, dock, theme, map, file and group dialogs |
| `crates/weave-gpui-ext` | 1,067 | lib | M3b extension registry: custom control/body/dock traits and fallback shells |
| `crates/weave-provider` | 10,479 | lib + bins | Out-of-tree node providers: `wasm` (wasmtime 49), `library` (C ABI cdylib), `process` (worker), `PluginKernel`, `conform`, `prove`, `function` (`weave:fn@1.0`) |
| `crates/weave-plugin` | 3,314 | lib | `weave-plugin.toml` manifests, grants, plugin discovery |
| `crates/weave-contracts` | 1,688 | lib | Frozen WIT and JSON contracts (`weave-node` 1.0–1.3, `weave-fn` 1.0, `weave-declaration-1`) and revision hashes |
| `crates/weave-stdlib` | 4,358 | lib | 39 native V6-compatible library nodes |
| `crates/weave-numpy` | 7,078 | lib | 33 NumPy-suite nodes on `weave-array` / `ndarray` |
| `plugins/weave-polars` | 1,418 | lib | 3 Polars-suite nodes (`calamine` and `rust_xlsxwriter`; no `polars` crate) |
| `crates/weave-array` | 1,419 | lib | Shared n-d array value type |
| `crates/weave-lint` | 1,198 | lib | Declaration and kernel lints (WL codes) |
| `crates/weave-lint-rust` | 600 | lib | Source lints for Rust node crates |
| `crates/weave-dev` | 14,201 | bin + lib | Developer CLI: `scaffold`, `build`, `check`, `conform`, `prove`, `bench`, `compile` (M7 graph compiler), `serve`, `sidecar` |
| `crates/weave-silk` | 7,175 | lib | Weave↔Silk adapter: kinds, live effects, runtime holder, `silk.*` control namespace, GPUI glue, compiled-graph support |
| `sdk/rust/weave-node` + `weave-node-macros` | 4,182 + 1,408 | lib + proc-macro | Rust guest SDK and `#[derive(Node)]` |
| `sdk/python` (`weave-node-py`) | 4,601 | Python | Standalone Python worker SDK (`weave-node` 1.3) |
| `sdk/ts`, `sdk/c` | 859, 496 | TS, C | Guest SDKs |
| `plugins/veil-kernels`, `plugins/demo-kernels` | 635, 433 | lib | Veil suite; demo and conformance kernels |

### 1.1 Internal dependency graph (normal dependencies only)

```mermaid
graph TD
  gpui[apps/weave-gpui] --> view[weave-view]
  gpui --> control[weave-control]
  gpui --> core[weave-core]
  gpui --> ext[weave-gpui-ext]
  gpui -. feature silk .-> wsilk[weave-silk]
  ext --> view
  view --> control
  control --> core
  control --> contracts[weave-contracts]
  control -. stdlib .-> stdlib[weave-stdlib]
  control -. numpy .-> numpy[weave-numpy]
  control -. polars .-> polars[weave-polars]
  control -. plugins/wasm-fn .-> provider[weave-provider]
  control -. plugins .-> plugin[weave-plugin]
  provider --> core
  provider --> node[sdk weave-node]
  provider --> plugin
  provider --> lint[weave-lint]
  provider --> array[weave-array]
  node --> macros[weave-node-macros]
  node --> array
  plugin --> core
  plugin --> lint
  stdlib --> core
  numpy --> stdlib
  numpy --> array
  polars --> stdlib
  core --> array
  lint --> core
  dev[weave-dev] --> control
  dev --> provider
  dev --> lint
  dev --> lintrs[weave-lint-rust]
  dev --> veil[veil-kernels]
  wsilk --> control
  wsilk --> view
  wsilk --> ext
  wsilk --> silk[(Silk crates @ v0.3.0)]
```

**Layering observations** (detailed in [03](03-WEAVE-FINDINGS.md)):

- **`weave-control` is both the RPC seam and the catalog composition root.**
  - Its default features link stdlib, numpy, polars and wasm-fn.
  - So every consumer of the RPC types (for example `weave-view`'s client, or `weave-gpui-ext` in dev) compiles the whole node library unless it opts out.
- **`weave-provider`, a host-side crate, depends on `weave-node`, the guest SDK, as a normal dependency.**
  - The host and guest share types through the SDK crate rather than through `weave-contracts`.
  - A change to the guest SDK therefore recompiles and can break the host.
- **`weave-view` depends on `weave-control`.** The "toolkit-free view model" is not free of the RPC layer. Its `Form` code re-implements `is_extension_control_kind` instead of importing it (see [05 §1](05-CROSS-CUTTING.md)).
- **`weave-gpui-ext` is in `default-members` and depends on `gpui-kit`.** This partly contradicts the comment that the default set is headless. Whether `gpui-kit` without a window needs X11/Wayland dev libraries on a bare Linux runner was **not verified**. CI installs them anyway.

## 2. Weave: runtime flows

### 2.1 Request path (GUI or agent → graph)

```mermaid
sequenceDiagram
  participant UI as WeaveWindow (GPUI)
  participant V as weave-view (Canvas/Form/Client)
  participant C as Control::dispatch
  participant S as Session (NativeSession)
  participant D as Document
  participant E as Engine
  UI->>V: user edit (drag, value, menu)
  V->>C: JSON-RPC request (in-process or TCP/stdio)
  C->>C: specs() lookup, draft / namespace checks
  C->>S: typed Session method (graph.apply, node.set, ...)
  S->>D: Document op (records History)
  D->>E: structural / param change → dirty propagation
  C-->>V: result + change notifications
  V-->>UI: re-render
```

- Every front end (GPUI, `weave-dev serve`, MCP, the TCP server, Silk's `WeaveControlClient`) goes through `Control::dispatch`. This meets Standing Rule 5.
- Namespaced methods (`silk.*`) are routed to handlers registered with `Session::register_namespace`.

### 2.2 Evaluation path

1. **`Engine::prepare`** runs on the UI/control thread. It walks the dirty set in topological order, collects inputs by lazy pull, and builds `Job`s.
2. **`Job::run`** runs on a `rayon` worker. The kernel computes against a `Context`. Displays, progress and streams go through `LiveEffect` messages on a `std::sync::mpsc` channel.
3. **`Flight::step`** drains live effects on every tick, so progress and streams update while the kernel is still computing. This is the plan's Phase 1 gate. Silk's stream events are also coalesced to at most 30 Hz per node (`COALESCE_WINDOW` 33 ms, `weave-silk/src/live.rs:18-53`).
4. **`Engine::finish`** applies the outputs, clears dirty flags and fires `on_finished` and pulses.
5. **Detached runs** (§17.3, M-S9b) let a Silk agent keep running across graph edits. They are owned by `weave-control` and drained the same way.

### 2.3 Providers

```mermaid
graph LR
  Cat[Catalog::Entry<br/>NodeSpec + Declaration] --> K{Kernel}
  K --> N[compiled-in Rust kernels]
  K --> PK[PluginKernel]
  PK --> W[wasm: wasmtime component<br/>weave:node@1.3]
  PK --> L[library: cdylib C ABI]
  PK --> P[process: worker over pipes<br/>weave-node-py / any language]
  FN[WasmFunctionNode] --> FC[function::FunctionComponent<br/>weave:fn@1.0, empty Sandbox]
```

All three `PluginKernel` backends now carry:
- named displays;
- progress, stream and pulse (`kernel.rs:126-150`);
- `hooks()` (`kernel.rs:509`).

This closes Blocker 1.

### 2.4 Graph compiler (M7, `weave-dev compile`)

The `.weave` document goes through four stages:
1. `compile/classify.rs` (1,728 lines) decides which nodes are compilable, constant or live.
2. `compile/ir.rs` builds the IR.
3. `compile/codegen.rs` (2,552 lines) emits a Rust crate.
4. `compile/build.rs` runs cargo, producing a native binary or library.

M7.1 and M7.2 added compiled Silk graphs, through `weave-silk/src/compiled.rs`.

## 3. Silk: workspace layout

| Crate | LOC | Responsibility |
|---|---:|---|
| `silk-wire` | 1,091 | Serialisable descriptors (ids, messages, ports, stream events, tool descriptors) and the contract tests against Weave's WIT |
| `silk-core` | 6,981 | `AgentLoop`, compaction (I9), `PrefixGuard` (I11), `RunControl`, hooks, roles and toolsets, decisions, limits, reflection, validation |
| `silk-ledger` | 4,095 | `macrame`-backed `TaskLedger`, `HistoryLedger`, `TranscriptLedger`, cost, events, spill, `LedgerRegistry` |
| `silk-sandbox` | 3,877 | `FileGrants`, the grant store, handle verification, locks, `SuitePins`, process scrubbing and process trees, reach |
| `silk-tools` | 9,112 | About 84 native tools (files, search, web via gossamer, plan, graph authoring, node dev, Weave control client), wasm `ToolLoader` |
| `silk-models` | 15,460 | Cloud providers (OpenAI-compatible, Anthropic, Gemini, Ollama), `gguf` meta reader, HF cache, `LlamaPoolManager` (`llama_pool.rs` 2,770 lines), classifier chain, ensemble, pricing, job objects |
| `silk-okf` | 5,450 | `okf serve` daemon manager (per DB, leases, idle exit), lanes A/B/C, discovery |
| `silk-mcp` | 7,809 | `rmcp` client (stdio, Streamable HTTP), supervisor, aggregator, resources, prompts, reach |
| `silk-runtime` | 8,078 | `SilkRuntime` (tokio runtime plus actors), `OnnxSidecarManager` (`onnx.rs` 2,495 lines), runs, decisions, VRAM, status |
| `silk-acp` | 2,078 | ACP server (`silk-cli acp`) and the `AcpClient` external worker |
| `silk-nodes` | 34,636 | 53 node kinds (`kinds/` has 61 files), `SilkKernel`, contracts, declarations |
| `silk-gpui` | 7,374 | Decision strip and inbox, grant manager, run queue, prompt composer, stop escalation, controls |
| `bins/silk-cli` | 2,189 | `run`, `acp`, scripts, live mode |
| `bins/silk-onnx-serve` | 6,219 | ONNX sidecar (embroider and bobine): embed, rerank, vision, systemone, convert |
| `xtask` | 803 | `pins` (Weave↔Silk pin parity), release helpers |

### 3.1 Silk dependency graph

```mermaid
graph TD
  wire[silk-wire]
  core[silk-core] --> wire
  sandbox[silk-sandbox] --> core
  ledger[silk-ledger]
  tools[silk-tools] --> core
  tools --> ledger
  tools --> sandbox
  models[silk-models] --> core
  models --> wire
  mcp[silk-mcp] --> core
  mcp --> sandbox
  mcp --> wire
  okf[silk-okf] --> okfgraph[(okfgraph 0.18.1 client)]
  runtime[silk-runtime] --> core & ledger & mcp & models & okf & sandbox & tools & wire
  acp[silk-acp] --> core & ledger & runtime & sandbox & wire
  nodes[silk-nodes] --> acp & core & ledger & mcp & models & okf & runtime & sandbox & wire
  gpui[silk-gpui] --> wire
  cli[silk-cli] --> acp & core & mcp & models & runtime & sandbox & wire
  onnx[silk-onnx-serve]
```

- The layering is clean and acyclic, with no Weave crates (Standing Rule 2 holds).
- `silk-gpui` depends only on `silk-wire`. It defines its own `SilkUiBackend` trait (`silk-gpui/src/backend.rs:804`, with a `FakeBackend` for tests at `:1060`). Weave implements it as `HostSilkBackend` (`weave-silk/src/gpui.rs:306`). This is a clean dependency inversion.
- **One placement smell:** the ONNX sidecar manager lives in `silk-runtime/src/onnx.rs`, while the llama sidecar manager lives in `silk-models/src/llama_pool.rs`. The two sidecar managers sit in different crates (see [04 §6](04-SILK-FINDINGS.md#6-silk-runtime)).

### 3.2 Silk runtime and sidecar topology

```mermaid
graph LR
  subgraph weave-gpui.exe
    WS[weave-silk] --> RT[SilkRuntime<br/>tokio multi-thread]
    RT --> AL[AgentLoop actors]
    RT --> LP[LlamaPoolManager actor]
    RT --> OM[OnnxSidecarManager]
    RT --> OD[OkfDaemonManager]
    RT --> MS[MCP supervisor]
    RT --> LG[LedgerRegistry<br/>1 actor per DB]
  end
  LP -->|HTTP, Job Object / pgid| LS[llama-server b11361]
  OM -->|HTTP| OX[silk-onnx-serve<br/>onnxruntime]
  OD -->|HTTP + bearer token, leases| OK[okf serve<br/>outlives Silk, idle-exit]
  MS -->|stdio / HTTP| MCP[MCP servers]
  AL -->|wasmtime| WT[weave:fn tools]
```

Heavy C++ runtimes stay out of process: onnxruntime in `silk-onnx-serve` and `okf serve`, ggml in `llama-server`. This meets Standing Rule 3.

## 4. The Weave↔Silk seam (`crates/weave-silk`)

| Module | Lines | Role |
|---|---:|---|
| `lib.rs` | 104 | Crate doc and registration entry point. Its doc says 38 kinds; there are now 53. |
| `kinds.rs` | 698 | Registers Silk kinds into Weave's `Catalog`; holds the Silk-scoped V6 guard (`reject_class`) |
| `runtime.rs` | 315 | Owns the process-wide `SilkRuntime` |
| `live.rs` | 524 | Bridges Silk stream events to Weave `LiveEffect`s (unbounded mpsc at `:471`) |
| `control.rs` | 804 | The `silk.*` JSON-RPC namespace (runs, decisions, grants, status) |
| `gpui.rs` | 1,399 | `SilkUiBackend` implementation and extension registration into `weave-gpui-ext` |
| `compiled.rs` | 981 | Support for compiled Silk graphs (M7.1/M7.2) |
| tests | about 2,350 | |

The plan budgeted about 300 lines for this crate. At 4,825 lines of source it is a real subsystem. Even so, its responsibilities are well split, and it is the only place in Weave that names Silk types.

## 5. Remaining Python surfaces

| Location | Status |
|---|---|
| Weave `sdk/python` (`weave-node-py`) | Intended: optional third-party Python worker SDK (M9) |
| Weave `runtime/python` lookup (`weave-provider/src/process.rs:82`, `bundled_python`) | Supported code path, although the installer ships "no bundled Python runtime" |
| Weave `weave/resources/`, `weave_lint/node_state_manifest.json` | Kept on purpose (M9) |
| Silk `functions/`, `nodes/`, `widgets/`, `tests/`, `__init__.py` (about 88k lines) | **Not retired.** Still on `dev_rustify` and in tag `v0.3.0` (see [04 §1](04-SILK-FINDINGS.md#1-the-python-tree-is-still-shipped)) |

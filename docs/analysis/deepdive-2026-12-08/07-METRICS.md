# 07: Metrics

**Snapshots:**
- Weave `main`@`7fb4a28`
- Silk `v0.3.0`@`bac950c`

**Tool:** CodeRadar 0.13 (`get-smells` at normal strictness, `find-clones`, `dead-code`).

**Index size:**
- Weave: 242 modules, 5,535 functions.
- Silk: 549 modules, 10,796 functions.

The full raw output is in [`raw/weave-coderadar-summary.txt`](raw/weave-coderadar-summary.txt) and [`raw/silk-coderadar-summary.txt`](raw/silk-coderadar-summary.txt).

> **About "test LOC".** It counts only files under `tests/` directories. Inline `#[cfg(test)]` modules are counted as source, so Rust source LOC is overstated. For example, `silk-models/src/llama_pool.rs` ends in a large test module. (`apps/weave-gpui/src/lib.rs` does not: its `#[cfg(test)]` block is only 19 lines, so 5,811 of its 5,831 lines are production code; see [09 §A1](09-IMPROVEMENT-PLAN-AMENDMENTS.md#a1-corrections-to-1-verification-audit).)

## 1. Lines of code

### Weave

| Unit | Files | LOC | Test files | Test LOC |
|---|---:|---:|---:|---:|
| apps/weave-gpui | 24 | 17,876 | 6 | 5,151 |
| crates/weave-dev | 19 | 14,201 | 5 | 4,394 |
| crates/weave-core | 21 | 14,145 | 3 | 2,414 |
| crates/weave-view | 17 | 11,897 | 1 | 1,617 |
| crates/weave-provider | 32 | 10,479 | 16 | 3,013 |
| crates/weave-control | 17 | 8,042 | 6 | 3,017 |
| crates/weave-silk | 14 | 7,175 | 7 | 2,350 |
| crates/weave-numpy | 13 | 7,078 | 1 | 307 |
| sdk/python | 13 | 4,601 | 1 | 534 |
| crates/weave-stdlib | 16 | 4,358 | 5 | 874 |
| sdk/rust/weave-node | 11 | 4,182 | 1 | 603 |
| crates/weave-plugin | 6 | 3,314 | 1 | 407 |
| crates/weave-contracts | 18 | 1,688 | 2 | 352 |
| crates/weave-array | 4 | 1,419 | 0 | 0 |
| plugins/weave-polars | 6 | 1,418 | 2 | 317 |
| sdk/rust/weave-node-macros | 1 | 1,408 | 0 | 0 |
| crates/weave-lint | 3 | 1,198 | 1 | 64 |
| crates/weave-gpui-ext | 6 | 1,067 | 1 | 336 |
| sdk/ts | 2 | 859 | 0 | 0 |
| plugins/veil-kernels | 3 | 635 | 1 | 127 |
| crates/weave-lint-rust | 3 | 600 | 1 | 35 |
| sdk/c | 2 | 496 | 0 | 0 |
| plugins/demo-kernels | 3 | 433 | 0 | 0 |

**Largest Weave files:**

| File | LOC |
|---|---:|
| `apps/weave-gpui/src/lib.rs` | 5,831 |
| `apps/weave-gpui/tests/shell.rs` | 3,280 |
| `crates/weave-core/src/engine.rs` | 3,016 |
| `crates/weave-dev/src/compile/codegen.rs` | 2,552 |
| `crates/weave-control/src/lib.rs` | 2,361 |
| `crates/weave-view/src/subway.rs` | 2,188 |
| `crates/weave-view/src/canvas.rs` | 1,852 |
| `crates/weave-dev/src/compile/classify.rs` | 1,728 |
| `apps/weave-gpui/src/menu.rs` | 1,438 |
| `crates/weave-core/src/document.rs` | 1,428 |

### Silk

| Unit | Files | LOC | Test files | Test LOC |
|---|---:|---:|---:|---:|
| `functions/` (Python, legacy) | 118 | 43,429 | 0 | 0 |
| crates/silk-nodes | 77 | 34,636 | 9 | 4,290 |
| `tests/` (Python, legacy) | 95 | 25,433 | 95 | 25,433 |
| `nodes/` (Python, legacy) | 38 | 16,079 | 0 | 0 |
| crates/silk-models | 27 | 15,460 | 6 | 2,184 |
| crates/silk-tools | 21 | 9,112 | 8 | 1,819 |
| crates/silk-runtime | 14 | 8,078 | 5 | 1,799 |
| crates/silk-mcp | 22 | 7,809 | 8 | 2,174 |
| crates/silk-gpui | 24 | 7,374 | 3 | 1,185 |
| crates/silk-core | 25 | 6,981 | 5 | 1,697 |
| bins/silk-onnx-serve | 10 | 6,219 | 3 | 900 |
| crates/silk-okf | 14 | 5,450 | 2 | 397 |
| crates/silk-ledger | 15 | 4,095 | 5 | 973 |
| crates/silk-sandbox | 13 | 3,877 | 3 | 1,113 |
| `widgets/` (Python, legacy) | 15 | 3,670 | 0 | 0 |
| bins/silk-cli | 5 | 2,189 | 2 | 733 |
| crates/silk-acp | 4 | 2,078 | 1 | 378 |
| crates/silk-wire | 10 | 1,091 | 2 | 252 |
| xtask | 1 | 803 | 0 | 0 |

**Totals:**
- Rust: about 115k lines.
- Legacy Python: about 88.6k lines, or 43% of the repository's source lines.

**Largest Silk files:**

| File | LOC |
|---|---:|
| `crates/silk-models/src/llama_pool.rs` | 2,770 |
| `crates/silk-runtime/src/onnx.rs` | 2,495 |
| `crates/silk-nodes/src/kinds/agent.rs` | 2,066 |
| `bins/silk-onnx-serve/src/routes.rs` | 1,998 |

## 2. Tests

| | Rust `#[test]` | Python |
|---|---:|---:|
| Weave | 751 | 20 |
| Silk | 1,539 | 1,388 (legacy tree) |

## 3. Smells (non-test code)

| Rule | Weave | Silk (incl. Python) |
|---|---:|---:|
| long-method | 322 | 357 |
| high-cyclomatic-complexity | 266 | 208 |
| deep-nesting | 223 | 196 |
| long-parameter-list | 164 | 235 |
| excessive-returns | 44 | 88 |
| brain-method | 24 | 22 |
| data-class | 18 | 99 |
| too-many-fields | 0 | 51 |
| god-class | 3 | 11 |
| dead-code (unreliable for Rust, see [05 §7](05-CROSS-CUTTING.md#7-tooling-notes-coderadar)) | 1,009 | 1,002 |

### God and brain-method classes (Rust only)

| Class | Repo | WMC | Max cyclomatic | Kind |
|---|---|---:|---:|---|
| `WeaveWindow` (`apps/weave-gpui/src/lib.rs`) | Weave | 634 | 62 | brain |
| `Engine` (`weave-core/src/engine.rs`) | Weave | 453 | 27 | god + brain |
| `Control` (`weave-control/src/lib.rs`) | Weave | 219 | 166 | brain |
| `OnnxSidecarManager` (`silk-runtime/src/onnx.rs`) | Silk | 148 | 23 | god + brain |
| `AgentKernel` (`silk-nodes/src/kinds/agent.rs`) | Silk | 132 | 18 | brain |
| `Document` (`weave-core/src/document.rs`) | Weave | 104 | 32 | god + brain |
| `WasmBackend` (`weave-provider/src/wasm.rs`) | Weave | 103 | 16 | brain |
| `ProcessBackend` (`weave-provider/src/process.rs`) | Weave | 98 | 17 | brain |
| `AgentLoop` (`silk-core/src/agent_loop.rs`) | Silk | 97 | 55 | god + brain |
| `Nd` (`weave-numpy/src/nd.rs`) | Weave | 86 | 15 | brain |
| `SilkRuntime` (`silk-runtime/src/runtime.rs`) | Silk | 84 | 15 | brain |
| `Host` (`weave-plugin/src/lib.rs`) | Weave | 79 | 21 | brain |
| `GraphModel` (`weave-view/src/graph.rs`) | Weave | 64 | 42 | brain |
| `OkfDaemonManager` (`silk-okf/src/daemon.rs`) | Silk | 61 | 17 | god + brain |

### Top functions by complexity (Rust)

| Function | Repo | LOC | Cyclomatic | Other |
|---|---|---:|---:|---|
| `Control::dispatch` (`weave-control/src/lib.rs:1204`) | W | 954 | 166 | 29 returns, nesting 7 |
| `expand` (`weave-node-macros/src/lib.rs`) | W | 630 | 122 | nesting 15, 10 returns |
| `manifest.rs::parse` (`weave-plugin`) | W | 285 | 65 | |
| `parse_field_attr` (`weave-node-macros`) | W | 212 | 62 | |
| `WeaveWindow::surface` | W | 436 | 62 | nesting 7 |
| `AgentLoop::rounds` (`silk-core/src/agent_loop.rs:573`) | S | 371 | 55 | 18 returns, nesting 6 |
| `conform_backend` (`weave-provider/src/conform.rs`) | W | 173 | 52 | nesting 8 |
| `WeaveWindow::menu_run` (`menu.rs`) | W | 189 | 51 | 16 returns |
| `CanvasView::pointer_up` (`weave-view/src/canvas.rs`) | W | 168 | 45 | |
| `llama_pool::actor_with` (`silk-models/src/llama_pool.rs:1176`) | S | 333 | 44 | |
| `ufunc::int_loop` (`weave-numpy`) | W | 109 | 43 | |
| `GraphModel::stale` (`weave-view/src/graph.rs`) | W | 147 | 42 | nesting 8 |
| `WeaveWindow::nodes` | W | 376 | 41 | |
| `hook_monitor::format_event` (`silk-nodes`) | S | 117 | 38 | |
| `subway::assign_lanes` (`weave-view`) | W | 239 | 38 | |
| `form::field` (`weave-view`) | W | 142 | 38 | |
| `process::serve` (`weave-node` SDK) | W | 148 | 37 | |
| `WeaveWindow::item_view_for` | W | 227 | 36 | |
| `supervisor::handle` (`silk-mcp`) | S | 156 | 35 | |
| `contract::violations` (`silk-nodes`) | S | 107 | 34 | |
| `classify::analyze` (`weave-dev`) | W | 211 | 34 | |
| `Document::apply` (`weave-core`) | W | 195 | 32 | |

**Long parameter lists (Rust):**

| Function | Repo | Parameters |
|---|---|---:|
| `subway::astar` | W | 13 |
| `WeaveWindow::header_row` | W | 10 |
| `silk-nodes role::descriptor` | S | 10 |
| `FieldCtx::new` (`weave-gpui-ext`) | W | 9 |
| `weave-node library::{compute_13, on_action}` | W | 9 |
| `silk-tools files::list_directory::walk` | S | 8 |
| `silk-nodes toolbox::descriptor` | S | 8 |

### Files with the most smells (excluding dead code)

| Weave | n | Silk (Rust) | n |
|---|---:|---|---:|
| `apps/weave-gpui/src/lib.rs` | 93 | `silk-tools/src/files.rs` | 27 |
| `weave-core/src/engine.rs` | 39 | `silk-models/src/providers.rs` | 25 |
| `weave-numpy/src/ufunc.rs` | 36 | `silk-models/src/llama_pool.rs` | 20 |
| `weave-view/src/subway.rs` | 32 | `silk-tools/src/web.rs` | 16 |
| `weave-dev/src/compile/classify.rs` | 24 | `silk-runtime/src/onnx.rs` | 15 |
| `weave-numpy/src/math.rs` | 22 | `silk-ledger/src/task.rs` | 12 |
| `weave-provider/src/kernel.rs` | 22 | `silk-tools/src/node_dev.rs` | 10 |
| `weave-node-macros/src/lib.rs` | 21 | `silk-nodes/src/kinds/agent.rs` | 10 |

In Silk's overall ranking, 23 of the top 30 files are legacy Python.

## 4. Clones

| | Groups | Notes |
|---|---:|---|
| Weave | 59 | About 15 are in tests (`compile_m7*` helpers). The cross-boundary groups are listed in [05 §1](05-CROSS-CUTTING.md#1-duplication-across-crate-and-repo-boundaries). |
| Silk | 96 | About 40 are inside the legacy Python tree. The Rust groups are concentrated in `silk-nodes` loaders and descriptor nodes, `silk-gpui` controls, `silk-mcp` list methods, `silk-onnx-serve` routes, and the providers' `stream`. |

## 5. Dependency structure (internal crates, normal dependencies)

**Weave fan-in** (number of internal crates depending on each):

| Crate | Fan-in | Note |
|---|---:|---|
| `weave-core` | 10 | |
| `weave-array` | 5 | |
| `weave-stdlib` | 4 | |
| `weave-contracts` | 4 | |
| `weave-view` | 3 | |
| `weave-plugin` | 3 | |
| `weave-lint` | 3 | |
| `weave-control` | 3 | |
| `weave-provider` | 2 | |
| `weave-node` | 2 | Including the host `weave-provider` |
| `weave-numpy`, `weave-polars`, `weave-gpui-ext` | 2 each | |

**Silk fan-in:**

| Crate | Fan-in |
|---|---:|
| `silk-wire` | 8 |
| `silk-core` | 8 |
| `silk-sandbox` | 6 |
| `silk-ledger` | 4 |
| `silk-runtime` | 3 |
| `silk-models` | 3 |
| `silk-mcp` | 3 |
| `silk-acp` | 2 |
| `silk-okf` | 2 |
| `silk-tools` | 1 |

Neither graph has cycles. Silk has zero edges to Weave.

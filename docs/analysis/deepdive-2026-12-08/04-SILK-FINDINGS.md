# 04: Silk findings (per crate)

References point at Silk `dev_rustify`@`bac950c` (tag `v0.3.0`). Severity: **H** high, **M** medium, **L** low.

**Overall verdict.** The Rust Silk workspace is well structured:
- The dependency graph is acyclic and layered (wire → core → services → runtime → nodes), with no Weave dependency.
- Workspace pins are central.
- CI runs workspace `fmt`, `clippy`, tests and `cargo-deny`.

The problems are mostly a few oversized functions and managers, clone families in `silk-nodes` and `silk-gpui`, and the leftover Python package.

---

## 1. The Python tree is still shipped (M/H)

| Path | LOC | What it is |
|---|---:|---|
| `functions/` | 43,429 | The Python Silk runtime (agent loop, tools, ledgers, MCP, models…) |
| `nodes/` | 16,079 | Qt/V6 node classes |
| `widgets/` | 3,670 | PySide6 widgets |
| `tests/` | 25,433 | Python test suite (1,388 tests) |
| `__init__.py`, `pyproject.toml` | — | `pyproject.toml` still declares PySide6 and describes Silk as a Weave **submodule** |
| `weave-plugin.toml` | — | Python plugin manifest on contract **1.1** |
| `.github/workflows/checks.yml` | — | Installs PySide6 and runs ruff and pytest on the Python tree |
| `README.md` | — | Describes the Python submodule workflow |

**Why it matters:**
- Python Silk is archived at `v0.1-python-archive` (`c85f21e`), and Weave removed the submodule in M9. Yet the Rust release tags (`v0.2.x`, `v0.3.0`) still contain about 88k lines of dead Python.
- That is more than the whole Rust workspace's non-test code.
- CodeRadar's top smell files and most god classes are these Python files (`SilkAgentNode`, `ToolBox`, `SqliteTaskStore`, Python `AgentLoop`, `MCPToolset`, `GraphEngine`). They drown out the Rust signal in any tooling.
- A second CI workflow keeps the dead tree green, spending CI minutes and inviting edits.
- `docs/` is almost entirely Python-era. Counts of references to Python files vs. Rust files:

  | File | Python refs | Rust refs |
  |---|---:|---:|
  | `OPEN_TOPICS.md` | 88 | 0 |
  | `NODES.md` | 42 | 0 |
  | `TOOLS.md` | 16 | 0 |
  | `architecture/01-layers.md` | 9 | 0 |

**One live dependency:** `crates/silk-core/tests/parity/record.py` re-records `scenarios.json` from the Python implementation. Once Python is removed, the 40 parity scenarios become frozen golden files. That is fine, but it should be stated.

**Fix:** delete `functions/`, `nodes/`, `widgets/`, `tests/`, `__init__.py`, `pyproject.toml`, `weave-plugin.toml` and `checks.yml` from `dev_rustify`. Then rewrite the README and move the Python-era docs under `docs/archive/`. The archive tag preserves everything.

---

## 2. `silk-core`

**Purpose.** The agent loop and its policies: compaction, prefix guard, run control, hooks, roles, decisions, limits, reflection, validation. The module split mirrors the plan's §6.

| Sev | Finding | Where |
|---|---|---|
| M | **`AgentLoop::rounds`**: 371 lines, cyclomatic complexity 55, 18 returns, nesting 6. It holds the whole round state machine: model call, streaming, tool batch, approvals, compaction, limits, reflection, output validation and cancellation. `AgentLoop` is a god class (WMC 97). **Fix:** turn each round into explicit phases (`fn call_model`, `fn run_tools`, `fn settle`) returning `enum Next { Continue, Stop(Outcome), Retry }`. The Python original (`_run_rounds`, 390 lines) had the same shape; the port kept it. | `agent_loop.rs:573` |
| L | `validate.rs::walk` has cyclomatic 31; `PrefixGuard::observe` has nesting 6. Acceptable. | |
| info | `fake.rs` (test fakes) is an ungated `pub mod fake` (`lib.rs:34`), so it is compiled into release builds. Other crates use it for tests. `silk-models` does the same with an ungated `pub mod testing` (`lib.rs:56`). Gate both behind a `testing` feature. | `silk-core/src/fake.rs` |

---

## 3. `silk-wire`

- **Purpose:** clean. Serialisable descriptors only.
- `EventType::as_str` and `StreamEvent::event_type` (cyclomatic 25 each) are hand-written string tables kept in step manually. `#[derive(strum::IntoStaticStr)]` or `serde(rename_all)` with a single source would prevent drift.
- The contract tests (`tests/contracts.rs:58-70`) **skip silently** when Weave's contracts directory is absent. See §9.

---

## 4. `silk-sandbox`

**Purpose.** Grants, the grant store, handle verification, locks, `SuitePins`, process scrubbing and process trees, reach. Cohesive.

### 4.1 No `cap-std` (deviation)

- The plan (§5.3, Standing Rule 4) specified `cap-std`.
- The implementation instead:
  1. resolves and canonicalises the path against the grant;
  2. opens it;
  3. calls `verify(&file, resolved)` on the open handle (`sandbox.rs:277`), which compares the handle's real path or identity with the grant.
- `write_atomic` writes a temp file, verifies it and renames it.
- This is a sound design for reads and atomic writes. Its `handle.rs` comments explain it.

### 4.2 Create-before-verify gap (M, security)

`open_write` (`sandbox.rs:391`):

```rust
let f = OpenOptions::new().write(true).create(true).truncate(false).open(&r.path)?;
self.verify(&f, r)?;          // refuses if the handle escaped the grant
f.set_len(0)?;                // truncation only after verification ✓
```

- Truncation is correctly deferred, so an existing file outside the grant is never clobbered.
- But `create(true)` follows a symlink planted at `r.path` between resolution and open. If the link target does not exist, the OS **creates an empty file outside the grant** before `verify` refuses. The file is left behind.
- Impact is limited: the attacker controls the name but not the content.
- It is a real grant escape for "create a file at path X": dotfiles, `.pth`-style hooks, marker files read by other tools.

**Fix:**
- Unix: `custom_flags(libc::O_NOFOLLOW)`, or `openat` relative to a held directory fd.
- Windows: `FILE_FLAG_OPEN_REPARSE_POINT`, then a reparse-tag check.
- Or remove a file that `verify` refuses when this call created it (record whether it existed first). That is a weaker fix.
- `cap-std` would have closed this by construction.

### 4.3 Duplicate process-tree killer (M)

- `silk-sandbox/src/process.rs:142-211` (`Tree`) and `silk-models/src/job.rs` (`ProcessGroup`) each implement "spawn into a Windows Job Object or Unix process group, then kill the whole tree".
- `silk-mcp` uses a third mechanism, the `process_wrap` crate.
- Three implementations of the same OS-level contract can diverge, for example on kill-on-close flags or on reaping order.
- **Fix:** one `silk-sandbox::process::Tree` (or `process_wrap` everywhere), used by `llama_pool`, `onnx` and `mcp`.

---

## 5. `silk-models`

**Purpose.** Cloud providers, the GGUF reader, HF cache, the llama-server pool, classifiers, ensemble and pricing. It is broad, but the submodules are clean.

| Sev | Finding | Where |
|---|---|---|
| M | **`llama_pool.rs`** is 2,770 lines, the largest Silk file. `actor_with` is 333 lines with cyclomatic 44: one `select!` loop handling spawn, health, slot affinity (D47), recovery, eject, log rotation and status. **Fix:** split the actor into `Supervisor` (process lifecycle), `SlotRouter` (D47 affinity) and `Recovery`. Each can be tested without a real process. | `llama_pool.rs:1176` |
| M | **Provider `stream` clones.** `Anthropic::stream`, `Gemini::stream` and `Ollama::stream` are 85% similar (33 lines each). `providers.rs` has 25 smells. `Gemini` and `Anthropic` are brain-method classes. **Fix:** a generic `sse_stream(req, decode: impl Fn(Event) -> Delta)` where each provider supplies only the decoder. | `providers.rs:212,488,710` |
| L | `model_stem` (`llama_pool.rs:382`) is a 100% clone of `silk-nodes/src/kinds/file_path.rs::stem` (`:71`). | |
| L | `PoolState::as_str` is a clone of `silk-onnx-serve` `Need::describe`. Same string-table pattern as §3. | |
| L | `parse_version` (nesting 6) and `gguf.rs::read_value` (nesting 6) are fine for parsers. | |

---

## 6. `silk-runtime`

**Purpose.** `SilkRuntime`: the tokio runtime plus all actors, run registry, decisions, VRAM telemetry, status. It is the composition root, which is correct.

| Sev | Finding | Where |
|---|---|---|
| M | **`OnnxSidecarManager` lives here** (`onnx.rs`, 2,495 lines; god class WMC 148, the largest Rust god class in Silk). The llama sidecar manager lives in `silk-models`. The two sidecar managers sit in different layers, and `silk-runtime` mixes composition with a 2.5k-line process manager. `lease_on` is 122 lines (cyclomatic 23). **Fix:** move it to `silk-models` (next to `llama_pool`) or to a new `silk-sidecars` crate together with `LlamaPoolManager` and the shared process tree (§4.3). | `silk-runtime/src/onnx.rs` |
| L | `pub rt: Handle` is a public field. Any caller can `spawn` or `block_on` onto Silk's runtime and bypass its shutdown accounting. Make it `pub(crate)` with a `fn handle()`, or expose `spawn` wrappers that register the task. | `runtime.rs:216` |
| L | `shutdown_blocking` does `self.rt.block_on(...)` and is documented to panic when called from inside the runtime. Weave calls it on window close from the GPUI thread, which is safe today. A future caller on a tokio thread (for example an ACP handler) would panic during shutdown. Detect it with `Handle::try_current()` and fall back to `spawn` plus a channel wait. | `runtime.rs:891` |
| L | `SilkRuntime` is a brain-method class (WMC 84). The runtime is built at `:1205`. | |
| L | `VramRegistry::set_policy` / `note_estimate` are 90% clones. | `vram.rs:414,454` |

---

## 7. `silk-tools`, `silk-mcp`, `silk-okf`, `silk-ledger`, `silk-acp`

### `silk-tools`

- **Purpose:** clear, with one module per tool family.
- `files.rs` has 27 smells: `list_directory::walk` takes 8 parameters at nesting 6, and `write_file` has nesting 6.
- `search.rs::search` is cyclomatic 29. `web.rs::research_by_category` has 11 returns.
- **`wasm.rs:129`** is the second `weave:fn` host, independent of Weave's `weave-provider/src/function.rs`. `trap_text` (nesting 8) classifies traps by string, the same as Weave's (see [05 §1](05-CROSS-CUTTING.md)).
- `graph.rs` implements the D69–D73 graph-authoring rules over `WeaveControlClient` ✅.

### `silk-mcp`

- **Purpose:** clean (transport, session, supervisor, aggregator, resources, prompts).
- `McpSession::list_resources`, `list_resource_templates` and `list_prompts` are 100% clones (`session.rs:468-502`). So are `resource_error` / `prompt_error` (`:612`, `:627`) and `PromptGet::new` / `ResourceList::new` / `ResourceRead::new`. A generic `paged_list::<T>(method)` would replace them.
- `supervisor.rs::handle` is 156 lines (cyclomatic 35).

### `silk-okf`

- **Purpose:** clean.
- `OkfDaemonManager` is a god class (WMC 61).
- The daemon deliberately outlives Silk, with idle exit and leases (`daemon.rs:277-310`). This is documented and correct.
- It uses a bearer token: the model that Weave's TCP control plane should copy.

### `silk-ledger`

- **Purpose:** clean.
- `store.rs::PyFormatter` reproduces Python's `json.dumps` formatting for byte-compatible ledgers. That is intentional for migration, but should be revisited once the Python archive is no longer a source of DBs.
- `events.rs::redact` has nesting 5.

### `silk-acp`

- Small and clean.
- The `Asked::stream_response` test helper is cloned into `silk-nodes/tests/ms10_acp_agent.rs`.

---

## 8. `silk-nodes` and `silk-gpui`

### `silk-nodes` (34,636 lines, 53 kinds)

- **Purpose:** one file per kind under `kinds/`, plus `kernel.rs`, `contract.rs` and `ports.rs`. The structure is good.

| Sev | Finding | Where |
|---|---|---|
| M | **`AgentKernel`**: brain-method class (WMC 132). `agent.rs` is 2,066 lines. | `kinds/agent.rs` |
| M | **Loader clones.** `ClassifierLoaderKernel::on_action`, `EmbedderLoaderKernel::on_action` and `RerankerLoaderKernel::on_action` are type-2 identical (22 lines, "Certain"). So are their `handle` functions (94%), and their unload tests (95%, 33 lines × 3). **Fix:** a `LoaderKernel<M: LoaderModel>` generic, or a shared `loader::on_action(&mut self, pool)`. | `kinds/{classifier,embedder,reranker}_loader.rs` |
| M | **`compute` clones.** `endpoint.rs:170`, `mcp_aggregator.rs:151`, `model.rs:135` and `model_endpoint.rs:86` share one 14-line `compute` (type-2 ×4). `converter_settings`, `task` and `worker` share another (×3). `gguf_loader` and `hf_download` share a third (×2). These are "assemble a descriptor from params and emit it" nodes, so a `descriptor_node!` macro or a default trait method fits. | listed |
| L | `kind_of` appears twice (`kernel.rs:749`, `kinds/map.rs:232`). `status_glyph` (`plan_store.rs:244`) is a clone of `silk-tools/src/plan.rs::glyph` (`:97`). `gguf_pool::status` and `pool_monitor::status` are 97% similar. In `ports.rs`, `silk_workers` / `toolchains` and `silk_role` / `endpoint` are 97% similar. | |
| L | `hook_monitor.rs::format_event` (117 lines, cyclomatic 38) duplicates the Python `event_format.py` it was ported from. It is fine as a table, but should derive from `silk-wire::EventType`. | |
| L | `contract.rs::violations` (cyclomatic 34) and `control_violations` (26) are rule lists. A table of `Rule` functions would help. | |
| L | `role.rs::descriptor` takes 10 parameters; `toolbox.rs::descriptor` takes 8. Use builder structs. | |

### `silk-gpui`

- **Purpose:** clean. It depends only on `silk-wire` and drives everything through `SilkUiBackend` (`backend.rs:804`).
- **Clone pairs** across controls:
  - `BandsTable` / `ToolchainList` `new` + `subscribe`;
  - `HookPopover` / `ModelPicker` `subscribe` + `set_value`;
  - `DecisionStrip` / `RunQueueView` `subscribe`;
  - `ToolTree::set_enabled` / `NodeWhitelist::set_kind`.

  A small `BackendBound<T>` helper that owns the subscription would remove them.
- Test `catalog` fixtures are cloned between `tests/controls.rs` and `tests/layout.rs`.

---

## 9. CI and cross-repo gates

**`.github/workflows/rust.yml`:**

| Line(s) | What it does | Problem |
|---|---|---|
| `:24` | `WEAVE_REF: dev_rustify` | — |
| `:36-45` | `continue-on-error: true` sparse checkout of `rust/Cargo.lock` and `rust/crates/weave-contracts/contracts` | **These paths no longer exist on Weave** (the workspace moved to the root in `2d4e1b5`) |
| `:81` | `WEAVE_CONTRACTS=…/weave-src/rust/crates/weave-contracts/contracts` | Points at a missing directory, so `silk-wire/tests/contracts.rs:58-70` **skips** the WIT/JSON contract-hash checks |
| `:86-91` | `if [ -f weave-src/rust/Cargo.lock ]` … `else echo ::warning:: …; cargo xtask pins` | Falls back to bans-only; **gpui-kit / lace pin parity is not checked** |

**`xtask/src/main.rs:326`:**
- The local fallback is `repo_root().join("../../../rust/Cargo.lock")`, with the comment "Weave/weave/plugins/silk -> Weave/rust/Cargo.lock".
- It assumes Silk is checked out as Weave's submodule. That layout was removed in M9, and the lock path moved.

**Effect:**
- Standing Rule 2's mechanical guarantee (identical gpui-kit and lace tags) and R3's "speak Weave's contracts" check are both **silently off**.
- CI stays green with a warning annotation.

**Fix:**
1. Change the sparse paths to `Cargo.lock` and `crates/weave-contracts/contracts`.
2. Change `WEAVE_REF` to `main`, or keep `dev_rustify` if that is the integration branch.
3. Drop `continue-on-error`.
4. Make a missing lock file or contracts directory a **failure** in CI. Allow skipping only behind an explicit `SILK_OFFLINE=1`.
5. Change the `xtask` fallback to a sibling checkout (`../Weave/Cargo.lock`) or require `WEAVE_LOCK`.

**What Silk CI does better than Weave's:** `cargo fmt --all --check` (`rust.yml:67`), `cargo clippy --workspace --all-targets -- -D warnings` (`:70`), `cargo test --workspace` (`:82`), and `cargo-deny-action` (`:106`). Weave should copy this (see [05 §2](05-CROSS-CUTTING.md#2-ci-and-test-coverage-gaps)). In the other direction, Weave CI has the `cargo tree` dependency-hygiene gates (no ORT or GPUI in headless crates), and Silk has no equivalent.

---

## 10. `bins/silk-onnx-serve` and `bins/silk-cli`

- **`silk-onnx-serve/src/routes.rs`** (1,998 lines) has route pairs that are 98–99% identical:
  - `rerank` / `view_rerank`;
  - `embeddings` / `view_embeddings`;
  - `systemone_answer` / `view_systemone`.

  The `view_*` variants differ only in which model handle they take. An extractor (`ModelRef`) that resolves either kind would halve the routes.
- `models.rs`: `Engine::drop_view` / `View::release` are type-1 clones (`:275`, `:410`). `host` is duplicated between `main.rs:458` and `models.rs:1206`.
- `main.rs::Options` (cyclomatic 21) is a hand-written argument parser.
- **`silk-cli`** is small and fine.

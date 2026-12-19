# 05: Cross-cutting issues

## 1. Duplication across crate and repo boundaries

Clone pairs inside one file are listed in [03](03-WEAVE-FINDINGS.md) and [04](04-SILK-FINDINGS.md). This section lists only duplication that **crosses a crate or repo boundary**. That kind drifts silently, because no single change touches both copies.

| # | What | Copies | Risk | Fix |
|---|---|---|---|---|
| D1 | **TypeScript guest runtime** | `crates/weave-dev/templates/ts/weave_node.ts` (401 lines, `include_str!` at `weave-dev/src/lang.rs:124`)<br>`sdk/ts/src/index.ts` (816 lines) | 7 clone pairs (`serve.handle`, `serve.compute`, `serve.hook`, `typedFor`, `arrayBytes`, `Out.value`↔`PayloadWriter.value`). No parity test. Scaffolded TS nodes run a different runtime from SDK users. | Make the template import the SDK package, or generate the template from the SDK during the `weave-dev` build. Add a conformance run of a scaffolded TS node. |
| D2 | **`weave:fn@1.0` wasmtime host** | `weave-provider/src/function.rs` + `wasm.rs:782` (Weave)<br>`silk-tools/src/wasm.rs:129` (Silk) | Two hosts for one frozen contract. Limits, WASI setup and trap mapping can diverge. Both classify traps with **string matching** (`trap_text`, nesting depth 8 in both). The plan said "shared with Silk's `ToolLoader`". | Silk can't depend on Weave (Standing Rule 2). So either:<br>(a) publish a tiny `weave-fn-host` crate from the Weave repo that both depend on, or<br>(b) keep two hosts but add a **shared conformance fixture** (the `fn-guest` / `silk-fn-guest` crates already exist) run by both CIs. In either case, match on `wasmtime::Trap` codes instead of text. |
| D3 | **`is_extension_control_kind`** | `weave-core/src/declaration.rs:119`, `weave-view/src/form.rs:245`, `sdk/rust/weave-node/src/lib.rs:1148` (type-1, 15 lines ×3) | Adding a control kind means editing three places. `weave-view` could import the `weave-core` copy today. | `weave-view` uses `weave_core::declaration`. The SDK and core share a dependency-free helper module (in `weave-contracts`, or a new `weave-decl` crate). |
| D4 | **Canonical JSON** | `weave-core/src/declaration.rs:553` `canonical` and `sdk/rust/weave-node/src/lib.rs:1164` `canonical_json` | Declaration hashes computed on the two sides must match byte for byte. | Same as D3. |
| D5 | **`on_action` / `on_finished` hook plumbing** | `weave-provider` `library.rs:515/549`, `wasm.rs:1174/1202`, `process.rs:644/671`; SDK `lib.rs:1102/1128`, `library.rs:347/374`, `wasm.rs:228/243`; `weave-node-py` `worker.py:376/403` | Each pair is 90–99% similar. There are 7 pairs across host, SDK and Python. | One `HookKind` enum parameter per layer. |
| D6 | **`table()` helper** | `weave-numpy/src/lib.rs:68`, `weave-stdlib/src/lib.rs:63`, `weave-polars/src/lib.rs:35` | Low | Export it from `weave-stdlib`. |
| D7 | **C guest template vs. SDK example** | `weave-dev/templates/c/node.c` and `sdk/c/examples/gain/src/gain.c` (`fail`, `on_action`, `on_finished`) | Low | Generate the example from the template, or test both against `weave_node.h`. |
| D8 | **Process-tree kill** | `silk-sandbox/src/process.rs:142-211`, `silk-models/src/job.rs`, and `process_wrap` in `silk-mcp` | Three implementations of Job Objects and process groups | One implementation (see [04 §4.3](04-SILK-FINDINGS.md#43-duplicate-process-tree-killer-m)) |
| D9 | **Silk loaders and descriptor nodes** | `kinds/{classifier,embedder,reranker}_loader.rs`, plus 4 + 3 + 2 `compute` families | Medium | Generic loader kernel and a descriptor macro |
| D10 | **String tables for enums** | `silk-wire` `EventType::as_str` / `StreamEvent::event_type`, `silk-models` `PoolState::as_str`, `ErrorKind::as_str`, `silk-gpui` `RunAction::kind`; Weave `Role::name`, `Waveform::name`, `DType::name` / `typestr` | Low. Easy to forget an arm. | `strum` derives, or `serde(rename_all)` with one source |

The CodeRadar clone totals are 59 groups in Weave and 96 in Silk. About 40 of Silk's groups are inside the leftover Python tree and disappear with it.

---

## 2. CI and test coverage gaps

### 2.1 Weave (`.github/workflows/rust-ci.yml`)

| Gap | Detail | Fix |
|---|---|---|
| **Clippy on 2 crates only** | `:90` `-p weave-dev`, `:93/96` `-p weave-silk`. Nothing else is linted. The README tells contributors to run workspace clippy. | `cargo clippy --workspace --all-targets -- -D warnings` (with `--exclude weave-gpui` on headless runners, plus a GPUI job) |
| **No `cargo fmt --check`** | — | Add it, as Silk does |
| **7 crates never tested** | The `:99-113` list omits `weave-array`, `weave-lint`, `weave-lint-rust`, `weave-gpui-ext`, `weave-node`, `weave-node-macros` and `demo-kernels`. The SDK and macro crates are where Blocker 2 was fixed, and their tests are not gated. | `cargo test --workspace --exclude weave-gpui` |
| **GPUI shell suites not run** | Only `app_shell` (`:124`) and `silk_app_shell` (`:127`) run. `tests/shell.rs` (3,280 lines), `silk_shell.rs`, `remote.rs` and `theme.rs` do not. These are the regression tests for the 5,831-line `WeaveWindow`. | Add them to the GPUI job, or explain in the workflow why they are excluded (headless limits?) |
| **No `cargo-deny`** | Silk runs `cargo-deny-action`. Weave links Silk (AGPL-3.0-only), wasmtime and gpui-kit with no license or advisory gate. | Add `deny.toml` and the action |

**Strengths:** a 3-OS matrix, `compiler-gates` (M7 / M7.1 / M7.2), and the `cargo tree` dependency-hygiene gates (no ORT or GPUI in headless crates). That last gate is better than anything in Silk.

### 2.2 Silk

- The cross-repo contract and pin gates skip silently (see [04 §9](04-SILK-FINDINGS.md#9-ci-and-cross-repo-gates)). This is the most important CI defect across both repos, because it removes the only mechanical check of Standing Rule 2.
- `checks.yml` keeps testing the dead Python tree.

### 2.3 Test counts

| | Rust tests | Python tests |
|---|---:|---:|
| Weave | 751 | 20 (`weave-node-py`) |
| Silk | 1,539 | 1,388 (legacy tree) |

Coverage was not measured. A `cargo llvm-cov` run on both workspaces would show whether the uncovered crates in 2.1 are also untested locally.

---

## 3. Security

### 3.1 TCP control plane

**Code:**
- `weave-control/src/server.rs:93` `listen_tcp`. It is reached from `weave-control --tcp ADDR` (`bin/weave-control.rs:79`) and `weave-dev serve --tcp ADDR` (`weave-dev/src/main.rs:395`).

**Behaviour:**
- It binds **whatever address is given**. Nothing stops `0.0.0.0`.
- It has **no authentication**. Any process that can connect gets full control.
- It spawns **two threads per connection** (reader and writer) and has no connection cap.
- It reads with **`BufReader::lines()` and no length limit** (`:286`), so a client that never sends `\n` grows one `String` until the process runs out of memory.

**Exposed surface:**
- `weave-dev serve` always enables drafts (`main.rs:390`).
- `weave-control` enables them whenever plugin roots are given (`bin/weave-control.rs:75`).
- With drafts on, the surface includes:
  - `plugins.load` / `plugins.reload`, which load **native cdylib plugins** into the process;
  - `fs.list`;
  - `session.load`;
  - every graph mutation;
  - and, with Silk linked, the `silk.*` namespace, including `silk.grants.list` / `silk.grants.revoke` (`weave-silk/src/control.rs:161-162`), agent runs, and decisions.

**Cross-protocol risk (plausible, not tested):**
- The protocol is newline-delimited JSON-RPC, and lines that fail to parse are answered with an error, not a disconnect.
- On a parse failure, `server.rs:212` replies with a `-32700` error and keeps reading.
- A web page visited while a server listens on `127.0.0.1:PORT` can therefore `fetch('http://127.0.0.1:PORT', {method: 'POST', body: '{"jsonrpc":"2.0",...}\n'})`.
- The HTTP header lines fail to parse, but the body line is executed.
- No CORS preflight is needed for a `text/plain` POST, and the attacker does not need to read the response.

**Contrast:** `okf serve` in the same product uses a bearer token, and Silk's daemon manager passes it.

**Fix, in order:**
1. Refuse non-loopback binds unless `--allow-remote` is passed.
2. Require a token on the first message (`session.hello {token}`). Generate it per launch and write it to a 0600 file or pass it through an environment variable, the way `okf serve` does.
3. Reject any line that starts with an HTTP method (`POST `, `GET `, …) and close the connection.
4. Cap line length (for example 16 MiB) with `take()` plus `read_line`, and cap connections.
5. Keep `plugins.load` and the `silk.*` namespace off TCP unless explicitly enabled.

### 3.2 Sandbox create-before-verify

See [04 §4.2](04-SILK-FINDINGS.md#42-create-before-verify-gap-m-security). A planted symlink can create an empty file outside the grant. Fix with `O_NOFOLLOW` or `FILE_FLAG_OPEN_REPARSE_POINT`.

### 3.3 `WasmFunctionNode`

- ✅ `Sandbox::default()`: no directories, no network, no environment.
- 64 MiB memory and a 30 s wall-clock limit.
- Epoch interruption.
- Standing Rule 4's invariant holds.
- Keep a test that asserts `WasmFunctionNode`'s sandbox is empty, so a future "convenience" grant fails CI. `weave-provider/tests/function.rs` partly does this.

### 3.4 Plugin loading

- `cdylib` plugins run in-process with full privileges. This is by design and grant-gated by `weave-plugin` manifests.
- Combined with 3.1, though, it turns the control port into a code-execution primitive.

---

## 4. Documentation drift

| Kind | Count / examples |
|---|---|
| `rust/...` paths in plans after the workspace moved to the root | `RUST_CORE_AND_GPUI_REVIEW.md` 56 lines, `RUST_MASTER_PLAN.md` 24, `SILK_RUST_PLAN.md` 9, `UNTANGLE*` about 9. The master plan's Phase 0–2 "Done when" commands use `--manifest-path rust/Cargo.toml`. |
| Rust comments pointing at retired Python/Qt code | About 80 lines across `crates/`, `apps/`, `plugins/` and `sdk/rust`. Examples: `apps/weave-gpui/src/main.rs:15` and `weave-view/src/client.rs:74` (`python -m weave.control serve --tcp …`); `weave-core` comments citing `weave/engine/dataflow.py` as the reference. |
| Wrong counts | `weave-silk/src/lib.rs` says 38 Silk kinds (now 53). The master plan §6.1 heading says "~38" stdlib nodes (39). |
| Qt/Python-era docs still in Weave `docs/` | Several plans describe the retired `weave/` package as current. They are not marked as archive. |
| Silk docs | Almost entirely Python-era (see [04 §1](04-SILK-FINDINGS.md#1-the-python-tree-is-still-shipped)). The README describes the submodule workflow. `xtask` comments describe `Weave/weave/plugins/silk`. |
| SDK README | Says "no Python runtime" is bundled while describing `runtime/python` lookup |

**Recommendation:**
- One mechanical pass: replace `rust/` with nothing, update the commands, and delete or rewrite the Python references in comments.
- Move pre-Rust docs to `docs/archive/` with a one-line banner.
- Add a CI grep that fails on `python -m weave` or `rust/Cargo` in `crates/**` and `docs/*.md` outside the archive.

---

## 5. Dependency pins and workspace hygiene

| Issue | Weave | Silk |
|---|---|---|
| `[workspace.dependencies]` | Only 6 entries | Central. gpui-kit `=0.8.0` and lace `v0.0.12` are pinned once. |
| gpui-kit | `0.8.0` (caret) in `apps/weave-gpui` and `crates/weave-gpui-ext`; `=0.8.0` in `crates/weave-silk` | `=0.8.0` |
| lace-gpui / lace-widgets | `tag = "v0.0.12"` repeated in 3 manifests | Once |

**Risks:**
- Bumping gpui-kit or lace in Weave means editing 3–4 manifests consistently, and the caret/exact mismatch lets `cargo update` move two crates apart until `weave-silk`'s exact pin fails resolution.
- With Silk's pin gate silently off (see 2.2), nothing catches Weave and Silk drifting apart.

**Fix:** move gpui-kit, lace-gpui, lace-widgets, wasmtime, serde and serde_json into Weave's `[workspace.dependencies]` with exact pins matching Silk. Then fix the Silk gate.

**Other observations:**
- `weave-gpui-ext` is in `default-members` but depends on gpui-kit. Check that `cargo build` at the root works on a runner without X11/Wayland dev packages, or move it out of `default-members`.
- `weave-control`'s default features pull the whole node library into every consumer (see [03 §2.4](03-WEAVE-FINDINGS.md#24-composition-root-inside-the-rpc-crate-m)).
- `weave-provider` depends on the guest SDK `weave-node` at runtime (see [03 §4](03-WEAVE-FINDINGS.md#4-weave-provider)).

---

## 6. Concurrency and resource patterns

| Pattern | Where | Note |
|---|---|---|
| Unbounded `std::sync::mpsc` for live effects | `weave-control/src/flight.rs:97-98`; `weave-silk/src/live.rs:471`, `control.rs:98`, `compiled.rs:666` | The Silk paths coalesce to 30 Hz. Plain kernel streams don't. Use a bounded channel or per-key coalescing. |
| Thread per TCP connection (two, actually) | `server.rs` | Fine for local tooling. Combine with a connection cap. |
| `block_on` in `shutdown_blocking` | `silk-runtime/src/runtime.rs:891` | Panics if called on a runtime thread. Guard with `Handle::try_current()`. |
| Sidecar process lifetime | `llama_pool`, `onnx`, `okf daemon` | Correct, with Job Objects and process groups. `okf serve` deliberately outlives Silk (leases and idle exit). The three managers would benefit from one shared process-tree implementation. |
| O(n) uid lookups and tombstones | `weave-core/src/engine.rs:622,877` | See [03 §1.2-1.3](03-WEAVE-FINDINGS.md#12-find_uid-is-on-lm) |

---

## 7. Tooling notes (CodeRadar)

- **Rust dead-code analysis produced false positives on every sample.** Examples: `grouped_opcodes`, `read_json`, `take_events`, `evaluate`, `expired`, `signal`, `Plugins::new`, `unload`, `strings`, `panel_body`, `install_app`, `shutdown_runs`. The likely causes are trait-dispatched calls, `pub` API used from other crates and tests, macros (`#[derive(Node)]`, `bindgen!`), and `#[cfg(feature)]` paths. Treat those findings as noise until CodeRadar resolves cross-crate and trait edges for Rust.
- **Clone detection and smells were reliable.** All cited groups were confirmed by reading the code.
- The Python tree in Silk dominates every CodeRadar ranking. Exclude `functions/`, `nodes/`, `widgets/` and `tests/` (`coderadar exclude add`) until it is deleted.

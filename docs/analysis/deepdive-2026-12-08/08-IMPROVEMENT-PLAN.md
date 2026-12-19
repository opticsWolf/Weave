# 08: Verified Improvement Plan (Weave + Silk)

**Date:** 2026-12-08  
**Verified baselines:**
- **Weave:** `main` / `dev_rustify` @ `7fb4a28` (`D:\User\Documents\Python\Weave`)
- **Silk:** `main` / `dev_rustify` @ `bac950c` (tag `v0.3.0`, `D:\User\Documents\Python\Silk`)
- **Source analysis:** `00-INDEX.md` through `07-METRICS.md` in this directory.

This document verifies every major claim in the 2026-12-08 deep dive against the live codebases, records additional nuances and gaps uncovered during verification, and lays out a concrete, wave-structured engineering plan with exact file targets, designs, disjoint worker ownership, and hard verification gates.

---

## 1. Verification Audit

All 15 ranked findings from `00-INDEX.md` were spot-checked directly against Weave `7fb4a28` and Silk `bac950c`. **15 of 15 are confirmed at the cited locations**, with **7 important technical nuances and additional findings** that change how fixes should be engineered:

### 1.1 Confirmed Findings Matrix

| # | Deep-Dive Finding | Verification Status | Verified Ref(s) |
|---|---|---|---|
| 1 | TCP control plane: no auth, arbitrary bind, unbounded `BufReader::lines()`, 2 threads/conn, cross-protocol HTTP POST risk | **Confirmed + Expanded** (see §1.2 #1) | Weave `crates/weave-control/src/server.rs:93,209-216,236,286`; `crates/weave-control/src/bin/weave-control.rs:48,79`; `crates/weave-dev/src/main.rs:343,395` |
| 2 | Silk cross-repo CI gates silently skip due to removed `rust/` prefix | **Confirmed + Expanded** (see §1.2 #2) | Silk `.github/workflows/rust.yml:24,36-45,81,86-91`; `xtask/src/main.rs:326`; `crates/silk-wire/tests/contracts.rs:60-66` |
| 3 | `Control::specs()` rebuilt 2–3× per RPC call | **Confirmed** | Weave `crates/weave-control/src/lib.rs:1194,1205,1247` |
| 4 | `Control::dispatch` (954 lines, CC 166) + fat `Session` trait (~30 defaulted methods) | **Confirmed** | Weave `crates/weave-control/src/lib.rs:250,1204-2160` |
| 5 | `WeaveWindow` god object (5,831 lines) + side effects in `Render::render` | **Confirmed + Nuance** (see §1.2 #7) | Weave `apps/weave-gpui/src/lib.rs:517,5745-5809` |
| 6 | Silk sandbox `open_write` creates before `verify` (planted-symlink empty-file escape) | **Confirmed + Scoped** (see §1.2 #3) | Silk `crates/silk-sandbox/src/sandbox.rs:391-405` |
| 7 | Silk `v0.3.0` / `dev_rustify` still ships ~88.6k LOC legacy Python/PySide6 tree (`v0.1-python-archive` tag exists) | **Confirmed** | Silk `functions/`, `nodes/`, `widgets/`, `tests/`, `__init__.py`, `pyproject.toml`, `weave-plugin.toml`, `.github/workflows/checks.yml`, `crates/silk-core/tests/parity/record.py` |
| 8 | Weave CI: clippy on 2 crates, no `fmt`, 7 untested crates, GPUI shell suites skipped, no `cargo-deny` | **Confirmed + Expanded** (see §1.2 #4) | Weave `.github/workflows/rust-ci.yml:89-128`; `apps/weave-gpui/tests/shell.rs:1-30` |
| 9 | `Engine` god class; `find_uid` linear scan; tombstones never compacted | **Confirmed** | Weave `crates/weave-core/src/engine.rs:426,622,877` |
| 10 | Two TypeScript guest runtimes (`templates/ts/weave_node.ts` vs `sdk/ts/src/index.ts`) with no parity test | **Confirmed** | Weave `crates/weave-dev/templates/ts/weave_node.ts`, `crates/weave-dev/src/lang.rs:124`, `sdk/ts/src/index.ts` |
| 11 | Two `weave:fn` wasmtime hosts with string-matched trap classification | **Confirmed + Nuance** (see §1.2 #5) | Weave `crates/weave-provider/src/wasm.rs:782-798`; Silk `crates/silk-tools/src/wasm.rs:129-143` |
| 12 | `AgentLoop::rounds` & `llama_pool::actor_with` complexity; `OnnxSidecarManager` misplaced in `silk-runtime`; duplicate process-tree killers | **Confirmed + Bug Found** (see §1.2 #6) | Silk `silk-core/src/agent_loop.rs:573`; `silk-models/src/llama_pool.rs:1176`; `silk-models/src/job.rs:41-78`; `silk-sandbox/src/process.rs:159-181`; `silk-runtime/src/onnx.rs` |
| 13 | `sdk/python` collides with PyPI `weave` + `rust.py` duplicates `weave-dev` | **Confirmed + Nuance** (see §1.2 #6b) | Weave `sdk/python/pyproject.toml:43-49`; `sdk/python/src/weave/sdk/rust.py` (524 lines) |
| 14 | Uncentralised `gpui-kit` (caret vs exact) and `lace-*` pins in Weave + `weave-gpui-ext` in `default-members` | **Confirmed** | Weave `Cargo.toml:37,59-65`; `crates/weave-gpui-ext/Cargo.toml:15`; `apps/weave-gpui/Cargo.toml:33-39`; `crates/weave-silk/Cargo.toml:63-64` |
| 15 | Docs/comment drift (`rust/` paths: 132 lines in `docs/*.md`, `38` kinds in `weave-silk`/`weave-gpui`, `python -m weave.control`, 17 `weave/.../*.py` refs) | **Confirmed + Nuance** (see §1.2 #7) | Weave `docs/*.md`; `crates/weave-silk/src/lib.rs:6`; `apps/weave-gpui/Cargo.toml:23`; `apps/weave-gpui/src/main.rs:15`; `crates/weave-view/src/client.rs:74`; Silk `crates/silk-nodes/README.md:89` |

### 1.2 Nuances, Corrections & Additional Findings Discovered During Verification

1. **TCP Control Server (`server.rs`) — both protocols vulnerable + double JSON parse:**
   - Cross-protocol HTTP POST injection applies to **both** `Protocol::Mcp` (`server.rs:212`) and `Protocol::Control` (`control.handle_text` returns `-32700` and keeps the connection open).
   - Additionally, `Server::control_message` (`server.rs:236`) parses every non-subscribe incoming line with `serde_json::from_str::<J>(text)` **twice** (once to check for `events.subscribe`, and again inside `control.handle_text`). Routing the already-parsed `J` eliminates wasted allocations on every RPC.
2. **Silk `contracts.rs` silently skips even when `WEAVE_CONTRACTS` is set:**
   - `crates/silk-wire/tests/contracts.rs:62-66` checks `if !weave.is_dir() { eprintln!("... skipped"); return; }` unconditionally — even when CI explicitly passed `WEAVE_CONTRACTS`. It must **fail** whenever `WEAVE_CONTRACTS` or `CI` is set and the directory is missing.
3. **Silk sandbox write scope:**
   - `write_atomic` (`sandbox.rs:368-385`) uses `create_new(true)` on a fresh temp name followed by `verify` and `rename`, and `open_append` (`:410-420`) omits `create(true)`. The create-before-verify vulnerability is specifically in `open_write` (`:391-405`).
4. **Weave CI — three extra findings beyond the deep dive:**
   - **Verified headless:** `apps/weave-gpui/tests/shell.rs` uses `gpui_kit::TestAppContext` (no OS display server needed), confirming `shell`, `silk_shell`, `remote`, and `theme` can run directly in CI.
   - **Live macOS timing flake blocking `compiler-gates`:** On `7fb4a28` (`rust-ci` `#48011702415`), `rust (ubuntu-latest)` and `rust (windows-latest)` both passed, while `rust (macos-latest)` failed `crates/weave-control/tests/control.rs:1186` (`5.6 Hz` vs `min_live_hz() = 6.0 Hz`), skipping `compiler-gates` entirely. Stabilizing `min_live_hz()` on CI macOS should be bundled into P0/Wave 1 CI fixes.
   - **Missing SDK CI gates:** `sdk/ts` (`node --test sdk/ts/tests/worker.test.mjs` + `weave-dev conform sdk/ts/examples/gain`) and `sdk/c` (CMake build of `sdk/c/examples/gain` + `weave-dev conform`) are not yet exercised in CI.
5. **`weave:fn` trap classification requires typed error markers, not just `wasmtime::Trap`:**
   - Both `weave-provider/src/wasm.rs:782-798` and `silk-tools/src/wasm.rs:129-143` *already* call `e.downcast_ref::<wasmtime::Trap>()`, only after string-matching `"cancelled"`, `"time budget exceeded"`, `"growing memory"`, and `"memory limit"`. Because epoch interruption and `StoreLimits` do not produce distinct `wasmtime::Trap` variants for cancel vs. timeout vs. OOM, the fix requires typed error markers in the epoch deadline callback + a `ResourceLimiter` wrapper setting an explicit `MemoryLimitExceeded` flag on `GuestState`, eliminating all string matching.
6. **Two critical implementation details in Silk & Python SDK:**
   - **Process-tree bug in `silk-sandbox/src/process.rs:159-181`:** `Tree::adopt` silently ignores errors from `SetInformationJobObject` and `AssignProcessToJobObject` and opens processes by PID (`OpenProcess`), whereas `silk-models/src/job.rs:41-78` (`ProcessGroup::attach`) checks every Win32 error, frees handles on failure, and attaches directly via `child.raw_handle()`. Consolidation must promote `job.rs`'s error-checked `raw_handle()` design into `silk-sandbox::process::Tree`.
   - **PEP 420 does NOT save `sdk/python` from W&B `weave`:** `sdk/python/pyproject.toml:43-49` intentionally omits `weave/__init__.py` hoping PEP 420 will compose with other `weave` distributions. In Python, PEP 420 namespace packages **cannot** compose with a regular package containing `weave/__init__.py` (which PyPI's Weights & Biases `weave` ships). When both are installed, `import weave.sdk` fails with `ModuleNotFoundError`.
7. **Doc/Metric & Coupling precision:**
   - `apps/weave-gpui/src/lib.rs` ends with only a 19-line `#[cfg(test)]` block (`L5812-5831`), so **5,811 of 5,831 lines** are production code.
   - `weave-provider` imports `weave_node::abi::*`, `weave_node::wire::*`, and `weave_node::{Host, UiEffect, Value, FromValue}` across 8 source files — decoupling it from the guest SDK requires extracting a shared `weave-protocol` crate (or extending `weave-contracts`) rather than merely editing `Cargo.toml`.
   - `python -m weave.sdk.worker` in `native_plugins.rs:8` and `process.rs:16` is **live** (until P1-8 renames the package to `weave_node`), whereas `python -m weave.control` (`apps/weave-gpui/src/main.rs:15`, `crates/weave-view/src/client.rs:74`) is dead. Any CI doc-drift grep must distinguish them. Also add `apps/weave-gpui/Cargo.toml:23` (`38 kinds`) and `Silk/crates/silk-nodes/README.md:89` (`38` / `40` vs `53 kinds`) to the stale-count fix list.

---

## 2. Execution Strategy & Wave Map

We organize all 30 work items (P0, P1, P2 + verified additions) into **6 sequential waves**. Within each wave, items have **disjoint file ownership** so they can run in parallel across independent branches/workers (e.g., Mistral Vibe workers via Orca `/orchestration`).

```mermaid
flowchart LR
  W1["Wave 1 (P0)<br/>Security, Cross-Repo Gates,<br/>Specs Cache, CI Flake"] --> W2["Wave 2 (P1 Foundations)<br/>Weave CI Parity, Pins,<br/>Silk Python Retirement"]
  W2 --> W3["Wave 3 (P1 Surfaces)<br/>TS Runtime, weave:fn Parity,<br/>Python SDK Rename, Docs"]
  W3 --> W4["Wave 4 (P1 Core Refactors)<br/>Control::dispatch, Render Purity,<br/>AgentLoop, Sidecars"]
  W4 --> W5["Wave 5 (P2 Architecture)<br/>Engine Split, WeaveWindow Split,<br/>Control/Provider Layering, Macros"]
  W5 --> W6["Wave 6 (P2 Hygiene)<br/>Clones, Channels, Runtime Polish,<br/>Coverage"]
```

**Guiding rule:** Land **Wave 1 + Wave 2** before any structural refactor (Waves 4–5). Once Silk's cross-repo gates and Weave's full CI (`fmt`, workspace `clippy`, all crates, GPUI `shell`/`silk_shell`, `cargo-deny`) are green and enforcing, every refactor in Waves 4–6 runs behind a real safety net.

---

## 3. Wave 1 — Security, Broken Guarantees & Hot-Path Perf (P0)

**Goal:** Close every security gap, restore broken Standing Rule 2 cross-repo CI gates, eliminate per-request JSON schema allocations, and stop the macOS CI flake from skipping `compiler-gates`.  
**Target duration:** 2–3 days (4 parallel workers: 2 Weave, 2 Silk).

---

### W1.1 (`P0-1`) — Harden Weave's TCP Control Server

- **Repo:** Weave | **Priority:** P0 (Security) | **Effort:** M (1–2 days)
- **Files owned:**
  - `crates/weave-control/src/server.rs`
  - `crates/weave-control/src/bin/weave-control.rs`
  - `crates/weave-dev/src/main.rs`
  - `crates/weave-view/src/client.rs` (add optional auth token support to `LineClient` / TCP connect)
  - `crates/weave-control/tests/control.rs` (new security tests + macOS flake fix, see W1.5)
  - `apps/weave-gpui/src/main.rs` (`--connect-token` / env var pass-through if connecting over TCP)

#### Detailed Design
1. **Loopback-only bind by default:**
   - Replace `Server::listen_tcp(&self, addr: &str, protocol: Protocol)` with a config struct `TcpConfig { addr: String, allow_remote: bool, token: Option<String>, max_line_bytes: usize, max_connections: usize, allow_plugins: bool, allow_namespaces: Vec<String> }` (keep a thin `listen_tcp_with(&self, cfg: TcpConfig)` and make `listen_tcp` default to strict loopback + caps for internal tests, or update all 4 callers directly).
   - Resolve `addr` via `ToSocketAddrs` before binding; if `!allow_remote` and `!socket_addr.ip().is_loopback()`, return `Err(io::Error::new(PermissionDenied, "refusing non-loopback TCP bind without --allow-remote"))`.
   - CLI flags on `weave-control` and `weave-dev serve`: `--allow-remote`, `--token <TOKEN>` / `--token-file <PATH>` / `WEAVE_CONTROL_TOKEN`, `--no-auth` (explicit opt-out for local debugging only, refused when `--allow-remote` is set), `--allow-tcp-plugins`, `--allow-tcp-silk`.
2. **Per-launch bearer token authentication (matching `okf serve`):**
   - When `listen_tcp` starts from CLI (`weave-control --tcp` or `weave-dev serve --tcp`), if no `--token` / `WEAVE_CONTROL_TOKEN` is supplied and `--no-auth` is not passed, generate 32 random bytes (hex-encoded, using OS CSPRNG e.g. `getrandom` or `/dev/urandom` / `BCryptGenRandom` — zero heavy deps) and write it to a `0600` (Unix) / owner-only ACL (Windows) token file (or print to stderr / `--token-file`).
   - Require `session.hello` with `{"token": "..."}` as the **first** JSON-RPC message on every TCP connection (stdio pipes stay unauthenticated). Use constant-time byte comparison (`subtle` or XOR-accumulate over equal-length digests). Any other method before authentication returns `-32001` (`unauthorized`) and **closes the connection immediately**.
   - Update `weave-view::LineClient` to accept an optional token and automatically send `session.hello` upon connect when provided.
3. **Cross-protocol HTTP smuggling defence (both `Protocol::Control` and `Protocol::Mcp`):**
   - In the reader loop (`server.rs:286`), before queueing `Incoming::Message`, inspect the first non-whitespace byte of every line:
     - Valid JSON-RPC frames **must** start with `{` (or `[` for batch if supported).
     - Any line starting with an HTTP verb (`GET `, `POST `, `PUT `, `DELETE `, `HEAD `, `OPTIONS `, `PATCH `, `CONNECT `, `TRACE `) or not starting with `{` immediately drops the connection without sending any reply or reading further lines.
   - Additionally, close the TCP connection on **any** `-32700` parse error (after optionally returning the single error line, or closing silently for non-JSON). Never keep reading after malformed framing on TCP.
4. **Bounded line reads & connection cap:**
   - Replace `BufReader::new(reader).lines()` with a bounded `read_line_limited(&mut reader, max_line_bytes)` helper (default `16 MiB`, configurable via `TcpConfig::max_line_bytes`) using `reader.take((max_line_bytes + 1) as u64).read_line(&mut buf)`. If `buf.len() > max_line_bytes`, immediately terminate the connection without queuing the message.
   - Track active TCP connections in an `Arc<AtomicUsize>` (decremented via a RAII guard in the reader thread). Default `max_connections = 32`. When at capacity, drop incoming `TcpStream` immediately in the accept loop without spawning threads.
   - **Bonus perf fix:** In `Server::control_message` (`server.rs:236`), parse `serde_json::from_str::<J>(text)` **once** and pass `&J` into `Control::handle_value(session, &msg)` instead of parsing the string a second time in `handle_text`.
5. **Capability scoping on TCP:**
   - On TCP connections (`Conn.transport == Transport::Tcp`), block `plugins.load`, `plugins.reload`, `plugins.unload` unless `allow_plugins` is true, and block custom namespaces (`silk.*`) unless explicitly listed in `allow_namespaces`. Return `-32003` (`forbidden on TCP transport`).

#### Verification & Acceptance Gates
- New unit/integration tests in `crates/weave-control/tests/control.rs`:
  1. `tcp_refuses_non_loopback_without_allow_remote`: `0.0.0.0:0` fails with `PermissionDenied`.
  2. `tcp_requires_hello_token_and_rejects_bad_token`: sending `graph.state` before `session.hello`, or wrong token, returns unauthorized and closes socket.
  3. `tcp_rejects_http_post_smuggling`: sending `POST / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n{"jsonrpc":"2.0","id":1,"method":"graph.state","params":{}}\n` on BOTH `Protocol::Control` and `Protocol::Mcp` disconnects on line 1 and **never** executes `graph.state`.
  4. `tcp_enforces_max_line_bytes`: sending `max_line_bytes + 1024` bytes without `\n` disconnects cleanly without OOM.
  5. `tcp_enforces_connection_cap`: opening `max_connections + 5` simultaneous sockets rejects the excess without spawning extra threads.
  6. `tcp_blocks_plugins_load_and_silk_by_default`: `plugins.load` and a registered `silk.status` return `-32003` over TCP, succeed over stdio/in-process, and succeed over TCP when opted in.
- `cargo test -p weave-control -p weave-view -p weave-dev` all pass.

---

### W1.2 (`P0-2`) — Restore Silk's Cross-Repo CI Gates & Fix `xtask`

- **Repo:** Silk | **Priority:** P0 (Broken Standing Rule 2 Guarantee) | **Effort:** S (≤ ½ day)
- **Files owned:**
  - `.github/workflows/rust.yml`
  - `xtask/src/main.rs`
  - `crates/silk-wire/tests/contracts.rs`

#### Detailed Design
1. **`.github/workflows/rust.yml`:**
   - Change `WEAVE_REF` from `dev_rustify` to `main` (or keep `main` as canonical since Weave `main == dev_rustify`).
   - Remove `continue-on-error: true` from `Fetch Weave's lock file and contracts` (line 36).
   - Update `sparse-checkout` paths (lines 42–44) from `rust/Cargo.lock` & `rust/crates/weave-contracts/contracts` to:
     ```yaml
     Cargo.lock
     crates/weave-contracts/contracts
     ```
   - Update `WEAVE_CONTRACTS` (line 81) to `${{ github.workspace }}/weave-src/crates/weave-contracts/contracts`.
   - Replace the fallback `if/else` warning in `pins` (lines 86–91) with a hard failure:
     ```bash
     test -f weave-src/Cargo.lock
     cargo xtask pins --weave weave-src/Cargo.lock
     ```
   - Add a `cargo tree` dependency-hygiene gate to Silk CI (mirroring Weave's `rust-ci.yml`) asserting that `silk-runtime` and `silk-nodes` link 0 of `ort`, `ort-*`, `lbug`, `pyo3`, `rusqlite`, `libsqlite3-sys`, `gpui*`, `lace*`, `llama*`.
2. **`xtask/src/main.rs:318-328`:**
   - Replace `repo_root().join("../../../rust/Cargo.lock")` with sibling-checkout discovery: `repo_root().join("../Weave/Cargo.lock")`, updating the stale submodule comment.
   - Add `--strict` (or auto-strict when `CI` env var is set): fail with exit code 1 if no `Cargo.lock` is found unless `SILK_OFFLINE=1` is explicitly set.
3. **`crates/silk-wire/tests/contracts.rs:58-72`:**
   - Update fallback path from `../../../../../rust/crates/weave-contracts/contracts` to `../../../../Weave/crates/weave-contracts/contracts`.
   - Enforce strictness: if `WEAVE_CONTRACTS` is set **or** `CI` env var is set (and `SILK_OFFLINE` != `"1"`), a missing directory **panics** (`assert!(weave.is_dir(), ...)`), never silently skips.

#### Verification & Acceptance Gates
- Run `cargo xtask pins --weave D:\User\Documents\Python\Weave\Cargo.lock` locally -> exit 0, prints gpui-kit/lace parity verified.
- Run `WEAVE_CONTRACTS=D:\User\Documents\Python\Weave\crates\weave-contracts\contracts cargo test -p silk-wire --test contracts` -> runs hash verification (no "skipped" output).
- Negative test: `WEAVE_CONTRACTS=/nonexistent cargo test -p silk-wire --test contracts` -> **fails** (proving silent skip is dead).
- After pushing Silk, verify `.github/workflows/rust.yml` passes on GitHub Actions with zero `::warning::` on `pins` and verified contract hashes.

---

### W1.3 (`P0-3`) — Close Silk Sandbox `open_write` Create-Before-Verify Gap

- **Repo:** Silk | **Priority:** P0 (Security) | **Effort:** S (≤ ½ day)
- **Files owned:**
  - `crates/silk-sandbox/src/sandbox.rs`
  - `crates/silk-sandbox/tests/` (add symlink regression tests)

#### Detailed Design
1. **Prevent symlink following at open/create time in `Sandbox::open_write` (`sandbox.rs:391-405`):**
   - **Unix (`#[cfg(unix)]`):** Use `std::os::unix::fs::OpenOptionsExt::custom_flags(libc::O_NOFOLLOW)`. If `r.path` is a symlink (dangling or live), the kernel rejects `open(2)` with `ELOOP` before creating any target file outside the grant.
   - **Windows (`#[cfg(windows)]`):**
     - Pass `std::os::windows::fs::OpenOptionsExt::custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)` (value `0x0020_0000`) to `OpenOptions`.
     - If `r.path` is already a symlink/reparse point, Windows opens the reparse point itself (never creating or following its target); then immediately inspect `GetFileInformationByHandle` / `FILE_ATTRIBUTE_REPARSE_POINT` (or `self.verify(&f, r)` + reparse attribute check) and return `Err("refusing symlink/reparse point")` without calling `set_len(0)` or writing bytes.
     - Note: if `r.path` does not exist yet, Windows creates a regular file at `r.path` inside the verified parent directory, and `self.verify(&f, r)` confirms the final path is inside the grant (catching parent-directory symlink swaps; if `verify` fails on a newly created file, `remove_file(&r.path)` best-effort cleans it up).
   - **Bonus hardening for `open_append` (`sandbox.rs:410-420`):** Apply the same `O_NOFOLLOW` / `FILE_FLAG_OPEN_REPARSE_POINT` check so appending never traverses a swapped symlink either.
   - Verify whether `libc` / `windows-sys` symbols needed (`O_NOFOLLOW`, `FILE_FLAG_OPEN_REPARSE_POINT`, `FILE_ATTRIBUTE_REPARSE_POINT`) are already in `silk-sandbox/Cargo.toml` (yes — `windows-sys` and `libc` are already dependencies of `silk-sandbox`).

#### Verification & Acceptance Gates
- New regression tests in `crates/silk-sandbox`:
  1. `open_write_rejects_dangling_symlink_without_creating_target`: create grant dir `A`, non-granted dir `B`, plant symlink `A/link -> B/escaped.txt` (where `B/escaped.txt` does NOT exist). Call `sandbox.open_write(...)`. Assert `Err(...)` AND **`assert!(!B.join("escaped.txt").exists())`**!
  2. `open_write_rejects_live_symlink_without_truncating_target`: same with existing `B/secret.txt` containing `"keep"`; assert `Err` and content remains `"keep"`.
  3. `open_append_rejects_symlink`: assert `Err`.
- Note on Windows CI: symlink creation requires Developer Mode or elevated privileges; if `symlink_file` returns `PermissionDenied` on unprivileged local Windows shells, fall back to NTFS junction test on directory or gate cleanly with a clear check (GitHub `windows-latest` runners have Developer Mode enabled).
- `cargo test -p silk-sandbox` + `cargo clippy -p silk-sandbox --all-targets -- -D warnings`.

---

### W1.4 (`P0-4`) + W1.5 — Cache `Control::specs()` & Fix macOS CI Timing Flake

- **Repo:** Weave | **Priority:** P0 (Hot-Path Perf + CI Stability) | **Effort:** S (≤ ½ day)
- **Files owned:**
  - `crates/weave-control/src/methods.rs`
  - `crates/weave-control/src/lib.rs` (only `specs()`, `is_builtin_namespace()`, `call()`, `dispatch()` lookup lines — disjoint from `server.rs`!)
  - `crates/weave-control/tests/control.rs` (`min_live_hz` helper — merge cleanly with W1.1 or run sequentially on `control.rs`)

#### Detailed Design
1. **Static `LazyLock` method catalogue (`methods.rs` + `lib.rs`):**
   - In `methods.rs`, define:
     ```rust
     static STABLE_SPECS: LazyLock<Vec<MethodSpec>> = LazyLock::new(build_method_specs);
     static DRAFT_SPECS: LazyLock<Vec<MethodSpec>> = LazyLock::new(build_draft_method_specs);
     static STABLE_INDEX: LazyLock<HashMap<&'static str, usize>> = ...;
     static DRAFT_INDEX: LazyLock<HashMap<&'static str, usize>> = ...;
     ```
   - Expose zero-allocation O(1) helpers:
     - `pub fn stable_specs() -> &'static [MethodSpec]`
     - `pub fn draft_specs() -> &'static [MethodSpec]`
     - `pub fn is_draft(name: &str) -> bool` -> `DRAFT_INDEX.contains_key(name)` (zero allocations!)
     - `pub fn is_mutating(name: &str, drafts: bool) -> bool` -> O(1) lookup checking `!spec.read_only` (zero allocations!)
     - `pub fn is_builtin_namespace(prefix: &str) -> bool` -> `static BUILTIN_NS: LazyLock<HashSet<&'static str>>` (zero allocations!).
   - Replace the two `self.specs().iter().any(|m| m.name == method && !m.read_only)` calls in `lib.rs:1194` and `lib.rs:1247` with `methods::is_mutating(method, self.drafts)` — zero heap allocations per RPC!
   - Keep `Control::specs(&self) -> Vec<MethodSpec>` returning clones only when `rpc.discover` / MCP `tools/list` explicitly asks for the full schema list.
2. **Stabilize macOS CI live-event timing test (`crates/weave-control/tests/control.rs:1186`):**
   - Inspect `min_live_hz()` in `control.rs`: virtualized `macos-latest` runners coalesce 25 ms timers to ~150–180 ms under load (`5.6 Hz` observed on `#48011702415`).
   - Adjust `min_live_hz()` on `#[cfg(target_os = "macos")]` when `CI` env var is set to `3.5 Hz` (still proving multiple live ticks arrive *during* compute before `evaluated`, while keeping `10.0+ Hz` locally and `6.0 Hz` on Linux/Windows CI), and extend the test fixture's `steps` slightly so even coalesced timers yield `>= 4` ticks reliably.

#### Verification & Acceptance Gates
- Add a unit test in `weave-control` verifying `is_mutating`, `is_draft`, and `is_builtin_namespace` match `specs()` for every registered method.
- Add a micro-benchmark or assertion checking 10,000 `is_mutating` / `is_draft` lookups complete in `< 2 ms`.
- `cargo test -p weave-control` passes 100%, including repeated runs of `server_serve_pushes_node_live_events_at_20hz_without_polling_graph_start`.

---

## 4. Wave 2 — CI Parity, Workspace Pins & Silk Python Retirement (P1 Foundations)

**Goal:** Establish full, symmetric CI safety nets on Weave (matching and exceeding Silk), centralise shared crate pins across both repos, and retire the 88.6k LOC legacy Python tree from Silk `dev_rustify`/`main`.  
**Target duration:** 3–4 days (3 parallel workers: 2 Weave, 1 Silk).

---

### W2.1 (`P1-3`) — Centralise Weave Dependency Pins & Fix `default-members`

- **Repo:** Weave | **Priority:** P1 | **Effort:** S (≤ ½ day)
- **Files owned:**
  - `Cargo.toml` (root)
  - `apps/weave-gpui/Cargo.toml`
  - `crates/weave-gpui-ext/Cargo.toml`
  - `crates/weave-silk/Cargo.toml`
  - `crates/weave-provider/Cargo.toml`
  - `Cargo.lock` (verify zero unexpected version shifts)

#### Detailed Design
1. **Promote shared dependencies into root `[workspace.dependencies]`:**
   - `gpui-kit = "=0.8.0"` (exact pin matching Silk! Eliminates the caret `"0.8.0"` vs exact `"=0.8.0"` drift between `weave-gpui`/`weave-gpui-ext` and `weave-silk`).
   - `lace-gpui = { git = "https://github.com/opticsWolf/Lace-gpui", tag = "v0.0.12" }`
   - `lace-widgets = { git = "https://github.com/opticsWolf/Lace-gpui", tag = "v0.0.12" }`
   - `wasmtime = { version = "49", default-features = false }`
   - `wasmtime-wasi = { version = "49", default-features = false }`
   - `tokio = { version = "1.53", default-features = false }`
   - `arrow-array = "60"`, `arrow-schema = "60"`, `arrow-ipc = "60"`
2. **Inherit workspace metadata in `apps/weave-gpui/Cargo.toml`:**
   - Switch `version`, `license`, `authors` to `.workspace = true` (keeping `edition = "2024"` where needed).
   - Switch `gpui-kit`, `lace-gpui`, `lace-widgets`, `serde_json` to `.workspace = true` (with crate-specific `features = [...]`).
3. **Fix `default-members` headless promise in root `Cargo.toml`:**
   - Remove `crates/weave-gpui-ext` from `default-members` (since it depends on `gpui-kit`), leaving it in `members`. Document clearly: `default-members` = strictly 0 GUI/X11/Wayland deps. Verify `cargo check` at repo root pulls zero `gpui*` crates.

#### Verification & Acceptance Gates
- `cargo tree --prefix none` on default members has 0 `gpui*` / `lace*` / `silk-*`.
- `cargo xtask pins --weave D:\User\Documents\Python\Weave\Cargo.lock` in Silk passes with 0 problems.
- `cargo check --workspace --all-targets` and `cargo check -p weave-gpui --features silk --all-targets` pass.

---

### W2.2 (`P1-2`) — Bring Weave CI to Silk's Level (+ SDK Gates & `cargo-deny`)

- **Repo:** Weave | **Priority:** P1 | **Effort:** M (1–2 days)
- **Files owned:**
  - `.github/workflows/rust-ci.yml`
  - `.github/workflows/checks.yml`
  - `deny.toml` (new, modelled on Silk's `deny.toml`)
  - Any minor formatting/clippy cleanups required across the 7 newly gated crates (scoped strictly to lint fixes, zero behavioral edits)

#### Detailed Design
1. **Formatting & Workspace Clippy (`rust-ci.yml`):**
   - Add `rustfmt` to `dtolnay/rust-toolchain@stable` components.
   - Add `cargo fmt --all --check` step on Ubuntu (fast fail).
   - Replace the 2-crate clippy commands (`weave-dev`, `weave-silk`) with full workspace clippy:
     - `cargo clippy --workspace --all-targets --no-deps -- -D warnings`
     - `cargo clippy -p weave-silk --features gpui --all-targets --no-deps -- -D warnings`
     - `cargo clippy -p weave-gpui --features silk --all-targets --no-deps -- -D warnings`
2. **Test all 7 previously skipped crates:**
   - Replace the hardcoded `-p ...` crate list (`rust-ci.yml:99-113`) with:
     `cargo test --workspace --exclude weave-gpui --exclude weave-dev` (plus `weave-dev --lib --test compile --test sidecar`), ensuring `weave-array`, `weave-lint`, `weave-lint-rust`, `weave-gpui-ext`, `weave-node`, `weave-node-macros`, and `demo-kernels` are ALL tested on every push across all 3 OSes!
3. **Enable the full GPUI headless shell test suites:**
   - Run `cargo test -p weave-gpui` (which runs `app_shell`, `shell`, `remote`, `theme`, plus unit tests) and `cargo test -p weave-gpui --features silk --test silk_app_shell --test silk_shell` on all 3 OSes.
   - *(Pre-flight check before enabling: run `cargo test -p weave-gpui --test shell --test remote --test theme` and `--features silk --test silk_shell` locally first; fix any stale assertion or timing issue before pushing.)*
4. **Add `deny.toml` + `EmbarkStudios/cargo-deny-action@v2`:**
   - Copy/adapt Silk's `deny.toml` (allowing `AGPL-3.0-only`, `MIT`, `Apache-2.0`, `BSD-*`, `ISC`, `MPL-2.0`, `Unicode-3.0`, `Zlib`, etc.; banning `pyo3`, `ort` in non-sidecars, unknown git sources except `opticsWolf/*`).
   - Run `cargo-deny check bans licenses sources advisories` in a dedicated Ubuntu job in `rust-ci.yml`.
5. **Add `sdk/ts` & `sdk/c` CI gates (`checks.yml`):**
   - Add a `ts-sdk` job in `.github/workflows/checks.yml`: `actions/setup-node@v4` (Node 24 / >=23.6), run `node --test sdk/ts/tests/worker.test.mjs`, and verify `npx tsc --noEmit -p sdk/ts/tsconfig.json`.
   - Add a `c-sdk` job on `ubuntu-latest` (and `windows-latest` optional): configure & build `sdk/c/examples/gain` with `cmake`, proving `sdk/c/include/weave_node.h` and `CMakeLists.txt` compile cleanly with `-Wall -Wextra -Werror`!

#### Verification & Acceptance Gates
- `cargo fmt --all --check` exits 0 locally.
- Full workspace clippy exits 0 with 0 warnings locally.
- `cargo test --workspace --exclude weave-gpui --exclude weave-dev` + `cargo test -p weave-gpui` + `cargo test -p weave-gpui --features silk --test silk_app_shell --test silk_shell` all pass.
- `cargo deny check bans licenses sources` passes.
- `rust-ci.yml` and `checks.yml` pass 100% green on GitHub Actions across all 3 OSes (including `compiler-gates`).

---

### W2.3 (`P1-1`) — Retire the Legacy Python Tree from Silk `dev_rustify` and `main`

- **Repo:** Silk | **Priority:** P1 (Standing Rule 1 & Tooling Hygiene) | **Effort:** M (1 day)
- **Pre-condition:** Verified `v0.1-python-archive` tag exists in `opticsWolf/Silk` (`git rev-parse v0.1-python-archive`).
- **Files owned:**
  - Delete: `functions/`, `nodes/`, `widgets/`, `tests/`, `__init__.py`, `pyproject.toml`, `weave-plugin.toml`, `.github/workflows/checks.yml`
  - Keep/Update: `crates/silk-core/tests/parity/` (delete `record.py` or keep it with a frozen-golden note; document in `crates/silk-core/tests/parity/README.md` that `scenarios.json` is now a frozen golden contract archived against `v0.1-python-archive`)
  - Rewrite: `README.md` (pure Rust Silk workspace overview: crates, sidecars, `silk-cli`, `silk-onnx-serve`, how Weave consumes Silk via `weave-silk`, pointer to `v0.1-python-archive`)
  - Archive: move Python-era `docs/{OPEN_TOPICS,NODES,TOOLS}.md` and `docs/architecture/` to `docs/archive/` with a one-line archive banner pointing to `v0.1-python-archive` and Weave's `docs/SILK_RUST_PLAN.md`
  - Update: `crates/silk-nodes/README.md` (bump kind counts from 38/39/40 to **53 kinds**, noting M-S10 additions)

#### Detailed Design
1. Confirm `git ls-files` shows zero `.py` files left outside intentional fixtures (verify `crates/silk-core/tests/parity/scenarios.json` passes `cargo test -p silk-core` with no Python interpreter installed).
2. Remove the PySide6/ruff/pytest workflow `.github/workflows/checks.yml` so GitHub Actions stops burning CI minutes on retired Python code.
3. Rewrite `Silk/README.md` to document the 15-crate Rust workspace, build/test commands (`cargo test --workspace`, `cargo xtask pins`), sidecar architecture, and `v0.1-python-archive` tag for anyone needing the historical Python implementation.
4. Check `.gitignore` to drop Python-only clutter (or keep minimal) while preserving Cargo ignores.

#### Verification & Acceptance Gates
- `git tag -l v0.1-python-archive` still intact on remote.
- `git ls-files functions/ nodes/ widgets/ tests/ pyproject.toml weave-plugin.toml .github/workflows/checks.yml` returns 0 lines.
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo xtask pins --weave ...`, `cargo deny check` all pass 100%.
- CodeRadar re-index of Silk now reports 100% Rust modules (noise drops by ~43% LOC and ~40 clone groups).

---

## 5. Wave 3 — SDK Unification, Cross-Repo `weave:fn` Parity & Docs Hygiene (P1 Surfaces)

**Goal:** Eliminate cross-boundary runtime drift (TypeScript SDK vs template, Weave vs Silk `weave:fn` hosts), fix the Python SDK's PyPI import collision before PyPI release, and clean up all doc/comment drift with a CI guard.  
**Target duration:** 4–5 days (4 parallel workers: 3 Weave, 1 Silk).

---

### W3.1 (`P1-6`) — Unify the TypeScript Guest Runtime (`sdk/ts` ↔ `weave-dev` Template)

- **Repo:** Weave | **Priority:** P1 | **Effort:** M (1–2 days)
- **Files owned:**
  - `sdk/ts/src/index.ts`
  - `crates/weave-dev/templates/ts/weave_node.ts` (deleted or generated)
  - `crates/weave-dev/build.rs` (new or updated) / `crates/weave-dev/src/lang.rs`
  - `crates/weave-dev/tests/` (new scaffold-and-conform TS integration test)

#### Detailed Design
- **Single source of truth:** Make `sdk/ts/src/index.ts` the **only** hand-maintained TypeScript guest runtime.
- **Zero-install scaffold compatibility:** Scaffolded TypeScript plugins run directly via `node nodes.ts` (Node >= 23.6 type-stripping, zero `npm install` step required). Therefore:
  - Option A (**Recommended**): Replace `crates/weave-dev/templates/ts/weave_node.ts` with a direct `include_str!("../../../sdk/ts/src/index.ts")` in `crates/weave-dev/src/lang.rs` (verifying `sdk/ts/src/index.ts` has zero relative imports and runs standalone under Node 23.6+ type-stripping — it already does!), and delete `crates/weave-dev/templates/ts/weave_node.ts` completely!
  - Check `lang.rs` scaffold template `nodes.ts`: ensure it imports `./weave_node.ts` using the exact public API exported by `sdk/ts/src/index.ts` (`NodeDef`, `PortDecl`, `ControlDecl`, `serve`, etc.).
  - Update `sdk/ts/README.md` to state that `weave-dev scaffold --lang ts` vendors the exact `sdk/ts/src/index.ts` file (or users can `npm i @opticswolf/weave-node` once published).
- **Add an automated parity & conformance gate:**
  - Add a test in `crates/weave-dev/tests/` (gated on `node --version >= 23.6` or run in `checks.yml` `ts-sdk` job) that runs `weave-dev scaffold --lang ts <tmp>` -> `weave-dev check <tmp>` -> `weave-dev conform <tmp>`, proving scaffolded TS nodes pass full `weave-node 1.3` conformance.

#### Verification & Acceptance Gates
- `crates/weave-dev/templates/ts/weave_node.ts` deleted (zero duplicate TS runtimes).
- `node --test sdk/ts/tests/worker.test.mjs` passes 11/11.
- `weave-dev scaffold --lang ts` + `weave-dev check` + `weave-dev conform` passes end-to-end.

---

### W3.2 (`P1-7`) — Consistent `weave:fn@1.0` Hosts & Typed Trap Classification

- **Repo:** Both (Weave + Silk) | **Priority:** P1 | **Effort:** M (2 days)
- **Files owned:**
  - Weave: `crates/weave-provider/src/wasm.rs` (`trap_text` + epoch/limiter), `crates/weave-provider/src/function.rs`, `crates/weave-provider/tests/function.rs`
  - Silk: `crates/silk-tools/src/wasm.rs`, `crates/silk-tools/tests/wasm.rs`
  - Shared fixture parity: `crates/weave-provider/tests/fixtures/fn-guest` (Weave) ↔ `crates/silk-tools/tests/fixtures/fn-guest` (Silk)

#### Detailed Design
1. **Eliminate string-matched trap classification in BOTH repos:**
   - Define a tiny typed error enum in each host (`enum HostAbort { Cancelled, TimeBudgetExceeded, MemoryBudgetExceeded }` implementing `std::error::Error + Display + Debug`).
   - In the epoch deadline callback (`store.epoch_deadline_callback(...)`):
     - If `cancel.load(Ordering::Relaxed)` -> return `Err(wasmtime::Error::new(HostAbort::Cancelled))`.
     - Else (deadline reached) -> return `Err(wasmtime::Error::new(HostAbort::TimeBudgetExceeded))`.
   - Wrap `StoreLimits` in a thin `TrackedLimits { inner: StoreLimits, memory_exceeded: Arc<AtomicBool> }` implementing `wasmtime::ResourceLimiter`: whenever `inner.memory_growing(...)` returns `Ok(false)` or `Err(_)`, set `memory_exceeded.store(true, Ordering::Relaxed)`.
   - Replace `trap_text(e: &wasmtime::Error)` with structured inspection:
     1. Check `e.downcast_ref::<HostAbort>()` (or `e.chain()` for `HostAbort`).
     2. Check `memory_exceeded.load(Ordering::Relaxed)` -> `"memory budget exceeded"`.
     3. Check `e.downcast_ref::<wasmtime::Trap>()` -> `Trap::OutOfFuel => "fuel budget exceeded"`, `other => format!("the component trapped: {other}")`.
     4. Fallback -> `format!("the component trapped: {e:#}")`.
   - **Zero** `.contains("cancelled")`, `.contains("growing memory")`, or `.contains("time budget")` anywhere!
2. **Cross-repo `weave:fn@1.0` conformance parity (respecting Standing Rule 2):**
   - Because Silk cannot depend on Weave, add identical adversarial scenarios to both `fn-guest` fixtures (and assert byte-identical `fn-guest/src/lib.rs` hash in `silk-wire/tests/contracts.rs` when `WEAVE_CONTRACTS` is present, or a shared conformance spec):
     - normal call + JSON round-trip;
     - deliberate unreachable trap (`Trap::UnreachableCodeReached`);
     - infinite loop -> `time budget exceeded`;
     - cancellation mid-loop -> `cancelled`;
     - allocation over memory cap -> `memory budget exceeded`;
     - filesystem/env/network denial probe (verifying `Sandbox::default()` empty WASI preopens in Weave's `WasmFunctionNode` and grant-only preopens in Silk's `ToolLoader`).
   - Assert **identical error strings** across Weave and Silk for all failure modes.

#### Verification & Acceptance Gates
- `cargo test -p weave-provider --test function` (Weave) and `cargo test -p silk-tools --test wasm` (Silk) both pass all 6 adversarial scenarios.
- `grep -n "growing memory\|memory limit\|time budget exceeded" crates/weave-provider/src/wasm.rs` confirms zero string-matching checks on error text.

---

### W3.3 (`P1-8`) — Fix Python SDK PyPI Import Collision & Drop `rust.py`

- **Repo:** Weave | **Priority:** P1 (Release Blocker before PyPI) | **Effort:** S–M (1 day)
- **Files owned:**
  - `sdk/python/pyproject.toml`
  - `sdk/python/src/weave/` -> rename to `sdk/python/src/weave_node/`
  - `sdk/python/src/weave_node/rust.py` -> **delete** (524 lines duplicating `weave-dev`)
  - `sdk/python/tests/`, `sdk/python/README.md`, `sdk/README.md`
  - `crates/weave-provider/src/process.rs` (update default worker module invocation from `weave.sdk.worker` to `weave_node.worker`, with fallback or clean version bump; also clarify `bundled_python` doc comment to match installer reality)
  - `crates/weave-control/src/native_plugins.rs` (doc comment update)
  - `crates/weave-dev/templates/python/` (update scaffolded Python plugin imports from `from weave.sdk import ...` to `from weave_node import ...`)
  - `.github/workflows/checks.yml` & `.github/workflows/release.yml` (update wheel inspection tests for `weave_node/worker.py` instead of PEP 420 `weave/`)

#### Detailed Design
1. **Rename import package to `weave_node` (distribution name stays `weave-node-py`, bump to `0.3.0`):**
   - Move `sdk/python/src/weave/sdk/*` -> `sdk/python/src/weave_node/*` (regular package with `weave_node/__init__.py`!).
   - Zero collision with PyPI Weights & Biases `weave` — users can `pip install weave weave-node-py` in the same venv and import both cleanly!
   - Update CLI entry point: `weave-node-py = "weave_node.__main__:main"`.
2. **Delete `rust.py` (524 lines):**
   - Remove `scaffold-rust` subcommand from `weave_node.__main__` (or replace with a 5-line message pointing to `weave-dev scaffold --lang rust`).
   - Update `sdk/python/tests/` to drop `rust.py` tests and add an explicit coexistence test simulating a third-party `weave/__init__.py` on `sys.path` proving `import weave_node` still works!
3. **Host worker invocation (`crates/weave-provider/src/process.rs`):**
   - Invoke `python -m weave_node.worker <FILE>`.
   - Update `bundled_python` (`process.rs:89`) doc comment to accurately state: *"Optional: Weave installers ship no bundled Python runtime by default; if an enterprise/custom deployment places a standalone Python at `<app_dir>/runtime/python`, Weave prefers it over `PATH`."* Align `sdk/python/README.md` to say the exact same thing.

#### Verification & Acceptance Gates
- `python -m unittest discover -s sdk/python/tests` passes 100%, including the new mock-W&B `weave/__init__.py` coexistence test.
- Built wheel `weave_node_py-0.3.0-py3-none-any.whl` passes `twine check`, installs into a fresh venv alongside a dummy `weave/__init__.py`, and runs `weave-node-py --help` cleanly.
- `cargo test -p weave-provider -p weave-dev` passes (including Python process worker conformance tests).

---

### W3.4 (`P1-9`) — Docs & Comment Drift Cleanup + CI Guard

- **Repo:** Both (Weave + Silk) | **Priority:** P1 | **Effort:** M (1 day)
- **Files owned:**
  - Weave: `docs/*.md`, `docs/archive/` (new), `crates/weave-silk/src/lib.rs` (doc line 6), `apps/weave-gpui/Cargo.toml` (comment line 23), `apps/weave-gpui/src/main.rs` (doc line 15), `crates/weave-view/src/client.rs` (doc line 74), ~17 Rust doc comments referencing `weave/.../*.py`, `.github/workflows/checks.yml` (add doc-drift grep step)
  - Silk: already largely covered in W2.3; verify zero `rust/Cargo.lock` or submodule comments remain in `xtask` / `docs/`.

#### Detailed Design
1. **Archive pre-Rust docs in Weave:**
   - Move retired Qt/Python plans (`QT_TEST_SEGFAULT_FINDINGS.md`, `WIDGET_INTERACTION_PLAN.md`, `WIDGET_INTERACTION_IMPL.md`, `HEADLESS_CLI_PLAN.md`, `REFACTOR_HANDOVER.md`, `PERF_REFACTOR_PLAN.md`, `CHANGE_NOTES_*.md`, `RULES_FINDINGS_*.md`, `Weave_Custom_Node_Implementation_Guidelines - v6.md`, `Weave Custom Node Rules Short (Contract-First Edition V6).md`) to `docs/archive/` with a one-line banner: `> [!NOTE] Archived: pre-Rust Qt/Python era (see tag legacy-qt-v0.1).`
2. **Update living Rust plans (`RUST_MASTER_PLAN.md`, `SILK_RUST_PLAN.md`, `RUST_CORE_AND_GPUI_REVIEW.md`, `RUST_APP_PLAN.md`, `RUST_UNTANGLE_PLAN.md`, `M7_COMPILER_PLAN.md`, `OKFGRAPH_INTEGRATION_PLAN.md`):**
   - Strip stale `rust/` prefixes from commands and paths (`--manifest-path rust/Cargo.toml` -> root `Cargo.toml`, `rust/crates/...` -> `crates/...`).
   - Update `crates/weave-silk` planned size note (~300 -> actual 4.8k src / 7.2k total), Silk kind count (`38` -> `53`), stdlib count (`~38` -> `39`), and `silk-sandbox` note (handle verification instead of `cap-std`).
3. **Clean Rust code comments:**
   - Fix `apps/weave-gpui/src/main.rs:15` and `crates/weave-view/src/client.rs:74`: replace `python -m weave.control serve --tcp ...` with `weave-control --tcp 127.0.0.1:7341` / `weave-dev serve --tcp 127.0.0.1:7341`.
   - Fix `crates/weave-silk/src/lib.rs:6` and `apps/weave-gpui/Cargo.toml:23`: `38` -> `53`.
   - Rewrite the 17 `weave/.../*.py` comments in `weave-core` / `weave-stdlib` / `weave-numpy` to state "V6 compatibility semantics" instead of pointing to deleted Python files.
4. **Add CI drift guard (`.github/workflows/checks.yml`):**
   - Fail if any non-archive `docs/*.md` contains `rust/Cargo.toml`, `rust/crates/`, or `python -m weave.control`.
   - Fail if any Rust source under `crates/`, `apps/`, `plugins/`, `sdk/rust/` contains `python -m weave.control` or `weave/engine/dataflow.py`.

#### Verification & Acceptance Gates
- The new CI drift guard script runs and exits 0.
- `cargo doc --workspace --no-deps` builds cleanly without broken intra-doc links.

---

## 6. Wave 4 — Core Complexity & Runtime Refactors (P1 Architecture)

**Goal:** Dismantle the top maintainability bottlenecks and bug-prone patterns in both repos, protected by Wave 2's full CI suite.  
**Target duration:** 1.5–2 weeks (4 parallel workers: 2 Weave, 2 Silk — zero overlapping files).

---

### W4.1 (`P1-4`) — Break Up `Control::dispatch` & Split Fat `Session` Trait

- **Repo:** Weave | **Priority:** P1 | **Effort:** L (3–5 days)
- **Files owned:**
  - `crates/weave-control/src/lib.rs`
  - `crates/weave-control/src/methods.rs`
  - `crates/weave-control/src/handlers/` (new module directory: `graph.rs`, `node.rs`, `session.rs`, `plugins.rs`, `fs.rs`, `view.rs`, `events.rs`, `mod.rs`)
  - `crates/weave-control/src/session.rs` (extracted capability traits)
  - Callers implementing `Session`: `crates/weave-control/src/native.rs`, `crates/weave-control/tests/`, `crates/weave-view/tests/`, `crates/weave-silk/src/control.rs`

#### Detailed Design
1. **Handler registry (`handlers/mod.rs`):**
   - Define `struct RpcCtx<'a> { control: &'a mut Control, session: &'a mut dyn Session, params: &'a Fields<'a> }` (or pass `(&mut Control, &mut dyn Session, Fields)`).
   - Define `struct BuiltinMethod { spec: MethodSpec, draft: bool, pre_land: PreLandPolicy, handler: fn(&mut Control, &mut dyn Session, Fields) -> Result<J, RpcError> }` where `PreLandPolicy` encodes the current pre-dispatch synchronization (`None`, `LandAll`, `LandAndAwaitRoots`, `LandAndAwaitUid`, `LandAndResetFlight`).
   - Store all built-in methods in one `static REGISTRY: LazyLock<HashMap<&'static str, BuiltinMethod>>`.
   - `Control::dispatch` shrinks from **954 lines (CC 166)** to **~45 lines (CC ~8)**:
     1. Look up custom namespace prefix (`s.namespace_handler(prefix)`).
     2. Look up built-in method in `REGISTRY` (checking `drafts` flag).
     3. Execute `pre_land` policy & `flight.edited()` (if `!spec.read_only`).
     4. Call `(entry.handler)(self, s, p)`.
   - Split handler implementations cleanly by family: `handlers/graph.rs`, `handlers/node.rs`, `handlers/session.rs`, `handlers/plugins.rs`, `handlers/fs.rs`, `handlers/view.rs`, `handlers/events.rs`.
2. **Capability-sliced `Session` trait (`session.rs`):**
   - Keep `trait Session` lean (core required methods: `graph`, `begin`, `drain_events`, `runs_jobs`, `namespace_handler`).
   - Extract optional capability traits:
     - `trait HistorySession { fn history_step(&mut self, dir: HistoryDir) -> ... }` (collapses `undo`/`redo` clone!).
     - `trait PluginSession { fn plugins_list(...); fn plugins_load(...); fn plugins_reload(...); fn plugins_unload(...); }`
     - `trait FsSession { fn fs_list(...); ... }`
     - `trait ViewSession { ... }`
   - Expose optional accessors on `Session`: `fn plugins(&mut self) -> Option<&mut dyn PluginSession> { None }`, etc.
   - Implementers (`NativeSession`, test fakes) immediately see which capabilities are required vs opt-in.

#### Verification & Acceptance Gates
- Zero behavioral or JSON-RPC schema change: every existing test in `weave-control`, `weave-view`, `weave-gpui`, `weave-dev`, and `weave-silk` passes unmodified (except test-fake `Session` impls updated to capability traits).
- `Control::dispatch` is `< 80` lines with cyclomatic complexity `< 15`.
- `rpc.discover` and MCP `tools/list` return the exact same set of method specs (verify with a snapshot assertion).

---

### W4.2 (`P1-5`) — Make `WeaveWindow::render` Pure (Remove Render Side Effects)

- **Repo:** Weave | **Priority:** P1 (Bug-Prone) | **Effort:** M (2–3 days)
- **Files owned:**
  - `apps/weave-gpui/src/lib.rs` (focusing on `render` lines 5745–5809 + inline editor / dock commit triggers)
  - `apps/weave-gpui/src/dock.rs`
  - `apps/weave-gpui/tests/shell.rs` (add purity / no-mid-gesture-commit regression tests)

#### Detailed Design
1. **Audit the 5 side effects currently inside `WeaveWindow::render` (`lib.rs:5745-5809`):**
   - `observe_window_close(window, cx)` (`:5752`): move to window creation (`WeaveWindow::open` / `cx.observe_window_activation` or one-shot `cx.defer_in(window, ...)` guarded by an explicit init flag, never mutating subscription tables on repeated renders).
   - `close_markdown_edits(window, cx)` (`:5766`): trigger from blur / Escape / selection-change event handlers (`on_blur`, canvas click handler, `InputEvent::Blur`) instead of polling every frame in `render`.
   - `commit_code_edits(window, cx)` (`:5767`) and `commit_text_areas(window, cx)` (`:5768`):
     - First unify their cloned logic into a single generic `commit_pending_editor(...)` helper (eliminating the `L2477`/`L2509` clone).
     - Subscribe to `InputEvent::Blur` / `InputEvent::PressEnter` (and flush pending editors explicitly before `save`, `undo`, `evaluate`, or selection change), removing all RPC mutations from `render`.
   - `sync_dock(window, cx)` (`:5769`): drive `sync_dock` from a `dock_dirty: bool` state updated whenever panels/layout/Silk docks change, flushing via `cx.defer_in(window, ...)` or directly inside `sync(cx)` / mutation handlers rather than mutating dock entities during `render`.
   - `show_title(window)` (`:5803`): only call `window.set_window_title(...)` when the formatted title string actually changes (cache `last_title: String`), triggered from state-change handlers (`sync`, `save`, `open`, `new_session`).
2. **Add a debug invariant:** In `#[cfg(test)]`, assert that a second `render` with no user events issues **0** control RPC calls (`client.call` count delta == 0).

#### Verification & Acceptance Gates
- `cargo test -p weave-gpui` (`app_shell`, `shell`, `remote`, `theme`) and `cargo test -p weave-gpui --features silk --test silk_app_shell --test silk_shell` all pass 100%.
- New test `render_is_pure_and_issues_no_rpc_mutations` passes.

---

### W4.3 (`P1-10`) — Split `AgentLoop::rounds` into Explicit Phases

- **Repo:** Silk | **Priority:** P1 | **Effort:** M (2 days)
- **Files owned:**
  - `crates/silk-core/src/agent_loop.rs`

#### Detailed Design
- Refactor `AgentLoop::rounds` (currently 371 lines, CC 55, 18 returns) into an explicit state-machine loop over three focused helper methods plus a small `RoundState` struct holding round-local accumulators:
  ```rust
  enum StepOutcome<T> {
      Continue(T),
      Retry,
      Stop(RunOutcome),
  }
  ```
  1. `fn prepare_round(&mut self, state: &mut RoundState) -> StepOutcome<ModelRequest>` — cancellation check, limit enforcement, compaction (I9), `PrefixGuard` check (I11).
  2. `fn call_model(&mut self, state: &mut RoundState, req: ModelRequest) -> StepOutcome<ModelReply>` — streaming model call, retry/fallback handling, cost/usage accounting.
  3. `fn run_tools(&mut self, state: &mut RoundState, calls: Vec<ToolCall>) -> StepOutcome<Vec<ToolResult>>` — approval/decision gating, parallel/sequential tool dispatch, hook firing, spill-to-ledger.
  4. `fn settle_round(&mut self, state: &mut RoundState, reply: ModelReply) -> StepOutcome<()>` — reflection, output schema validation, final-answer acceptance vs retry.
- `rounds()` itself becomes a ~35-line linear driver that matches `StepOutcome` cleanly (cyclomatic complexity `< 12`).

#### Verification & Acceptance Gates
- All 40/40 parity scenarios (`crates/silk-core/tests/parity/`) and all `silk-core` + `silk-nodes` tests pass with zero diff.
- `AgentLoop::rounds` is `< 60` lines and cyclomatic complexity `< 15`.

---

### W4.4 (`P1-11`) — Unified Sidecar & Process-Tree Layer

- **Repo:** Silk | **Priority:** P1 | **Effort:** L (3–5 days)
- **Files owned:**
  - `crates/silk-sandbox/src/process.rs` (upgrade `Tree` using `job.rs`'s error-checked `raw_handle()` design)
  - `crates/silk-models/src/job.rs` (delete after migrating callers to `silk_sandbox::process::Tree`)
  - `crates/silk-models/src/llama_pool.rs` -> split into `crates/silk-models/src/llama_pool/{mod.rs, supervisor.rs, router.rs, recovery.rs}`
  - `crates/silk-runtime/src/onnx.rs` -> move `OnnxSidecarManager` into `crates/silk-models/src/onnx.rs` (or a new `crates/silk-sidecars` crate; see decision note below) and re-export from `silk-runtime` for backwards compatibility
  - `crates/silk-mcp/src/transport.rs` (evaluate replacing `process_wrap` with `silk_sandbox::process::Tree` if feature-equivalent, or document why `process_wrap` stays for async stdio child dropping)

#### Detailed Design
1. **One rock-solid `silk_sandbox::process::Tree`:**
   - Fix the verified bug in `silk-sandbox/src/process.rs:159-181`:
     - Add `Tree::attach_raw(raw_handle: RawHandle) -> io::Result<Tree>` (Windows) and `Tree::attach_pgid(pgid: i32) -> Tree` (Unix), plus `configure_command(&mut std::process::Command)` / `configure_tokio_command(&mut tokio::process::Command)` (setting `CREATE_NO_WINDOW` on Windows and `process_group(0)` on Unix).
     - Check every Win32 return value (`CreateJobObjectW`, `SetInformationJobObject`, `AssignProcessToJobObject`) and close the job handle on any error (matching `job.rs:52-77`).
     - Support both graceful shutdown (`SIGTERM` to pgid on Unix; close/wait timeout) and hard tree kill (`SIGKILL` / `TerminateJobObject` + `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` on Drop).
   - Remove `crates/silk-models/src/job.rs` and migrate `llama_pool.rs`, `onnx.rs`, and `silk-sandbox` callers to `silk_sandbox::process::Tree`.
2. **Co-locate sidecar managers (`crates/silk-models` vs `crates/silk-sidecars`):**
   - **Recommended:** Move `OnnxSidecarManager` into a dedicated `crates/silk-sidecars` crate alongside `LlamaPoolManager` (depending on `silk-core`, `silk-sandbox`, `silk-wire`, `tokio`, `reqwest`) — OR move `onnx.rs` next to `llama_pool` inside `silk-models` if avoiding a 16th crate is preferred. Either way, `silk-runtime` becomes a clean composition root (~1.5k LOC instead of 8k) that wires actors together without owning a 2.5k-line process supervisor.
   - Re-export `pub use ...::OnnxSidecarManager;` in `silk-runtime` so external crates (`weave-silk`, `silk-nodes`) require minimal churn.
3. **Split `llama_pool::actor_with` (333 lines, CC 44):**
   - `supervisor.rs`: process spawn, health probe, log rotation, teardown (using `silk_sandbox::process::Tree`).
   - `router.rs`: pure-logic D47 slot affinity, model selection, eviction scoring (unit-testable without spawning processes!).
   - `recovery.rs`: backoff, crash classification, VRAM-OOM recovery state machine (unit-testable without processes!).
   - `mod.rs`: thin `select!` actor delegating to the 3 components.

#### Verification & Acceptance Gates
- `silk-models/src/job.rs` deleted; single Job Object / pgid implementation in `silk-sandbox`.
- New unit tests for `Tree::attach_raw` error handling, `SlotRouter` D47 affinity, and `Recovery` backoff (zero subprocesses needed).
- `cargo test --workspace` + `cargo clippy --workspace --all-targets -- -D warnings` pass in Silk; `cargo test -p weave-silk` passes in Weave after bumping Silk pin.

---

## 7. Wave 5 — Deep Structural De-Godding & Layering (P2 Architecture)

**Goal:** Decompose the remaining large god objects (`Engine`, `WeaveWindow`, `#[derive(Node)]`), fix crate layering inversions (`weave-control` composition root, `weave-provider` → `weave-node`), and simplify `manifest.rs`.  
**Target duration:** 2–3 weeks (done incrementally as standalone PRs).

---

### W5.1 (`P2-1`) — Decompose `Engine`, Add O(1) UID Index & Tombstone Compaction

- **Repo:** Weave | **Priority:** P2 | **Effort:** L (4–5 days)
- **Files:** `crates/weave-core/src/engine.rs` -> `crates/weave-core/src/engine/{mod.rs, topology.rs, scheduler.rs, shape.rs, params.rs}`
- **Design:**
  1. Keep `pub struct Engine` as the public façade with identical public API.
  2. Extract internal subsystems matching the existing contiguous file sections:
     - `Topology`: `nodes: Vec<Option<Node>>`, `wires`, `uid_index: HashMap<Uid, NodeId>` (fixes `find_uid` from **O(n)** to **O(1)**, reducing `graph.apply` batches from O(k·n) to O(k)).
     - `Scheduler`: dirty set, topological sort, `prepare` / `finish` three-step evaluation.
     - `ShapeHost`: dynamic facts, structure updates, hook invocation.
     - `ParamStore`: parameter values, host state, reload migration.
  3. **Tombstone reclamation:** Replace raw `Vec<Option<Node>>` (or add a `free_list: Vec<usize>` + generational `NodeId { index: u32, gen: u32 }` / `slotmap`-style arena) so `remove_node` recycles slots and never leaks unbounded holes across long agent sessions.
- **Gates:** All `weave-core`, `weave-control`, `weave-view`, `weave-gpui`, and `weave-dev` tests pass; add a stress test creating & deleting 10,000 nodes verifying bounded backing-vec capacity and O(1) `find_uid`.

---

### W5.2 (`P2-2`) — Split `WeaveWindow` into Focused Entities & Typed `FieldKey`

- **Repo:** Weave | **Priority:** P2 | **Effort:** L (5–7 days)
- **Files:** `apps/weave-gpui/src/{lib.rs, canvas_pane.rs, inspector_pane.rs, edit_buffer.rs, menu.rs, dock.rs}`
- **Design:**
  1. Introduce `#[derive(Clone, Debug, PartialEq, Eq, Hash)] struct FieldKey { uid: Uid, field: FieldId, part: EditorPart }` replacing every `(String, String, String)` tuple map key.
  2. Extract cohesive sub-controllers / entities out of `WeaveWindow` (shrinking `lib.rs` from 5,831 lines to `< 1,200`):
     - `EditBuffer`: pending text/code/list/markdown inline editors + single generic `commit_edits`.
     - `CanvasPane`: `surface` (436 LOC), `nodes` (376 LOC), selection, gestures, hit-testing.
     - `InspectorPane`: `item_view_for` (227 LOC), form rendering.
     - `MenuController`: table-driven dispatch replacing `menu_run`'s 51-branch `match`.
     - `DockHost`: sidebar & panel sync.
  3. Replace `header_row`'s 10 positional parameters with `struct HeaderRowProps<'a>`.
  4. In `crates/weave-view` (companion cleanup): introduce `struct RouteCtx` for `subway.rs::astar` (13 params -> 2) and `enum Gesture` state machine for `CanvasView::pointer_move`/`pointer_up`.
- **Gates:** Full GPUI suite (`app_shell`, `shell`, `remote`, `theme`, `silk_app_shell`, `silk_shell`) passes 100%.

---

### W5.3 (`P2-3`) — Decouple Catalog Composition from `weave-control`

- **Repo:** Weave | **Priority:** P2 | **Effort:** M (1–2 days)
- **Files:** `crates/weave-control/Cargo.toml`, `crates/weave-host/` (optional) or flip `weave-control` `default = []` and enable features explicitly in `apps/weave-gpui/Cargo.toml`, `crates/weave-dev/Cargo.toml`, `crates/weave-control` binary (`required-features`), and `crates/weave-silk/Cargo.toml`.
- **Design:**
  - **Lowest-churn option (Recommended):** Set `default = []` in `crates/weave-control/Cargo.toml` and add a `full-catalog = ["stdlib", "numpy", "polars", "wasm-fn"]` meta-feature enabled by `weave-gpui`, `weave-dev`, `weave-control`'s `[[bin]]`, and integration tests.
  - Consumers that only need RPC types/client (`weave-view`, `weave-gpui-ext` dev-deps) stop compiling `ndarray`, `realfft`, `statrs`, `calamine`, `rust_xlsxwriter`, and `wasmtime`!
- **Gates:** `cargo tree -p weave-view` shows 0 `ndarray` / `calamine` / `wasmtime`; all workspace tests pass.

---

### W5.4 (`P2-4`) — Invert `weave-provider` → `weave-node` & Deduplicate Declaration Helpers (D3/D4)

- **Repo:** Weave | **Priority:** P2 | **Effort:** M (2–3 days)
- **Files:** `crates/weave-contracts/` (or new `crates/weave-protocol/`), `crates/weave-core/src/declaration.rs`, `crates/weave-view/src/form.rs`, `crates/weave-provider/`, `sdk/rust/weave-node/`
- **Design:**
  1. Quick win first (D3): `weave-view/src/form.rs:245` immediately imports `weave_core::declaration::is_extension_control_kind` (eliminating copy #2).
  2. Extract a zero-heavy-dep `crates/weave-protocol` crate (or feature-gated module inside `weave-contracts`) holding:
     - `is_extension_control_kind` and `canonical_json` (shared by `weave-core` and `weave-node` — eliminates D3 copy #3 and D4!);
     - `Value`, `UiEffect`, `Host`, `FromValue`, C ABI `#[repr(C)]` types (`abi::*`), and process wire framing (`wire::*`).
  3. Both `weave-provider` (host) and `sdk/rust/weave-node` (guest SDK) depend on `weave-protocol`; **remove** `weave-node` from `weave-provider/Cargo.toml`.
  4. Changes to guest ergonomics/macros in `sdk/rust/weave-node` no longer recompile or break the host.
- **Gates:** `cargo tree -p weave-provider` has 0 `weave-node`; `cargo test -p weave-contracts -p weave-core -p weave-provider -p weave-node` passes.

---

### W5.5 (`P2-5` & `P2-6`) — IR-Based `#[derive(Node)]` & Serde-Driven `manifest.rs`

- **Repo:** Weave | **Priority:** P2 | **Effort:** M (2–3 days)
- **Files:** `sdk/rust/weave-node-macros/src/lib.rs` (split into `parse.rs`, `ir.rs`, `codegen.rs`), `crates/weave-plugin/src/manifest.rs`
- **Design:**
  1. **`weave-node-macros`:** Replace 630-line `expand` (CC 122, nesting 15) + 212-line `parse_field_attr` (CC 62) with a clean 2-pass pipeline:
     - `parse.rs`: parse attributes into typed `struct NodeIr { fields: Vec<FieldIr>, controls: Vec<ControlIr>, ... }` using `syn::meta::parser` (or `darling`).
     - `codegen.rs`: small focused token-stream emitters (`emit_declaration`, `emit_extract_inputs`, `emit_apply_outputs`).
  2. **`weave-plugin/src/manifest.rs`:** Replace 285-line hand-written TOML walker (`parse`, CC 65) with `#[derive(Deserialize)]` structs (`#[serde(deny_unknown_fields)]`) + a pure `validate(&RawManifest) -> Vec<Finding>` pass that emits the exact same WL diagnostic codes.
- **Gates:** All `weave-node-macros`, `weave-node`, `weave-plugin`, and `weave-provider` conformance tests pass with identical WL findings and identical generated declaration hashes.

---

## 8. Wave 6 — Concurrency Polish, Deduplication & Coverage Visibility (P2 Hygiene)

**Goal:** Eliminate remaining medium/low clone families, bound non-Silk live channels, harden `SilkRuntime` shutdown/visibility, and publish coverage metrics.  
**Target duration:** 1 week (small, independent PRs).

| Item | Repo | Effort | Concrete Target & Fix | Acceptance Gate |
|---|---|---|---|---|
| **W6.1 (`P2-7`)** | Weave | S | **Bound/coalesce non-Silk live channels:** In `crates/weave-control/src/flight.rs:97-98`, replace unbounded `mpsc::channel()` with a per-`(NodeId, DisplayKey)` coalescing mailbox or bounded `sync_channel` with drop-oldest for progress/display effects (matching `weave-silk/src/live.rs`). | Stress test emitting 100k progress updates before `Flight::step` stays bounded in memory and delivers latest state. |
| **W6.2 (`P2-8`, D5)** | Weave | M | **Unify `on_action` / `on_finished` hook plumbing:** Introduce `enum HookKind { Action { name, payload }, Finished { outputs } }` in `weave-provider/{wasm,library,process}.rs`, `sdk/rust/weave-node/{lib,library,wasm}.rs`, and `sdk/python/src/weave_node/worker.py`. Halves 7 near-identical clone pairs. | Full provider & Python worker conformance suite passes. |
| **W6.3 (`P2-9`)** | Silk | M | **Eliminate Silk node, MCP, and GPUI clone families:** (a) Generic `LoaderKernel<M: LoaderModel>` for `{classifier,embedder,reranker}_loader.rs`; (b) `descriptor_node!` macro for the 4+3+2 descriptor `compute` clones; (c) `McpSession::paged_list::<T>` in `silk-mcp/src/session.rs:468-502`; (d) `BackendBound<T>` subscription helper in `silk-gpui`. | All 53 Silk node contract tests + `silk-mcp` + `silk-gpui` tests pass. |
| **W6.4 (`P2-10` & `P2-14`)** | Silk | S–M | **Generic SSE stream & ONNX route extractor:** (a) Generic `sse_stream(req, decode)` in `silk-models/src/providers.rs` unifying `Anthropic`/`Gemini`/`Ollama::stream`; (b) `ModelRef` extractor in `bins/silk-onnx-serve/src/routes.rs` merging `rerank`/`view_rerank`, `embeddings`/`view_embeddings`, `systemone_answer`/`view_systemone`. | Provider streaming tests & `silk-onnx-serve` route tests pass. |
| **W6.5 (`P2-11`)** | Silk | S | **`SilkRuntime` encapsulation & feature-gated test fakes:** (a) Change `pub rt: Handle` (`silk-runtime/src/runtime.rs:216`) to `pub(crate)` with tracked `spawn` helpers; (b) Guard `shutdown_blocking` (`:891`) with `Handle::try_current()` (falling back to a dedicated helper thread + channel wait instead of panicking on a tokio worker thread); (c) Gate `silk-core::fake` and `silk-models::testing` behind `#[cfg(any(test, feature = "testing"))]`. | New test calling `shutdown_blocking` from inside a `tokio::test` runtime succeeds without panicking; release builds exclude fake modules. |
| **W6.6 (`P2-12` & `P2-13`)** | Both | S | **Enum string-table derives & micro-dedups:** Adopt `strum::IntoStaticStr`/`EnumString` (or macro) for `EventType`/`PoolState`/`Role`/`NodeState`/`CompileTarget`; deduplicate `native_decl` (`weave-core`), `table()` (export from `weave-stdlib`), `kind_of`/`status_glyph`/`model_stem` (Silk), `compile_m7*` test helpers (`crates/weave-dev/tests/common/mod.rs`), `wit_value_{10,11,13}` macro (`weave-provider/src/wasm.rs`), and `cb_display`/`cb_stream` (`library.rs`). | Workspace tests & clippy clean; clone count drops >50%. |
| **W6.7 (`P2-15`)** | Both | S | **Code coverage reporting:** Add a weekly / manual `cargo llvm-cov` workflow job on Ubuntu in both Weave and Silk publishing per-crate line/branch coverage summaries (surfacing any untested modules in `weave-array`, `weave-lint`, `weave-node-macros`, etc.). | Workflow runs cleanly and emits per-crate coverage report. |

---

## 9. Release & Version Coordination Checkpoints

Because Weave pins Silk by git tag (`crates/weave-silk/Cargo.toml` currently pins `v0.3.0`) and Weave itself has not yet cut its first Rust release tag (`Cargo.toml` is still `0.1.0`):

1. **After Wave 1 + Wave 2:**
   - Tag **Silk `v0.3.1`** (or `v0.4.0` given Python tree removal — **`v0.4.0` recommended** so downstream consumers know the legacy Python package is gone) with P0-2, P0-3, and P1-1 landed.
   - Bump Weave's `crates/weave-silk/Cargo.toml` pin to Silk `v0.4.0`.
   - Verify 100% green 3-OS `rust-ci` + `compiler-gates` + `checks` on Weave and `rust` + `okf-live` on Silk.
2. **After Wave 3 (Python SDK `weave_node` rename + TS SDK unification + `weave:fn` parity + docs cleanup):**
   - Bump Weave workspace version in root `Cargo.toml` from `0.1.0` -> **`0.2.0`** (or **`0.3.0`** to align with Silk) and `sdk/python` to **`0.3.0`**.
   - Cut and push the first Rust Weave release tag (`v0.2.0` / `v0.3.0`), exercising `.github/workflows/release.yml` (native bundles + `weave_node_py` wheel/sdist + `SHA256SUMS.txt`).
3. **Waves 4–6:** Ship iteratively as `v0.x.y` maintenance/architecture releases behind the complete CI suite, with zero user-facing breaking changes.

---

## 10. Quick-Reference Orchestration Blueprint (Ready for Parallel Workers)

If executing via Orca `/orchestration` (Mistral Vibe workers), the first two waves decompose into **7 completely conflict-free worker tasks**:

| Wave | Worker | Repo | Scope | Primary Gate |
|---|---|---|---|---|
| 1 | `w1-tcp-hardening` | Weave | W1.1 (`server.rs`, `bin/weave-control.rs`, `weave-dev/src/main.rs`, `weave-view/src/client.rs`) | 6 new TCP security tests + `weave-control`/`weave-view`/`weave-dev` green |
| 1 | `w1-specs-cache-flake` | Weave | W1.4 + W1.5 (`methods.rs`, `lib.rs` spec lookups, `control.rs` `min_live_hz`) | Zero-alloc spec lookups + `control.rs` macOS timing test green |
| 1 | `w1-silk-ci-gates` | Silk | W1.2 (`.github/workflows/rust.yml`, `xtask/src/main.rs`, `silk-wire/tests/contracts.rs`) | Strict `xtask pins --weave` + non-skipping contract hash test + `cargo tree` gate |
| 1 | `w1-silk-sandbox-fix` | Silk | W1.3 (`silk-sandbox/src/sandbox.rs` `open_write`/`open_append` + symlink tests) | Dangling-symlink test proves target file is never created |
| 2 | `w2-weave-pins` | Weave | W2.1 (root `Cargo.toml` + 4 crate manifests) | Exact `gpui-kit`/`lace` workspace pins + headless `default-members` |
| 2 | `w2-weave-ci-parity` | Weave | W2.2 (`.github/workflows/rust-ci.yml`, `checks.yml`, `deny.toml`, any lint fixes) | `fmt` + workspace `clippy` + all crates + GPUI `shell`/`silk_shell` + `cargo-deny` + TS/C SDK gates |
| 2 | `w2-silk-retire-python` | Silk | W2.3 (remove `functions/`, `nodes/`, `widgets/`, `tests/`, `pyproject.toml`, `weave-plugin.toml`, `checks.yml`; rewrite `README.md`; archive docs) | 0 legacy Python files; Rust workspace + parity golden tests 100% green |

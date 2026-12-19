# 10: Consolidated Improvement Plan v2 (Weave + Silk)

**Date:** 2026-12-08  
**Supersedes:** [08-IMPROVEMENT-PLAN.md](08-IMPROVEMENT-PLAN.md) (incorporates every amendment from [09-IMPROVEMENT-PLAN-AMENDMENTS.md](09-IMPROVEMENT-PLAN-AMENDMENTS.md) plus live execution of all five §A9 checks)  
**Verified baselines:**
- **Weave:** `main` / `dev_rustify` @ `7fb4a28` (`D:\User\Documents\Python\Weave`)
- **Silk:** `main` / `dev_rustify` @ `bac950c` (tag `v0.3.0`, `D:\User\Documents\Python\Silk`)
- **Source analysis:** `00-INDEX.md` through `09-IMPROVEMENT-PLAN-AMENDMENTS.md` in this directory.

This is the single authoritative, execution-ready v2 engineering plan. Every design flaw caught during review has been fixed, every open check in `09` §A9 has been run against the live repositories, and every unscheduled item from `03`–`06` (`09` §A8) has been placed in a concrete wave with disjoint worker ownership and hard gates.

---

## 1. Consolidated Verification Audit (incl. §A9 Live Checks)

All 15 ranked findings from `00-INDEX.md` are verified against Weave `7fb4a28` and Silk `bac950c`. Below is the complete, reconciled set of verified facts — including the 5 live checks that `09` §A9 deferred to workers, all resolved up front here so worker specs are final:

### 1.1 Resolved §A9 Open Checks (Verified Live)

| Check (`09` §A9) | Live Result on `7fb4a28` / `bac950c` | Impact on v2 Plan |
|---|---|---|
| **A9-1:** `RpcError` code collisions in `-32000..-32099` | **COLLISION FOUND!** Existing codes in `crates/weave-control/src/lib.rs:90-107`: `PARSE = -32700`, `DOCUMENT = -32000`, `REFUSED = -32001`, `NODE = -32002`, `REVISION = -32003`, `UNSUPPORTED = -32004`. | v1's `-32001`/`-32003` would have collided with `REFUSED` and `REVISION`. v2 assigns **`UNAUTHORIZED = -32005`** and **`TRANSPORT_FORBIDDEN = -32006`** and records them in `weave-contracts` (W1.2). |
| **A9-2:** `cargo tree -p silk-runtime / silk-nodes -e normal -i ort` | **VERIFIED ABSENT:** `ort` does not match any package in either `silk-runtime` or `silk-nodes` normal dep trees. | Asserting 0 `ort`/`ort-*` via `cargo tree -e normal --target all` is true today and immediately enforces Standing Rule 3 in Silk CI (W1.3). |
| **A9-3:** `observe_window_close` in `apps/weave-gpui/src/lib.rs` | **CONFIRMED LAZY ONE-SHOT:** `window_closed: Option<Subscription>` (`L618`, `None` at `L1039`, cleared on extension reload at `L1245`, registered only when `is_none()` at `L5751-5752`). | Not a per-frame side effect; either move into `add_window` constructor or keep as an explicit documented one-shot hook. Focus W4.2 on the actual per-frame mutations (`L5766-5769`, `L5803`). |
| **A9-4:** `sdk/ts/package.json` `typescript` devDependency | **CONFIRMED PRESENT:** `devDependencies` already has `"@types/node": "^22"` and `"typescript": "^5.8"`, with `"scripts": { "test": "node --test tests/worker.test.mjs", "check": "tsc --noEmit -p tsconfig.json" }`. | CI `ts-sdk` job can run `npm install --no-audit --no-fund && npm run check && npm test` directly (W2.2). |
| **A9-5:** Tests relying on TCP surviving `-32700` | **ZERO FOUND** across `weave-control`, `weave-view`, and `weave-gpui`. | Closing TCP connections immediately on framing/parse errors (`-32700`) breaks zero existing tests (W1.2). |

### 1.2 Additional Reconciled Facts (Verified Live)

| Area | Verified Ground Truth | Plan Adjustment |
|---|---|---|
| **Formatting baseline** | Weave `cargo fmt --all --check` currently reports **1,426** diff hunks; Silk reports **0**. | **Step 0** runs one standalone `cargo fmt --all` commit on Weave *before* cutting any Wave 1 branch, preventing merge chaos when W2.2 enables `cargo fmt --check`. |
| **TCP callers & double parse** | `listen_tcp` has **2** non-test callers (`bin/weave-control.rs:79`, `weave-dev/src/main.rs:395`). `control_message` (`server.rs:236`) parses every non-subscribe line twice; both `Protocol::Control` and `Protocol::Mcp` currently stay open after `-32700`. | Change `listen_tcp` directly (no permissive legacy overload); authenticate BOTH Control (`session.hello`) and MCP (`initialize` `_meta["weave/token"]`); single-parse via `Control::handle_value(&J)` (W1.2). |
| **Specs rebuilds** | `call` (`lib.rs:1194`) and `dispatch` (`lib.rs:1247`) rebuild `specs()` on every request (plus `is_draft` at `:1205`). `is_builtin_namespace` (`:188`) only runs at namespace registration time (not hot path). | Cache specs in `LazyLock` (W1.1); don't claim `is_builtin_namespace` as a hot-path win. |
| **Sandbox write races** | `open_write` (`sandbox.rs:391-405`) has create-before-verify on leaf AND parent-directory swap windows; `write_atomic` (`:368-385`) also has a parent-swap window before `rename`. Blind `remove_file(&r.path)` after failed `verify` can delete a victim file outside the grant! | Land safe `create_new`-first + `O_NOFOLLOW`/`FILE_FLAG_OPEN_REPARSE_POINT` + handle-only cleanup (Windows) in W1.4 (P0), followed by full directory-handle (`openat`/`cap-std`) write-path rewrite in W4.4. |
| **Process trees & `process-wrap`** | `silk-sandbox/src/process.rs:159-181` ignores Job Object errors and opens by PID; `silk-models/src/job.rs:41-78` checks errors, yet 3 of 4 callers discard them with `.ok()` (`llama_pool.rs:512`, `onnx.rs:1576,1939`); BOTH attach **after** spawn (leaving a grandchild escape window). `silk-mcp/Cargo.toml:24` ALREADY depends on `process-wrap = "10"`. `silk-models` → `silk-sandbox` is acyclic. | Standardise on `process-wrap` inside `silk-sandbox::process::Tree` (suspend/assign/resume on Windows, process group on Unix), fail **closed** for agent-run commands (`node_dev`, `toolchain`), explicit log policy for sidecars, and explicit **detached** mode for `silk-okf/src/daemon.rs:287` (W4.4). |
| **`weave-silk` uses of `runtime.rt`** | `weave-silk` reads `runtime.rt` in **10** places (`compiled.rs:481`, `control.rs:542,553,574,588,602,616,632,686`, `runtime.rs:250`). | Encapsulating `rt` requires a **two-release** Silk migration (add `handle()` + deprecate `pub rt`, switch Weave, then restrict to `pub(crate)`) (W6.5). |
| **Python SDK (`sdk/python`)** | PEP 420 `weave` namespace causes two distinct failures with PyPI W&B `weave`: separate `sys.path` entries break `import weave.sdk` (`ModuleNotFoundError`), while merged `site-packages` executes W&B's heavy `weave/__init__.py` on every worker start. `process.rs:281` invokes `["-m", "weave.sdk.worker"]`. | Rename import package to `weave_node` (`0.3.0`), delete `rust.py` (524 lines), add a **one-minor-release fallback probe** in `process.rs` for existing `weave-node-py` 0.2 users, and test both `sys.path` layouts (W3.3). |
| **Parity scenario count** | `crates/silk-core/tests/parity/scenarios.json` contains **42** scenarios (not 40). | Reference "all scenarios in `scenarios.json` (42)" in W2.3 and W4.3; update `crates/silk-core/tests/parity.rs:6` comment. |
| **`Engine::find_uid` & `NodeId`** | `Document::resolve` (`document.rs:337`) ALREADY keeps a `HashMap<String, NodeId>` with UID validation. `Engine::find_uid` has only **4** call sites total (2 tests + `persist.rs:485,513`). `NodeId(pub u32)` is public API across 5 crates; slot reuse without generations would silently mis-wire `Flight` and `weave-silk`. | Do NOT add a redundant UID index or un-generationed free list to `Engine`. Compact tombstones only at load/save time (or adopt a generational `NodeId` migration explicitly) (W5.1). |
| **`apps/weave-gpui/src/lib.rs` LOC** | `#[cfg(test)]` starts at line 5812 (only 19 lines), so **5,811 of 5,831 lines** are production code (correcting `07-METRICS.md`'s footnote). | High priority on W4.2 (pure `render`) and W5.2 (`WeaveWindow` split). |
| **`conform_backend` location** | `crates/weave-provider/src/conform.rs:318` (not `weave-dev`, correcting a minor typo in `09` §A8). | Scheduled cleanly in W6.2 alongside `weave-provider` hook unification. |

---

## 2. Execution Strategy, Wave Map & Ordering

```mermaid
flowchart LR
  S0["Step 0<br/>Weave cargo fmt --all"] --> W1["Wave 1 (P0)<br/>Specs/Live-Push, TCP Security,<br/>Silk CI Gates, Sandbox Leaf Fix<br/>→ Tag Silk v0.3.1"]
  W1 --> W2["Wave 2 (P1 Foundations)<br/>Shared Pins, Full Weave CI,<br/>Silk Python Retirement<br/>→ Tag Silk v0.4.0"]
  W2 --> W3["Wave 3 (P1 Surfaces)<br/>TS Runtime, weave:fn Spec,<br/>Python weave_node, Docs<br/>→ Tag Weave v0.2.0"]
  W3 --> W4["Wave 4 (P1 Core Refactors)<br/>Control Registry, Pure render,<br/>AgentLoop, ProcessTree + Dirfd"]
  W4 --> W5["Wave 5 (P2 Architecture)<br/>Engine/Doc, WeaveWindow,<br/>weave-host, weave-protocol, Macros"]
  W5 --> W6["Wave 6 (P2 Hygiene)<br/>Stream-Safe Channels, Clones,<br/>Runtime Encap, Coverage"]
```

**Strict engineering rules across all waves:**
1. **Format first (Step 0):** Land `cargo fmt --all` on Weave *before* cutting any Wave 1 branch.
2. **Never hold a security fix for a cleanup:** Tag **Silk `v0.3.1`** right after Wave 1 (W1.3 + W1.4), *before* Wave 2's 88k-line Python retirement (`v0.4.0`).
3. **CI before refactors:** Wave 2 brings Weave CI to full parity (without breaking the headless no-Silk rule) before Waves 4–5 touch `Control::dispatch`, `WeaveWindow`, `Engine`, `AgentLoop`, or sidecars.
4. **Zero file conflicts between concurrent workers:** Within Weave Wave 1, W1.1 lands first and W1.2 rebases on it (both touch `crates/weave-control/src/lib.rs` and `tests/control.rs`). All other intra-wave workers own strictly disjoint files.

---

## 3. Step 0 — Formatting Baseline (Pre-Wave 1)

- **Repo:** Weave only (Silk is already 0 diffs under `cargo fmt --all --check`)
- **Effort:** 15 minutes
- **Action:**
  1. Run `cargo fmt --all` on Weave `main` / `dev_rustify`.
  2. Commit as a single pure-formatting commit (`chore(fmt): format Rust workspace with rustfmt`), verify `cargo test -p weave-contracts -p weave-core` still builds cleanly, and push.
  3. All Wave 1 Weave branches cut from this commit.

---

## 4. Wave 1 — Security, Broken Guarantees & Hot-Path Perf (P0)

**Target duration:** 2–3 days.  
**Weave ordering:** Land **W1.1** first, then rebase **W1.2** on it.  
**Silk ordering:** Run **W1.3** and **W1.4** in parallel, then tag **Silk `v0.3.1`** and bump Weave's pin.

---

### W1.1 (`P0-4` + CI Live-Push Fix + D3 Quick Win) — Spec Cache, Relative Live-Push Test & Extension Kind Dedup

- **Repo:** Weave | **Priority:** P0 | **Effort:** S (≤ ½ day)
- **Files owned:**
  - `crates/weave-control/src/methods.rs`
  - `crates/weave-control/src/lib.rs` (`specs()`, `is_builtin_namespace()`, `call()`, `dispatch()` lookup sites)
  - `crates/weave-control/tests/control.rs` (`min_live_hz` / `server_serve_pushes_node_live_events_at_20hz_without_polling_graph_start`)
  - `crates/weave-view/src/form.rs` (D3 quick win: 2-line import swap)

#### Detailed Design
1. **Zero-allocation `LazyLock` method catalogue (`methods.rs` + `lib.rs`):**
   - Build static tables once:
     - `STABLE_SPECS: LazyLock<Vec<MethodSpec>>` + `STABLE_INDEX: LazyLock<HashMap<&'static str, usize>>`
     - `DRAFT_SPECS: LazyLock<Vec<MethodSpec>>` + `DRAFT_INDEX: LazyLock<HashMap<&'static str, usize>>`
     - `BUILTIN_NS: LazyLock<HashSet<&'static str>>` (convenience; note `is_builtin_namespace` only runs at registration time, not per request).
   - Provide `pub fn is_draft(name: &str) -> bool` and `pub fn is_mutating(name: &str, drafts: bool) -> bool` (O(1), zero allocations).
   - Replace `self.specs().iter().any(|m| m.name == method && !m.read_only)` at `lib.rs:1194` and `lib.rs:1247` with `methods::is_mutating(method, self.drafts)`.
   - `Control::specs()` still returns cloned `Vec<MethodSpec>` for `rpc.discover` / MCP `tools/list`.
2. **Fix the macOS CI live-push flake WITHOUT weakening the test (`tests/control.rs:939-948,1150-1192`):**
   - Do **not** drop `min_live_hz()` to 3.5 Hz.
   - Instead, separate **push correctness** from **local wall-clock rate**:
     - Always assert **relative to emitted work**: the test kernel emits `K` progress steps during compute; assert that `live_events.len() >= min_expected_before_eval` (e.g. `>= 5` distinct strictly-increasing progress values `< 100` arriving **before** `evaluated`, with zero polling) AND final `progress == 100`. This proves real mid-compute streaming push on every OS regardless of VM timer coalescing!
     - Keep the strict `>= 20.0 Hz` rate assertion when `std::env::var_os("CI").is_none()` (local hardware), rather than playing whack-a-mole with an arbitrary CI Hz floor.
3. **D3 quick win (`crates/weave-view/src/form.rs:245`):**
   - Delete the duplicate `is_extension_control_kind` body in `weave-view/src/form.rs` and re-export/call `weave_core::declaration::is_extension_control_kind`.

#### Verification & Acceptance Gates
- Unit test verifying `methods::is_mutating(name, drafts)` and `methods::is_draft(name)` agree 100% with `Control::specs()` for every registered method (with drafts off and on). No wall-clock `< 2 ms` micro-benchmark.
- `cargo test -p weave-control -p weave-view` passes cleanly (including 10 consecutive runs of `server_serve_pushes_node_live_events_at_20hz_without_polling_graph_start`).

---

### W1.2 (`P0-1`) — Harden Weave's TCP Control Server (Rebase on W1.1)

- **Repo:** Weave | **Priority:** P0 (Security) | **Effort:** M (1–2 days)
- **Files owned:**
  - `crates/weave-control/src/server.rs`
  - `crates/weave-control/src/lib.rs` (add `RpcError::UNAUTHORIZED`, `RpcError::TRANSPORT_FORBIDDEN`, `Control::handle_value(&mut self, s: &mut dyn Session, msg: &J)`)
  - `crates/weave-control/src/bin/weave-control.rs`
  - `crates/weave-dev/src/main.rs`
  - `crates/weave-view/src/client.rs` (optional auth token in `LineClient` / TCP connect)
  - `apps/weave-gpui/src/main.rs` (pass optional `--connect-token` / `WEAVE_CONTROL_TOKEN`)
  - `crates/weave-contracts/` (document `-32005` and `-32006` in the control contract)
  - `crates/weave-control/tests/control.rs`, `crates/weave-view/tests/view.rs`, `apps/weave-gpui/tests/shell.rs` (update test helpers to pass loopback `TcpConfig`)

#### Detailed Design
1. **Replace `listen_tcp` directly (2 non-test callers + 3 test helpers; no permissive legacy signature):**
   - Define:
     ```rust
     pub struct TcpConfig {
         pub addr: String,
         pub allow_remote: bool,
         pub token: Option<String>,
         pub max_line_bytes: usize,   // default: 16 * 1024 * 1024
         pub max_connections: usize,  // default: 32
         pub allow_plugins: bool,     // default: false
         pub allow_namespaces: Vec<String>, // default: empty
     }
     ```
   - Resolve `addr` via `ToSocketAddrs`; refuse any non-loopback address unless `allow_remote == true` (`PermissionDenied`).
   - CLI flags on `weave-control` and `weave-dev serve`: `--allow-remote`, `--token <TOKEN>` / `--token-file <PATH>` / `WEAVE_CONTROL_TOKEN`, `--no-auth` (refused if `--allow-remote` is set), `--allow-tcp-plugins`, `--allow-tcp-silk`.
2. **Per-launch token file & dual-protocol authentication (Control + MCP):**
   - When CLI starts TCP without `--token` / `WEAVE_CONTROL_TOKEN` / `--no-auth`, generate 32 CSPRNG bytes (hex-encoded) and write to a per-process token file under:
     - Unix: `$XDG_RUNTIME_DIR/weave/control-<pid>.token` (mode `0600`, fallback `$HOME/.local/state/weave/` mode `0700`/`0600`);
     - Windows: `%LOCALAPPDATA%\Weave\control-<pid>.token` (inherits per-user ACL).
     - Print the **token file path** (never the raw token) to stderr. Remove the token file on clean shutdown.
   - Add `transport: Transport` (`Transport::Local` for stdio/pipes, `Transport::Tcp`) and `authenticated: bool` (`true` for `Local` or when `token.is_none()`, `false` for `Tcp` with token) to `Conn` in `server.rs`.
   - **Authentication handshake before any other method on TCP:**
     - `Protocol::Control`: first message MUST be `session.hello` with `params.token` matching via constant-time comparison.
     - `Protocol::Mcp`: first message MUST be `initialize` carrying `params._meta["weave/token"]` matching via constant-time comparison (preserves full MCP lifecycle compliance for generic MCP clients!).
     - Any other method or wrong token returns **`RpcError::UNAUTHORIZED` (`-32005`)** and **immediately closes the TCP connection**.
3. **Collision-free error codes & capability scoping:**
   - Add to `RpcError` (`lib.rs`):
     - `pub const UNAUTHORIZED: i64 = -32005;`
     - `pub const TRANSPORT_FORBIDDEN: i64 = -32006;`
     (avoiding existing `-32000..-32004`). Document both in `weave-contracts`.
   - On `Transport::Tcp`, reject `plugins.load`, `plugins.reload`, `plugins.unload` unless `allow_plugins == true`, and reject custom namespaces (`silk.*`, etc.) unless the prefix is in `allow_namespaces`, returning **`-32006`**.
4. **Cross-protocol HTTP smuggling defence & bounded framing (both Control and MCP):**
   - Replace `BufReader::lines()` (`server.rs:286`) with a per-line bounded byte reader using `reader.by_ref().take((max_line_bytes + 1) as u64).read_until(b'\n', &mut buf)` (re-created **for every line**, never once per connection!):
     - If `buf.len() > max_line_bytes`: close TCP connection immediately without queueing.
     - Convert via `std::str::from_utf8(&buf)`: on invalid UTF-8, close TCP connection immediately.
   - On `Transport::Tcp`, strip leading ASCII whitespace (reject or strip UTF-8 BOM explicitly — reject BOM on TCP to keep framing strict) and verify the first byte is `b'{'` (reject `[` since JSON-RPC batches are not implemented, and reject all HTTP verbs `GET `, `POST `, `PUT `, `DELETE `, `HEAD `, `OPTIONS `, `PATCH `, `CONNECT `, `TRACE `). Any failure immediately closes the socket with zero reply.
   - Close TCP connections on **any** `-32700` JSON parse error (verified zero existing tests rely on staying open).
   - Track active TCP connections in `Arc<AtomicUsize>` with a RAII `Drop` guard in the reader thread; drop excess sockets in the accept loop before spawning any threads.
5. **Eliminate double JSON parse:**
   - Add `Control::handle_value(&mut self, s: &mut dyn Session, msg: &J) -> Option<J>` and implement `handle_text` on top of it. `Server::control_message` parses the line **once** and passes `&msg` to `handle_value`.

#### Verification & Acceptance Gates
- 7 new tests in `crates/weave-control/tests/control.rs`:
  1. `tcp_refuses_non_loopback_without_allow_remote` (`0.0.0.0:0` -> `PermissionDenied`).
  2. `tcp_control_requires_session_hello_token` (missing/wrong token returns `-32005` and closes; valid token authenticates).
  3. `tcp_mcp_requires_initialize_meta_token` (MCP `initialize` without `_meta["weave/token"]` returns `-32005` and closes; valid `_meta["weave/token"]` authenticates and completes MCP init).
  4. `tcp_rejects_http_post_smuggling_on_control_and_mcp` (HTTP POST carrying a valid JSON-RPC body disconnects on line 1 without executing the body on **both** protocols).
  5. `tcp_enforces_per_line_max_bytes_and_invalid_utf8` (oversized line closes; multiple valid lines whose sum exceeds `max_line_bytes` succeed — proving `take` is per-line!).
  6. `tcp_enforces_connection_cap` (excess connections rejected without leaking count after earlier clients disconnect).
  7. `tcp_blocks_plugins_load_and_namespaces_by_default` (`-32006` over TCP, succeeds when opted in and always over stdio/local).
- `cargo test -p weave-control -p weave-view -p weave-dev` and `cargo test -p weave-gpui --test shell` pass.

---

### W1.3 (`P0-2`) — Restore Silk's Cross-Repo CI Gates, `xtask` & Hygiene Tree Gate

- **Repo:** Silk | **Priority:** P0 (Broken Standing Rule 2 Guarantee) | **Effort:** S (≤ ½ day)
- **Files owned:**
  - `.github/workflows/rust.yml`
  - `xtask/src/main.rs`
  - `crates/silk-wire/tests/contracts.rs`

#### Detailed Design
1. **`.github/workflows/rust.yml`:**
   - Set `WEAVE_REF: main`.
   - Remove `continue-on-error: true` on `Fetch Weave's lock file and contracts` (line 36).
   - Update `sparse-checkout` (lines 42–44) to:
     ```yaml
     Cargo.lock
     crates/weave-contracts/contracts
     ```
     *(Note: W3.2 places the shared `weave:fn` conformance spec inside `crates/weave-contracts/contracts/weave-fn/1.0/conformance.json`, so this sparse path already covers Wave 3 with no second CI edit!)*
   - Set `WEAVE_CONTRACTS: ${{ github.workspace }}/weave-src/crates/weave-contracts/contracts`.
   - Replace the warning fallback in `pins` (lines 86–91) with:
     ```bash
     test -f weave-src/Cargo.lock
     cargo xtask pins --weave weave-src/Cargo.lock
     ```
   - Add a `dependency hygiene` step using `cargo tree -p <pkg> -e normal --target all --prefix none`:
     - Assert `silk-runtime` and `silk-nodes` link 0 of `^(ort|ort-.*|gpui|gpui-.*|lace|lace-.*|pyo3|pyo3-.*|lbug|rusqlite|libsqlite3-sys|llama.*)$`. (Verified live in A9-2: `ort` is genuinely absent from both today; `lbug`/`rusqlite` act as regression guards.)
2. **`xtask/src/main.rs:318-328`:**
   - Change fallback to `repo_root().join("../Weave/Cargo.lock")` and fix the stale submodule comment.
   - When `CI` is set (and `SILK_OFFLINE` != `"1"`), exit 1 if no Weave lockfile is found.
3. **`crates/silk-wire/tests/contracts.rs:58-72`:**
   - Fix sibling fallback path to **`../../../Weave/crates/weave-contracts/contracts`** (3 levels up from `Silk/crates/silk-wire`, NOT 4!).
   - Strictness logic:
     - If `WEAVE_CONTRACTS` env var is set and `!weave.is_dir()` -> **panic with clear developer message** (`WEAVE_CONTRACTS={...} does not exist`).
     - Else if `std::env::var_os("CI").is_some()` and `std::env::var("SILK_OFFLINE").as_deref() != Ok("1")` and `!weave.is_dir()` -> **panic** (CI must never skip silently).
     - Else if `!weave.is_dir()` (local offline dev without sibling Weave) -> `eprintln!` and return.

#### Verification & Acceptance Gates
- `cargo xtask pins --weave D:\User\Documents\Python\Weave\Cargo.lock` exits 0 with pin parity confirmed.
- `WEAVE_CONTRACTS=D:\User\Documents\Python\Weave\crates\weave-contracts\contracts cargo test -p silk-wire --test contracts` runs hash checks (zero "skipped").
- Negative tests:
  - `CI=1 WEAVE_CONTRACTS=/nonexistent cargo test -p silk-wire --test contracts` -> **fails**.
  - `WEAVE_CONTRACTS=/nonexistent cargo test -p silk-wire --test contracts` -> **fails** with clear path error.
- GitHub Actions `rust.yml` passes with zero `::warning::` annotations.

---

### W1.4 (`P0-3`) — Close Silk Sandbox `open_write` Leaf Escape Safely (P0 Narrow Fix)

- **Repo:** Silk | **Priority:** P0 (Security) | **Effort:** S (≤ ½ day)
- **Files owned:**
  - `crates/silk-sandbox/src/sandbox.rs`
  - `crates/silk-sandbox/tests/` (symlink & victim-preservation regression tests)

#### Detailed Design
> **Security discipline (from `09` §A2.3):** Never call `remove_file(&r.path)` after a failed `verify` on a `create(true)` open — that can delete a pre-existing victim file outside the grant if a parent directory was swapped!

1. **Two-phase open in `Sandbox::open_write` (`sandbox.rs:391-405`):**
   - Apply leaf non-follow flags on both open attempts:
     - Unix (`#[cfg(unix)]`): `OpenOptionsExt::custom_flags(libc::O_NOFOLLOW)`.
     - Windows (`#[cfg(windows)]`): `OpenOptionsExt::custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)` (`0x0020_0000`).
   - **Step A:** Try `OpenOptions::new().write(true).create_new(true)` (with non-follow flags) -> tracks `created_by_us = true`.
   - **Step B:** If Step A fails with `ErrorKind::AlreadyExists`, open with `OpenOptions::new().write(true).create(false).truncate(false)` (with non-follow flags) -> `created_by_us = false`.
   - **Step C (Windows reparse check):** Inspect `GetFileInformationByHandle` (`dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0`); if set, close immediately and return `Err("refusing symlink/reparse point")` without truncating or deleting.
   - **Step D (`self.verify(&f, r)`):**
     - If `verify` fails:
       - If `!created_by_us`: close handle and return `Err` (never touch or delete the existing file!).
       - If `created_by_us`:
         - **Windows:** mark delete-on-close **through the open handle** (`SetFileInformationByHandle` with `FileDispositionInfoEx` / `FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS`, falling back to `FileDispositionInfo`), never by path!
         - **Unix:** do **not** unlink by path (racy if parent dir was swapped); document that the residual parent-swap empty-file window is closed completely by the directory-handle (`openat`/`cap-std`) rewrite in **W4.4**.
   - **Step E:** Only after `verify` succeeds, call `f.set_len(0)?` and return `Ok(f)`.
2. **Apply leaf non-follow (`O_NOFOLLOW` / `FILE_FLAG_OPEN_REPARSE_POINT` + reparse check) to `open_append` (`sandbox.rs:410-420`) as well.**

#### Verification & Acceptance Gates
- New tests in `crates/silk-sandbox`:
  1. `open_write_rejects_dangling_symlink_without_creating_target`: grant `A`, non-grant `B`, symlink `A/link -> B/escaped.txt` -> `Err` AND `!B/escaped.txt.exists()`.
  2. `open_write_rejects_live_symlink_without_truncating_or_deleting_victim`: existing `B/keep.txt` (`"keep"`) -> `Err`, `B/keep.txt` still exists with `"keep"`.
  3. `open_write_parent_swap_preserves_preexisting_victim`: grant `A`, symlink `A/sub -> B` where `B/keep.txt` exists -> `Err` and `B/keep.txt` survives untouched!
  4. `open_append_rejects_symlink`: `Err`.
  - On Windows: if `symlink_file` returns `PermissionDenied` on an unprivileged local shell, `eprintln!` and return explicitly (never silent; CI Windows runners run elevated).
- `cargo test -p silk-sandbox` + `cargo clippy -p silk-sandbox --all-targets -- -D warnings`.

> **Release Checkpoint 1:** Immediately after W1.3 + W1.4 merge to Silk `dev_rustify`/`main`, tag **Silk `v0.3.1`** and bump Weave's `crates/weave-silk/Cargo.toml` pin from `v0.3.0` to `v0.3.1`!

---

## 5. Wave 2 — CI Parity, Centralised Pins & Silk Python Retirement (P1 Foundations)

**Target duration:** 3–4 days (3 parallel workers: 2 Weave, 1 Silk).

---

### W2.1 (`P1-3`) — Centralise Shared Weave Pins & Fix `default-members`

- **Repo:** Weave | **Priority:** P1 | **Effort:** S (≤ ½ day)
- **Files owned:**
  - `Cargo.toml` (root)
  - `apps/weave-gpui/Cargo.toml`
  - `crates/weave-gpui-ext/Cargo.toml`
  - `crates/weave-silk/Cargo.toml`

#### Detailed Design
1. **Promote ONLY multi-manifest shared dependencies into root `[workspace.dependencies]` (narrowed per `09` §A3.1):**
   - `gpui-kit = "=0.8.0"` (exact pin matching Silk — eliminates the caret `"0.8.0"` vs exact `"=0.8.0"` drift across 3 manifests!).
   - `lace-gpui = { git = "https://github.com/opticsWolf/Lace-gpui", tag = "v0.0.12" }`
   - `lace-widgets = { git = "https://github.com/opticsWolf/Lace-gpui", tag = "v0.0.12" }`
   - Leave single-crate deps (`wasmtime`, `wasmtime-wasi`, `arrow-*` in `weave-provider`; `tokio` in `weave-silk`) in their owning manifests unless `xtask pins` compares them.
2. **Inherit workspace metadata in `apps/weave-gpui/Cargo.toml`:** `version.workspace = true`, `license.workspace = true`, `authors.workspace = true`, and switch `gpui-kit`, `lace-gpui`, `lace-widgets`, `serde_json` to `.workspace = true`.
3. **Fix headless `default-members` in root `Cargo.toml`:** Remove `crates/weave-gpui-ext` from `default-members` (keep it in `members`). Now bare `cargo check` / `cargo test` at repo root truly links zero `gpui*`/`lace*`/`silk-*` crates.

#### Verification & Acceptance Gates
- `cargo tree --prefix none` (bare default members) has 0 `gpui*`, `lace*`, `silk-*`.
- `cargo xtask pins --weave D:\User\Documents\Python\Weave\Cargo.lock` in Silk exits 0.
- `cargo check --workspace --all-targets` and `cargo check -p weave-gpui --features silk --all-targets` pass.

---

### W2.2 (`P1-2`) — Full Weave CI Parity, `cargo-deny` & SDK Gates (Respecting Headless Boundary)

- **Repo:** Weave | **Priority:** P1 | **Effort:** M (1–2 days)
- **Files owned:**
  - `.github/workflows/rust-ci.yml`
  - `.github/workflows/checks.yml`
  - `deny.toml` (new, adapted from Silk's `deny.toml`)
  - Lint-only warning fixes in any of the 7 newly clippy-checked crates (zero behavioral changes)

#### Detailed Design
1. **Formatting gate (`rust-ci.yml`):**
   - Add `rustfmt` to `dtolnay/rust-toolchain@stable` components and run `cargo fmt --all --check` on Ubuntu (passes cleanly thanks to Step 0!).
2. **Preserve the headless/Silk boundary (`09` §A3.2 — critical fix!):**
   - Never run bare `cargo test --workspace` without `--exclude weave-silk` in the headless step (that would drag in Silk's git dependency tree and violate root `Cargo.toml`'s headless separation).
   - Structure `rust-matrix` (3 OSes, with Linux window-system `apt-get` already installed in `rust-matrix`) cleanly into 3 explicit tiers:
     1. **Headless default members (zero GPUI, zero Silk):**
        - `cargo clippy --all-targets --no-deps -- -D warnings` (bare default members = all 17 headless crates, including the 7 previously untested crates: `weave-array`, `weave-lint`, `weave-lint-rust`, `weave-node`, `weave-node-macros`, `demo-kernels`, plus `weave-dev`, `weave-core`, `weave-control`, `weave-view`, `weave-provider`, etc.!).
        - `cargo test --exclude weave-dev` (all default members except `weave-dev`'s slow M7 suites) + `cargo test -p weave-dev --lib --test compile --test sidecar`.
     2. **GUI crates without Silk:**
        - `cargo clippy -p weave-gpui-ext -p weave-gpui --all-targets --no-deps -- -D warnings`
        - `cargo test -p weave-gpui-ext`
        - `cargo test -p weave-gpui` (runs **all** headless `TestAppContext` suites: `app_shell`, `shell`, `remote`, `theme`, and unit tests!).
     3. **Silk integration (headless + GPUI):**
        - `cargo clippy -p weave-silk --all-targets --no-deps -- -D warnings`
        - `cargo clippy -p weave-silk --features gpui --all-targets --no-deps -- -D warnings`
        - `cargo clippy -p weave-gpui --features silk --all-targets --no-deps -- -D warnings`
        - `cargo test -p weave-silk`
        - `cargo test -p weave-silk --features gpui`
        - `cargo test -p weave-gpui --features silk --test silk_app_shell --test silk_shell`
3. **`deny.toml` + `EmbarkStudios/cargo-deny-action@v2`:**
   - Dedicated fast Ubuntu job running `cargo-deny check bans licenses sources advisories` (banning `pyo3`, unknown git orgs outside `opticsWolf/*`, and auditing licenses/advisories).
4. **SDK CI gates (`checks.yml`):**
   - **`ts-sdk` job (`ubuntu-latest`, Node 24):** `cd sdk/ts && npm install --no-audit --no-fund && npm run check && npm test` (verified in A9-4: `typescript ^5.8` and `@types/node ^22` are already in `devDependencies`).
   - **`c-sdk` job (`ubuntu-latest`):** `cmake -S sdk/c/examples/gain -B /tmp/c-gain -DCMAKE_C_FLAGS="-Wall -Wextra -Werror" && cmake --build /tmp/c-gain` (GCC/Clang `-Werror` on Ubuntu only).

#### Verification & Acceptance Gates
- Local dry-run of every tier passes on Windows (`fmt`, clippy across all 3 tiers, `weave-gpui` full suite including `shell`/`remote`/`theme` + `--features silk` `silk_shell`, `cargo deny check`).
- GitHub Actions `rust-ci.yml` (all 3 OSes + `compiler-gates`) and `checks.yml` (Python + TS + C SDKs) pass 100% green.

---

### W2.3 (`P1-1`) — Retire Legacy Python Tree from Silk `dev_rustify` and `main`

- **Repo:** Silk | **Priority:** P1 (Standing Rule 1) | **Effort:** M (1 day)
- **Pre-condition:** Tag `v0.1-python-archive` verified present on `origin`.
- **Files owned:**
  - Delete: `functions/`, `nodes/`, `widgets/`, `tests/`, `__init__.py`, `pyproject.toml`, `weave-plugin.toml`, `.github/workflows/checks.yml`
  - Update: `README.md`, `crates/silk-core/tests/parity.rs:6` (remove `record.py` reference; add `crates/silk-core/tests/parity/README.md` stating all 42 scenarios in `scenarios.json` are frozen golden contracts), `crates/silk-nodes/README.md` (bump 38/39/40 -> **53 kinds**), archive Python-era docs (`docs/OPEN_TOPICS.md`, `docs/NODES.md`, `docs/TOOLS.md`, `docs/architecture/`) under `docs/archive/` with archive banner.
  - **Follow-up decision (`09` §A8):** Inspect `silk-ledger/src/store.rs::PyFormatter` — document explicitly whether byte-identical Python `json.dumps` ledger formatting is retained for reading existing pre-Rust ledgers or scheduled for removal in Silk `0.5.0`.

#### Verification & Acceptance Gates
- `git ls-files functions/ nodes/ widgets/ tests/ pyproject.toml weave-plugin.toml .github/workflows/checks.yml` returns 0 lines.
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (all 42 parity scenarios pass with no Python), `cargo xtask pins --weave ...`, `cargo deny check` all pass.

> **Release Checkpoint 2:** Tag **Silk `v0.4.0`** (legacy Python retired) and bump Weave's `crates/weave-silk/Cargo.toml` pin to `v0.4.0`.

---

## 6. Wave 3 — SDK Unification, `weave:fn` Parity & Docs Guard (P1 Surfaces)

**Target duration:** 4–5 days (4 parallel workers: 3 Weave, 1 Silk; W3.4 lands `weave.sdk` grep rule only after W3.3 merges).

---

### W3.1 (`P1-6`) — Unify the TypeScript Guest Runtime (`sdk/ts` ↔ `weave-dev`)

- **Repo:** Weave | **Priority:** P1 | **Effort:** M (1 day)
- **Files owned:**
  - `crates/weave-dev/Cargo.toml` (add `publish = false`, acknowledging cross-crate `include_str!` precedent at `lang.rs:121`)
  - `crates/weave-dev/src/lang.rs` (point `TS_RUNTIME` to `include_str!("../../../sdk/ts/src/index.ts")`)
  - `crates/weave-dev/templates/ts/weave_node.ts` (**delete**)
  - `sdk/ts/README.md` (document vendoring behavior + change note: existing projects with `weave_node.ts` keep their copy unless re-scaffolded with `--force`, where `Port`/`Control` became `PortDecl`/`ControlDecl`)
  - `crates/weave-dev/tests/` (new TS scaffold + check + conform test, gated on Node >= 23.6)

#### Verification & Acceptance Gates
- `crates/weave-dev/templates/ts/weave_node.ts` deleted.
- `npm run check && npm test` in `sdk/ts` passes 11/11.
- `weave-dev scaffold --lang ts <tmp>` -> `weave-dev check <tmp>` -> `weave-dev conform <tmp>` passes end-to-end (also wired into `checks.yml` `ts-sdk` job).

---

### W3.2 (`P1-7`) — Consistent `weave:fn@1.0` Hosts & Shared Contract Conformance Spec

- **Repo:** Both (Weave + Silk) | **Priority:** P1 | **Effort:** M (2 days)
- **Files owned:**
  - Weave: `crates/weave-contracts/contracts/weave-fn/1.0/conformance.json` (new), `crates/weave-provider/src/wasm.rs`, `crates/weave-provider/src/function.rs`, `crates/weave-provider/tests/function.rs`, `crates/weave-provider/tests/fixtures/fn-guest/src/lib.rs`
  - Silk: `crates/silk-tools/src/wasm.rs`, `crates/silk-tools/tests/wasm.rs`, `crates/silk-tools/tests/fixtures/fn-guest/src/lib.rs`

#### Detailed Design
1. **Settle the failure taxonomy up front (`09` §A4.2):**
   - Shared mandatory outcomes across BOTH hosts: `ok`, `cancelled` (`"cancelled"`), `time_budget` (`"time budget exceeded"`), `memory_budget` (`"memory budget exceeded"`), `trap` (unreachable/panic).
   - **Fuel (`OutOfFuel`):** Explicitly tagged `"hosts": ["weave"]` in `conformance.json` (Weave meters fuel; Silk enforces wall-clock + memory without fuel, unless Silk opts into fuel later).
   - **Sandbox preopen probe:** Kept in each host's own security test suite (NOT in the shared identical-string parity set), because Weave's `WasmFunctionNode` enforces `Sandbox::default()` (zero preopens) while Silk's `ToolLoader` preopens granted paths by design!
2. **Typed abort markers + `TrackedLimits` (zero string matching):**
   - Define `enum HostAbort { Cancelled, TimeBudgetExceeded }` (`Error + Display + Debug`).
   - Epoch callback checks `cancel.load(Ordering::Relaxed)` -> `Err(wasmtime::Error::new(HostAbort::Cancelled))`, else deadline -> `Err(wasmtime::Error::new(HostAbort::TimeBudgetExceeded))`.
   - Wrap `StoreLimits` in `TrackedLimits { inner: StoreLimits, memory_exceeded: Arc<AtomicBool> }`: sets `memory_exceeded` whenever `memory_growing` denies growth (essential because without `trap_on_grow_failure` a denied `memory.grow` returns `-1` and causes a guest `unreachable` trap!). **Reset `memory_exceeded.store(false, Ordering::Relaxed)` before every call** whenever a `Store` is reused.
   - Classification order in `classify_error(e, &memory_exceeded)`:
     1. Walk `e.chain()` for `HostAbort` (`Cancelled` / `TimeBudgetExceeded`).
     2. Check `memory_exceeded.load(Ordering::Relaxed)` -> `"memory budget exceeded"` (MUST precede `Trap` downcast!).
     3. Check `e.downcast_ref::<wasmtime::Trap>()` (`Trap::OutOfFuel` in Weave -> `"fuel budget exceeded"`, other -> `format!("the component trapped: {other}")`).
     4. Fallback -> `format!("the component trapped: {e:#}")`.
3. **Contract-driven conformance spec (`crates/weave-contracts/contracts/weave-fn/1.0/conformance.json`):**
   - Stores inputs, expected outcome class, expected error string, and applicable hosts.
   - Silk's CI already fetches `crates/weave-contracts/contracts` via W1.3! Both `weave-provider/tests/function.rs` and `silk-tools/tests/wasm.rs` parse `conformance.json` and run every scenario applicable to their host against their own `fn-guest` build.

#### Verification & Acceptance Gates
- Zero `.contains("cancelled")`, `.contains("growing memory")`, `.contains("memory limit")`, `.contains("memory.grow")`, or `.contains("time budget")` in either `wasm.rs`.
- Both `cargo test -p weave-provider --test function` (Weave) and `cargo test -p silk-tools --test wasm` (Silk) pass every scenario in `conformance.json` plus their host-specific sandbox preopen tests.

---

### W3.3 (`P1-8`) — Rename Python SDK Import to `weave_node`, Drop `rust.py` & Add 0.2 Compat Fallback

- **Repo:** Weave | **Priority:** P1 (Pre-PyPI Blocker) | **Effort:** S–M (1 day)
- **Files owned:**
  - `sdk/python/pyproject.toml` (bump `0.3.0`, switch `where = ["src"]`, `include = ["weave_node*"]`, regular package, script `weave-node-py = "weave_node.__main__:main"`)
  - `sdk/python/src/weave/sdk/*` -> `sdk/python/src/weave_node/*` (delete `rust.py`!)
  - `sdk/python/tests/`, `sdk/python/README.md`, `sdk/README.md`
  - Root `pyproject.toml:12` (update `weave.sdk` comment)
  - `docs/PYTHON_SDK.md`
  - `crates/weave-dev/templates/python/nodes.py` (`from weave_node import ...`)
  - `crates/weave-provider/src/process.rs` (worker probe + doc comments `:16,89,104,113,281`)
  - `crates/weave-control/src/native_plugins.rs` (doc comments `:8,42`)
  - `.github/workflows/checks.yml` & `.github/workflows/release.yml` (wheel assertions for `weave_node/worker.py`)

#### Detailed Design
1. **Regular package `weave_node`:** Eliminates both failure modes with PyPI Weights & Biases `weave` (no `ModuleNotFoundError` across separate `sys.path` entries, and no accidental execution of W&B's `weave/__init__.py` when installed in the same `site-packages`).
2. **One-minor-release compatibility fallback (`crates/weave-provider/src/process.rs`):**
   - When `ProcessBackend` resolves the Python worker module for an interpreter (cached once per interpreter path):
     - Probe `python -c "import weave_node.worker"` -> if exit 0, launch `["-m", "weave_node.worker", ...]`.
     - Else probe `python -c "import weave.sdk.worker"` -> if exit 0, log a one-time deprecation warning (`weave.sdk.worker is deprecated; upgrade weave-node-py >= 0.3.0`) and launch `["-m", "weave.sdk.worker", ...]`.
     - Existing `weave-node-py 0.2` users keep working seamlessly across the upgrade!
3. **Delete `rust.py` (524 lines):** Remove `scaffold-rust` implementation (replace CLI entry with a pointer to `weave-dev scaffold --lang rust`).
4. **Align `bundled_python` story:** Document consistently in `process.rs:89` and `sdk/python/README.md` that standard Weave installers ship no bundled Python runtime, and `<app_dir>/runtime/python` is an optional enterprise/custom override.

#### Verification & Acceptance Gates
- New coexistence tests in `sdk/python/tests/` covering **both** layouts (`09` §A4.3):
  1. Mock W&B `weave/__init__.py` (that raises or sets a poison sentinel on import!) in the **same** `site-packages` directory -> `import weave_node` succeeds without touching `weave/__init__.py`.
  2. Mock W&B `weave/__init__.py` in an **earlier** `sys.path` directory -> `import weave_node` still succeeds cleanly.
- Built wheel `weave_node_py-0.3.0-py3-none-any.whl` passes `twine check`, installs in a clean venv, and passes `weave-provider` Python conformance tests (plus a fallback test verifying legacy `weave.sdk.worker` still launches with deprecation warning).

---

### W3.4 (`P1-9`) — Docs & Comment Drift Cleanup + CI Drift Guard

- **Repo:** Weave (Silk docs already archived in W2.3) | **Priority:** P1 | **Effort:** M (1 day)
- **Pre-condition:** Reconcile or discard the 4 uncommitted doc edits on the separate older worktree branch `opticsWolf/Weave` (`HEADLESS_CLI_PLAN.md`, `REFACTOR_HANDOVER.md`, `WIDGET_INTERACTION_PLAN.md`, `Weave Custom Node Rules Short ...`) before archiving on `main` so nothing is lost.
- **Files owned:**
  - `docs/*.md`, `docs/archive/`
  - `crates/weave-silk/src/lib.rs:6` (`38` -> `53`)
  - `apps/weave-gpui/Cargo.toml:23` (`38` -> `53`)
  - `apps/weave-gpui/src/main.rs:15`, `crates/weave-view/src/client.rs:74` (`python -m weave.control` -> `weave-control --tcp` / `weave-dev serve --tcp`)
  - ~17 Rust comments referencing `weave/.../*.py`
  - `.github/workflows/checks.yml` (doc-drift CI guard)

#### Detailed Design
1. **Before moving V6 reference docs:** Grep across `crates/`, `apps/`, `docs/` for links to `Weave Custom Node Rules Short (Contract-First Edition V6).md` and `Weave_Custom_Node_Implementation_Guidelines - v6.md`; keep a stub/pointer or keep them in place with a clear "V6 compatibility reference" banner if active Rust docs link to them.
2. **Archive retired Qt/Python plans** into `docs/archive/` with a one-line archive banner pointing to tag `legacy-qt-v0.1`.
3. **Update active Rust plans** (`RUST_MASTER_PLAN.md`, `SILK_RUST_PLAN.md`, `RUST_CORE_AND_GPUI_REVIEW.md`, `RUST_APP_PLAN.md`, `RUST_UNTANGLE_PLAN.md`, `M7_COMPILER_PLAN.md`, `OKFGRAPH_INTEGRATION_PLAN.md`): strip `rust/` path prefixes, update `weave-silk` actual scope, 53 Silk kinds, 39 stdlib nodes, and `silk-sandbox` handle/dirfd note.
4. **CI drift guard (`checks.yml`):**
   - Scan `docs/**/*.md` **excluding `docs/archive/**` and `docs/analysis/**`** (`09` §A4.4): fail on `rust/Cargo.toml`, `rust/crates/`, or `python -m weave.control`.
   - Scan `crates/**/*.rs`, `apps/**/*.rs`, `plugins/**/*.rs`, `sdk/rust/**/*.rs`: fail on `python -m weave.control` or `weave/engine/dataflow.py`.
   - Add `weave.sdk` to the guard only **after** W3.3 merges (with `process.rs`'s explicit fallback line allowlisted until 0.4.0).

#### Verification & Acceptance Gates
- CI drift guard passes with exit 0; negative probe confirms it catches a seeded `rust/Cargo.toml` in a living doc while ignoring `docs/analysis/` and `docs/archive/`.
- `cargo doc --workspace --no-deps` builds cleanly.

> **Release Checkpoint 3:** Bump root `Weave/Cargo.toml` from `0.1.0` -> **`0.2.0`** (or **`0.3.0`**) and `sdk/python` to **`0.3.0`**. Cut and push the first Rust Weave release tag, exercising `.github/workflows/release.yml` end-to-end (desktop bundles + `weave_node_py` wheel/sdist + `SHA256SUMS.txt`).

---

## 7. Wave 4 — Core Complexity, Render Purity & Sidecar/Sandbox Architecture (P1 Core Refactors)

**Target duration:** 1.5–2 weeks (4 parallel workers: 2 Weave, 2 Silk — zero overlapping files).

---

### W4.1 (`P1-4`) — Break Up `Control::dispatch` via Handler Registry

- **Repo:** Weave | **Priority:** P1 | **Effort:** M–L (2–3 days)
- **Files owned:**
  - `crates/weave-control/src/lib.rs`
  - `crates/weave-control/src/methods.rs`
  - `crates/weave-control/src/handlers/{mod.rs, graph.rs, node.rs, session.rs, plugins.rs, fs.rs, view.rs, events.rs}` (new)
  - `crates/weave-control/tests/control.rs` (new pre-dispatch behavior table test)

#### Detailed Design
1. **Step 1 — Characterisation test FIRST (`09` §A5.1):**
   - Before moving a single line of `dispatch`, add a table-driven test using a recording `Session` stub that invokes every built-in method name and records the exact pre-dispatch side effects it triggers today (`land`, `await_detached`, `flight.reset`, `flight.edited`, `forget_stopped`). This makes "zero behavioral change" mechanically verifiable!
2. **Step 2 — Static Handler Registry:**
   - Define `struct BuiltinMethod { spec: MethodSpec, draft: bool, pre_land: PreLandPolicy, handler: fn(&mut Control, &mut dyn Session, Fields) -> Result<J, RpcError> }`.
   - Store all built-ins in `static REGISTRY: LazyLock<HashMap<&'static str, BuiltinMethod>>`.
   - Move each method family's implementation into `handlers/{graph,node,session,plugins,fs,view,events}.rs`.
   - `Control::dispatch` drops from **954 lines (CC 166)** to **~45 lines (CC < 12)**.
3. **Keep `Session` pragmatic (`09` §A5.1):**
   - Only **two** `impl Session` exist (`NativeSession` at `native.rs:163` and test `MinimalSession` at `lib.rs:2341`). Do **not** over-engineer 4 separate capability traits yet; instead group `Session` methods cleanly by family, collapse `undo`/`redo` into `history_step(HistoryDir)` (or one helper), and keep `Session` clean until a second production backend exists.

#### Verification & Acceptance Gates
- The pre-dispatch recording table test passes identically **before and after** refactoring.
- `rpc.discover` and MCP `tools/list` output match pre-refactor snapshots byte-for-byte.
- `Control::dispatch` is `< 80` lines, CC `< 15`. All workspace tests pass.

---

### W4.2 (`P1-5`) — Make `WeaveWindow::render` Pure

- **Repo:** Weave | **Priority:** P1 (Bug-Prone) | **Effort:** M (2–3 days)
- **Files owned:**
  - `apps/weave-gpui/src/lib.rs`
  - `apps/weave-gpui/src/dock.rs`
  - `apps/weave-gpui/tests/shell.rs` & `apps/weave-gpui/tests/app_shell.rs`

#### Detailed Design
1. **Remove all frame-loop side effects from `WeaveWindow::render` (`lib.rs:5745-5809`):**
   - Keep `observe_window_close` (`:5751-5752`) either as an explicit documented one-shot guard (verified lazy one-shot in A9-3) or move it into `WeaveWindow` construction inside `add_window`.
   - Remove `close_markdown_edits`, `commit_code_edits`, `commit_text_areas`, `sync_dock` (`:5766-5769`), and `show_title` (`:5803`) from `render`.
   - Unify `commit_code_edits` (`:2477`) and `commit_text_areas` (`:2509`) into one `flush_pending_edits(&mut self, cx)` helper.
2. **Wire EVERY flush point (`09` §A5.2 — zero lost edits!):**
   - Editor `InputEvent::Blur`, `Escape` (cancel/close markdown), and `Enter` (single-line commit);
   - Explicit `flush_pending_edits` before: **save / save-as**, **undo / redo**, **evaluate / graph.start**, **selection change**, **window close**, **remote session switch or reconnect**, and **graph reload that replaces the editor's node**!
   - Drive `sync_dock` from explicit state-change handlers (`sync`, panel/layout changes, Silk dock updates) via `dock_dirty` + `cx.defer_in(window, ...)`.
   - Cache `last_title: String` and call `window.set_window_title` only inside state-change handlers when the title actually changes.
3. **Test BOTH modes (`render_app` early return at `:5758` vs normal editor window):**
   - Verify no edit commits happen in either mode during `render`.

#### Verification & Acceptance Gates
- **Real mid-gesture purity test (`09` §A5.2):** Start typing into an inline code/text editor (leaving edit uncommitted/focused), trigger two full GPUI renders mid-gesture, and assert **0** `node.set` RPCs were sent; then blur/save/close and assert **1** commit is sent and persisted!
- Add flush-point regression tests for: blur, save, undo, window close, remote reconnect, and graph reload.
- Full GPUI suite (`app_shell`, `shell`, `remote`, `theme`, `silk_app_shell`, `silk_shell`) passes 100%.

---

### W4.3 (`P1-10`) — Split `AgentLoop::rounds` into Explicit Phases

- **Repo:** Silk | **Priority:** P1 | **Effort:** M (2 days)
- **Files owned:**
  - `crates/silk-core/src/agent_loop.rs`

#### Detailed Design
- Decompose `AgentLoop::rounds` (371 lines, CC 55, 18 returns) into `enum StepOutcome<T> { Continue(T), Retry, Stop(RunOutcome) }` driving four focused helpers:
  1. `prepare_round(&mut self, state: &mut RoundState) -> StepOutcome<ModelRequest>` (cancel, limits, I9 compaction, I11 `PrefixGuard`);
  2. `call_model(&mut self, state: &mut RoundState, req: ModelRequest) -> StepOutcome<ModelReply>` (streaming, retry/fallback, cost);
  3. `run_tools(&mut self, state: &mut RoundState, calls: Vec<ToolCall>) -> StepOutcome<Vec<ToolResult>>` (decisions, hooks, spill);
  4. `settle_round(&mut self, state: &mut RoundState, reply: ModelReply) -> StepOutcome<()>` (reflection, validation, accept vs retry).

#### Verification & Acceptance Gates
- All scenarios in `crates/silk-core/tests/parity/scenarios.json` (**42/42**) and all `silk-core` + `silk-nodes` tests pass with zero diff.
- `AgentLoop::rounds` is `< 60` lines, CC `< 15`.

---

### W4.4 (`P1-11` + `09` §A2.3/A5.4) — Unified `process-wrap` Process Tree, Sidecar Co-Location & Dirfd Sandbox Writes

- **Repo:** Silk | **Priority:** P1 (Security + Architecture) | **Effort:** L (4–6 days)
- **Files owned:**
  - `Cargo.toml` (promote `process-wrap = "10"` to `[workspace.dependencies]`; add `cap-std` for sandbox writes if chosen)
  - `crates/silk-sandbox/src/process.rs` & `crates/silk-sandbox/src/sandbox.rs`
  - `crates/silk-models/Cargo.toml` (add `silk-sandbox`, remove raw `windows-sys` JobObjects/`libc`), `crates/silk-models/src/job.rs` (**delete**), `crates/silk-models/src/llama_pool/{mod.rs, supervisor.rs, router.rs, recovery.rs}`
  - `crates/silk-runtime/src/onnx.rs` -> move to `crates/silk-models/src/onnx.rs` (or new `crates/silk-sidecars`), re-export in `silk-runtime/src/lib.rs` (note: used by `silk-nodes`, `silk-runtime`, `silk-onnx-serve`, leaving `silk-runtime` at ~3.8k LOC)
  - `crates/silk-mcp/src/transports.rs` (migrate onto shared `silk_sandbox::process` wrapper)
  - `crates/silk-okf/src/daemon.rs` (explicit detached spawn mode)

#### Detailed Design
1. **Close Windows attach-after-spawn race via `process-wrap` (`09` §A5.4):**
   - Replace BOTH `silk-sandbox/src/process.rs::Tree` and `silk-models/src/job.rs::ProcessGroup` with one wrapper in `silk-sandbox::process` backed by `process-wrap` (`v10`, already used by `silk-mcp/src/transports.rs:136`), which handles `CREATE_SUSPENDED` → `AssignProcessToJobObject` (`KILL_ON_JOB_CLOSE`) → `ResumeThread` on Windows and `setpgid` process groups on Unix — closing the grandchild escape window completely!
   - **Explicit attachment policy (no silent `.ok()`!):**
     - `SpawnPolicy::FailClosed`: **mandatory** for agent-run commands (`silk-tools/src/node_dev.rs:341`, `toolchain`) — if Job Object / pgid setup fails, refuse to spawn (kill suspended child and return `Err`).
     - `SpawnPolicy::LogAndContinue`: explicit opt-in for managed local sidecars (`llama_pool.rs:512`, `onnx.rs:1576,1939`), emitting a structured `tracing::warn!` instead of silent `.ok()`.
     - `SpawnPolicy::Detached`: explicit mode for `silk-okf/src/daemon.rs:287` so `okf serve` deliberately outlives Silk without being placed in a kill-on-close job.
2. **Directory-handle write-path rewrite in `silk-sandbox` (`09` §A2.3):**
   - Replace path-based `open_write` and `write_atomic` with grant-root directory-handle traversal (`cap-std::fs::Dir` opened on the canonical grant root, or `openat2(RESOLVE_BENEATH)` / component-wise `openat(O_NOFOLLOW | O_DIRECTORY)` + `renameat`).
   - Closes **both** leaf symlink escapes and parent-directory swap races in `open_write` AND `write_atomic` by construction!
3. **Co-locate sidecar managers & split `llama_pool::actor_with`:**
   - Move `OnnxSidecarManager` (`onnx.rs`, 2,495 lines) out of `silk-runtime` into `silk-models` (or a dedicated `silk-sidecars` crate) alongside `LlamaPoolManager`, re-exporting from `silk-runtime` for Silk's internal callers (`silk-nodes/{converters,onnx_roles}.rs`, `silk-onnx-serve`).
   - Split `llama_pool::actor_with` (333 lines, CC 44) into `supervisor.rs` (lifecycle), `router.rs` (pure D47 slot affinity), and `recovery.rs` (pure crash/OOM backoff state machine).

#### Verification & Acceptance Gates
- `silk-models/src/job.rs` deleted; zero raw `CreateJobObjectW`/`OpenProcess` FFI left in Silk.
- New tests:
  - Agent command spawn fails closed if job attachment fails;
  - `okf` daemon spawned with `SpawnPolicy::Detached` survives dropping parent guard;
  - Parent-swap tests for BOTH `open_write` AND `write_atomic` fail and leave **zero** files outside the grant;
  - Pure unit tests for `SlotRouter` and `Recovery` without spawning `llama-server`.
- `cargo test --workspace` + `cargo clippy --workspace --all-targets -- -D warnings` pass. Tag **Silk `v0.5.0`** (or next minor) and bump Weave pin.

---

## 8. Wave 5 — Deep Architectural De-Godding & Layering (P2 Architecture)

**Target duration:** 2–3 weeks (independent, incremental PRs).

---

### W5.1 (`P2-1` + `09` §A8 `Document::apply`) — Decompose `Engine` Safely & Dispatch `Document::apply`

- **Repo:** Weave | **Priority:** P2 | **Effort:** L (4–5 days)
- **Files:** `crates/weave-core/src/engine.rs` -> `engine/{mod.rs, topology.rs, scheduler.rs, shape.rs, params.rs}`, `crates/weave-core/src/document.rs`
- **Amended Design (`09` §A6 & §A8):**
  1. Split `Engine` (`Vec<Option<NodeData>>`) internally into `Topology`, `Scheduler`, `ShapeHost`, `ParamStore` behind the unchanged `pub struct Engine` façade.
  2. **Do NOT add a second UID `HashMap` inside `Engine` unless profiling `persist.rs:485,513` justifies it:** `Document::resolve` (`document.rs:337`) already provides O(1) UID lookups on all live RPCs (`graph.apply`, `node.*`).
  3. **Do NOT add an un-generationed free list:** `NodeId(pub u32)` is public API used by `Flight`, `weave-silk`, and `weave-dev` codegen; un-generationed slot reuse would cause silent mis-wiring. Instead:
     - **Default (safe, zero breaking API):** compact tombstones only at load/save boundaries (where IDs are rebuilt anyway);
     - **Optional future PR (if long agent loops actually bloat `Vec<Option<NodeData>>`):** introduce private generational `NodeId { index: u32, gen: u32 }` across all 5 crates in a dedicated breaking-API PR.
  4. **Scheduled from `09` §A8:** Split `Document::apply` (195 lines, CC 32) into per-op functions/trait (matching W4.1's pattern), eliminating the `disconnect`/`set_title` clone (`document.rs:712,743`).
- **Gates:** All workspace tests pass; zero `NodeId` mis-wiring across `Flight` and `weave-silk`.

---

### W5.2 (`P2-2`) — Split `WeaveWindow` into Focused Entities & Flatten `weave-view` Hotspots

- **Repo:** Weave | **Priority:** P2 | **Effort:** L (5–7 days)
- **Files:** `apps/weave-gpui/src/{lib.rs, canvas_pane.rs, inspector_pane.rs, edit_buffer.rs, menu.rs, dock.rs}`, `crates/weave-view/src/{subway.rs, canvas.rs}`
- **Design:**
  1. Replace `(String, String, String)` editor map keys with `struct FieldKey { uid: Uid, field: FieldId, part: EditorPart }`.
  2. Split the 5,811 production lines of `apps/weave-gpui/src/lib.rs` into `EditBuffer`, `CanvasPane`, `InspectorPane`, `MenuController`, and `DockHost` (shrinking `lib.rs` to `< 1,200` lines). Replace `header_row`'s 10 args with `struct HeaderRowProps<'a>`.
  3. In `weave-view`: introduce `struct RouteCtx` for `subway.rs::astar` (13 params -> 2) and `enum Gesture` state machine for `CanvasView::pointer_move`/`pointer_up`.
- **Gates:** Full GPUI suite (`app_shell`, `shell`, `remote`, `theme`, `silk_app_shell`, `silk_shell`) + `weave-view` tests pass.

---

### W5.3 (`P2-3`) — Extract `weave-host` Crate for Catalog Composition

- **Repo:** Weave | **Priority:** P2 | **Effort:** M (1–2 days)
- **Files:** `crates/weave-host/` (new thin crate owning `host_catalog()` and the `weave-control` binary), `crates/weave-control/Cargo.toml`, `crates/weave-view/Cargo.toml`, `apps/weave-gpui/Cargo.toml`, `crates/weave-dev/Cargo.toml`, `crates/weave-silk/Cargo.toml`, `crates/weave-gpui-ext/Cargo.toml`, `plugins/veil-kernels/Cargo.toml`
- **Amended Design (`09` §A6):**
  - Instead of `[[bin]] required-features` (which breaks `cargo run --bin weave-control`), move the `weave-control` binary and `host_catalog()` composition root into a thin `crates/weave-host` crate that enables `stdlib`, `numpy`, `polars`, `wasm-fn`.
  - Flip `weave-control`'s `default = []`, configure `weave-view`'s `local` feature to depend on `weave-control` with `default-features = false`, and give `weave-control`'s own integration tests a dev-dependency on itself with `features = ["full-catalog"]`.
  - *(Note: `--workspace` builds still unify features; the compile-time win applies to isolated builds like `cargo build -p weave-view` and downstream RPC consumers.)*
- **Gates:** `cargo tree -p weave-view` shows 0 `ndarray`, `calamine`, `rust_xlsxwriter`, `wasmtime`; `cargo run -p weave-host --bin weave-control -- --help` works out of the box; all tests pass.

---

### W5.4 (`P2-4`) — Extract `weave-protocol` Crate (Decouple `weave-provider` from `weave-node`)

- **Repo:** Weave | **Priority:** P2 | **Effort:** M (2–3 days)
- **Files:** `crates/weave-protocol/` (new, publishable & versioned with contract), `crates/weave-contracts/` (hash/ABI binder gate), `crates/weave-core/src/declaration.rs`, `crates/weave-provider/`, `sdk/rust/weave-node/`
- **Amended Design (`09` §A6):**
  - Move `is_extension_control_kind`, `canonical_json` (closes D3 copy #3 and D4!), `Value`, `UiEffect`, `Host`, `FromValue`, C ABI `#[repr(C)]` types (`abi::*`), and process wire framing (`wire::*`) into `crates/weave-protocol`.
  - Both `weave-provider` (host) and `sdk/rust/weave-node` (guest SDK) depend on `weave-protocol`; remove `weave-node` from `weave-provider/Cargo.toml`.
  - Mark `weave-protocol` publishable (so published `weave-node` resolves cleanly on crates.io) and bind its C ABI structs to `weave-contracts`' header parity test (`sdk_headers.rs`) so `#[repr(C)]` types can never drift from `weave_node.h`.
- **Gates:** `cargo tree -p weave-provider` has 0 `weave-node`; `weave-contracts` parity + `weave-provider` + `weave-node` tests pass.

---

### W5.5 (`P2-5` & `P2-6`) — IR-Based `#[derive(Node)]` & Serde-Driven `manifest.rs`

- **Repo:** Weave | **Priority:** P2 | **Effort:** M (2–3 days)
- **Files:** `sdk/rust/weave-node-macros/src/{lib.rs, parse.rs, ir.rs, codegen.rs}`, `crates/weave-plugin/src/manifest.rs`
- **Design:**
  - `weave-node-macros`: replace 630-line `expand` (CC 122, nesting 15) + 212-line `parse_field_attr` (CC 62) with a typed `NodeIr` parser (`syn::meta::parser` / `darling`) + small token-stream emitters.
  - `weave-plugin/src/manifest.rs`: replace 285-line hand-written TOML walker (CC 65) with `#[derive(Deserialize)]` (`#[serde(deny_unknown_fields)]`) + pure `validate(&RawManifest) -> Vec<Finding>`.
- **Gates:** Identical WL findings and identical declaration hashes across all `weave-node`, `weave-plugin`, and `weave-provider` tests.

---

## 9. Wave 6 — Stream-Safe Channels, Clone Families, Runtime Polish & Coverage (P2 Hygiene)

**Target duration:** 1–1.5 weeks (small, independent PRs). Incorporates all remaining items from `09` §A6 and §A8.

| Item | Repo | Effort | Verified Target & Amended Design | Acceptance Gate |
|---|---|---|---|---|
| **W6.1 (`P2-7`)** | Weave | S–M | **Stream-safe bounded/coalescing live channels (`09` §A6):** Cover ALL three unbounded channels: `weave-control/src/flight.rs:97-98`, `weave-silk/src/control.rs:98`, and `weave-silk/src/compiled.rs:666`. **Never block a kernel thread** (use lock-free/mutex mailbox or `try_send` + coalescer, never blocking `sync_channel`). Coalesce **latest-wins ONLY for progress/status/replace-display**; **concatenate chunks per `(NodeId, DisplayKey)` for `display_stream`** (preserving append semantics verified in `weave-stdlib/tests/display_stream.rs`, with a per-key buffer cap + explicit truncation marker if a runaway kernel floods without draining). | `weave-stdlib/tests/display_stream.rs` passes 100%; new stress test emitting 100k progress + stream chunks stays bounded, never blocks the worker thread, and preserves every stream chunk in order. |
| **W6.2 (`P2-8` + §A8)** | Weave | M | **`HookKind` plumbing (D5) + `conform_backend` rules table:** (a) Unify `on_action`/`on_finished` via `HookKind` across `weave-provider/{wasm,library,process}.rs`, `sdk/rust/weave-node/{lib,library,wasm}.rs`, and `sdk/python/src/weave_node/worker.py`. (b) Refactor `crates/weave-provider/src/conform.rs:318` `conform_backend` (173 lines, CC 52) into a data-driven table of named `ConformCheck` structs (backend skips become data, not nested branches). | Full provider & Python worker conformance suite passes. |
| **W6.3 (`P2-9` + §A8)** | Silk | M | **Silk node/MCP/GPUI clone families + `contract.rs` rules table:** (a) Generic `LoaderKernel<M: LoaderModel>` for `{classifier,embedder,reranker}_loader.rs`; (b) `descriptor_node!` macro for the 4+3+2 descriptor `compute` clones; (c) `McpSession::paged_list::<T>` in `silk-mcp/src/session.rs:468-502`; (d) `BackendBound<T>` helper in `silk-gpui`; (e) Refactor `crates/silk-nodes/src/contract.rs` `violations`/`control_violations` into a table of `Rule` functions (`09` §A8). | All 53 Silk node contract tests + `silk-mcp` + `silk-gpui` tests pass. |
| **W6.4 (`P2-10` & `P2-14`)** | Silk | S–M | **Generic SSE stream & ONNX `ModelRef` extractor:** (a) Generic `sse_stream(req, decode)` in `silk-models/src/providers.rs` unifying `Anthropic`/`Gemini`/`Ollama::stream`; (b) `ModelRef` extractor in `bins/silk-onnx-serve/src/routes.rs` merging `rerank`/`view_rerank`, `embeddings`/`view_embeddings`, `systemone_answer`/`view_systemone`. | Provider streaming & `silk-onnx-serve` route tests pass. |
| **W6.5 (`P2-11`)** | Silk → Weave (2-release) | S | **`SilkRuntime` encapsulation & flavor-safe shutdown (`09` §A6):** **(a) Two-step `rt` migration:** Release A adds `pub fn handle(&self) -> &Handle` (plus tracked `spawn` helpers) and marks `pub rt` `#[deprecated]`; Weave migrates all **10** `.rt` call sites (`compiled.rs:481`, `control.rs:542..686`, `runtime.rs:250`) to `.handle()`; Release B changes `rt` to `pub(crate)`. **(b) Flavor-safe `shutdown_blocking`:** Check `Handle::try_current()` AND `handle.runtime_flavor()`: on `MultiThread`, use `tokio::task::block_in_place` (or helper thread); on `CurrentThread`, return a clear `Err` directing the caller to async `shutdown().await` (preventing deadlock!). **(c) Feature-gate test fakes:** Gate `silk-core::fake` and `silk-models::testing` behind `#[cfg(any(test, feature = "testing"))]`. | Tests covering **both** `MultiThread` and `CurrentThread` flavors of `shutdown_blocking`; Weave compiles cleanly against both Silk releases; release builds exclude fake modules. |
| **W6.6 (`P2-12`, `P2-13` + §A8)** | Both | S–M | **`weave-numpy` `ufunc!` macro + enum derives + targeted micro-dedups:** (a) Declarative `ufunc!` macro shrinking `crates/weave-numpy/src/ufunc.rs` (`09` §A8); (b) `strum` derives for enum string tables (D10: `EventType`, `PoolState`, `Role`, `NodeState`, `CompileTarget`); (c) Targeted micro-dedups: `native_decl` (`weave-core`), `table()` (export from `weave-stdlib`), `kind_of`/`status_glyph`/`model_stem` (Silk), `compile_m7*` shared `tests/common/mod.rs`, `wit_value_{10,11,13}` macro (`wasm.rs`), `cb_display`/`cb_stream` (`library.rs`). | Gate on each **named** clone group being eliminated (not global CodeRadar `%`), plus full workspace clippy & tests. |
| **W6.7 (`P2-15`)** | Both | S | **Coverage visibility:** Weekly / `workflow_dispatch` `cargo llvm-cov` job on Ubuntu in both repos publishing per-crate line/branch coverage summaries. | Workflow runs cleanly and emits per-crate summary. |

---

## 10. Release Cadence & Pin Coordination

| Milestone | Repo & Tag | Contents | Follow-up |
|---|---|---|---|
| **After Wave 1 (Silk)** | Silk **`v0.3.1`** | W1.3 (cross-repo CI gates) + W1.4 (sandbox `open_write` P0 fix) — **security fix ships immediately, never held for Python deletion!** | Bump `Weave/crates/weave-silk/Cargo.toml` to `v0.3.1` |
| **After Wave 2 (Silk)** | Silk **`v0.4.0`** | W2.3 (legacy Python tree retired; pure Rust repo) | Bump `Weave/crates/weave-silk/Cargo.toml` to `v0.4.0` |
| **After Wave 3 (Weave)** | Weave **`v0.2.0`** (or **`v0.3.0`**) + `weave-node-py` **`0.3.0`** | Waves 1–3 complete (TCP security, full CI + `cargo-deny`, unified TS SDK, `weave:fn` conformance, `weave_node` Python SDK with 0.2 compat fallback, clean docs) | First Rust Weave GitHub Release (`.github/workflows/release.yml`) |
| **After Wave 4 (Silk)** | Silk **`v0.5.0`** | W4.3 (`AgentLoop` phases) + W4.4 (`process-wrap` tree, co-located sidecars, dirfd/`cap-std` sandbox writes) | Bump Weave pin to `v0.5.0` |
| **Wave 6 (W6.5 2-step)** | Silk **`v0.5.1`** -> **`v0.6.0`** | `v0.5.1` adds `SilkRuntime::handle()` + deprecates `pub rt`; Weave migrates 10 call sites; `v0.6.0` makes `rt` `pub(crate)` | Zero broken Weave builds between tags |

---

## 11. Orchestration Execution Blueprint (Step 0 + Waves 1–2 Ready Now)

Ready to dispatch directly to parallel Mistral Vibe workers via Orca `/orchestration`:

| Order | Worker | Repo | Depends On | Owned Files (Strictly Disjoint) |
|---|---|---|---|---|
| **0** | `s0-weave-fmt` | Weave | — | `cargo fmt --all` workspace commit (clears 1,426 diffs before branching) |
| **1A** | `w1-specs-livepush` | Weave | Step 0 | `weave-control/src/{methods.rs, lib.rs}` (spec lookups), `weave-control/tests/control.rs` (`min_live_hz` relative push test), `weave-view/src/form.rs` (D3) |
| **1B** | `w1-tcp-hardening` | Weave | **1A** (rebase!) | `weave-control/src/{server.rs, lib.rs (RpcError + handle_value), bin/weave-control.rs}`, `weave-dev/src/main.rs`, `weave-view/src/client.rs`, `apps/weave-gpui/src/main.rs`, `weave-contracts/`, TCP tests |
| **1C** | `w1-silk-ci-gates` | Silk | — (parallel w/ 1A/1D) | `.github/workflows/rust.yml`, `xtask/src/main.rs`, `crates/silk-wire/tests/contracts.rs` |
| **1D** | `w1-silk-sandbox` | Silk | — (parallel w/ 1A/1C) | `crates/silk-sandbox/src/sandbox.rs`, `crates/silk-sandbox/tests/` |
| — | *Release* | Silk → Weave | 1C + 1D | Tag Silk `v0.3.1`, bump `weave-silk/Cargo.toml` |
| **2A** | `w2-weave-pins` | Weave | 1B | Root `Cargo.toml`, `apps/weave-gpui/Cargo.toml`, `crates/weave-gpui-ext/Cargo.toml`, `crates/weave-silk/Cargo.toml` |
| **2B** | `w2-weave-ci-parity` | Weave | 2A | `.github/workflows/{rust-ci.yml, checks.yml}`, `deny.toml` (+ lint-only fixes in newly gated crates) |
| **2C** | `w2-silk-retire-py` | Silk | Silk `v0.3.1` | Delete `functions/`, `nodes/`, `widgets/`, `tests/`, `__init__.py`, `pyproject.toml`, `weave-plugin.toml`, `checks.yml`; update `README.md`, `docs/archive/`, `parity.rs:6`, `silk-nodes/README.md` |
| — | *Release* | Silk → Weave | 2C | Tag Silk `v0.4.0`, bump `weave-silk/Cargo.toml` |

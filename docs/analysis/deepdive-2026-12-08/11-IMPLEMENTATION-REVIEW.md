# 11 — Implementation review of the V2 plan

**Scope.** This reviews [10-IMPROVEMENT-PLAN-V2.md](10-IMPROVEMENT-PLAN-V2.md) against what landed on `dev_rustify`:

- **Weave** at `5a60f4f` (v0.2.0): 21 commits since `7fb4a28`.
- **Silk** at `e36d423` (v0.5.0): 13 commits since `bac950c`.

It lists only potential issues and bugs. Items that were checked and look correct are left out. Every `file:line` refers to those two commits.

**Severity**

- **High:** a security or consent hole, or a cross-repo break.
- **Medium:** a correctness bug or data loss in a plausible case.
- **Low:** an edge case, a misleading doc, or hardening.
- **Plan:** a deviation from what V2 specified, not a bug in itself.

---

## Summary

| # | Sev | Area | Finding |
|---|---|---|---|
| A1 | High | W1.2 TCP | `plugins.pin` / `plugins.unpin` are not gated over TCP, so a remote client can pre-approve a plugin build |
| A2 | High | W1.2 × Silk | Silk's `weave` TCP client sends no token, so it cannot talk to an authenticated Weave TCP server |
| B1 | High | W4.4 dirfd | `dirfd::descend` follows directory symlinks, but the module doc says it never does |
| B2 | Medium | W1.4 / W4.4 | macOS and the BSDs have no race verification at all (`final_path` → `None`) |
| B3 | Medium | W4.4 | `Sandbox::append` is still path-based and was never moved onto dirfd |
| C1 | Medium | W6.1 mailboxes | A single stream chunk over ~1 MiB is always dropped, even when it is drained promptly |
| C2 | Medium | W6.1 | The truncation marker is a string injected into ports that may not carry text |
| C3 | Medium | W6.1 | Display, progress and stream updates lose their relative order, and multi-source streams are regrouped |
| D1 | Medium | W3.3 probe | The worker-module probe has no timeout and runs while holding the global cache lock |
| D2 | Medium | W3.3 | The probe cache is never invalidated: a runtime `weave` upgrade breaks every Python node until restart |
| E1 | Medium | W4.4 process | Every spawn error is treated as a "guard failure" (ENOENT included) |
| E2 | Medium | W4.4 | `Detached` children are neither broken away from the job nor moved out of the process group |
| E3 | Medium | W4.4 | Unguarded raw spawns remain (`silk-nodes` toolchain, `silk-tools` weave transport) |
| A3 | Medium | W1.2 | Requests already queued still run after a parse error or a failed handshake on TCP |
| A4 | Medium | W1.2 | Outgoing queues are unbounded, per connection and for the server (a slow reader or subscriber grows memory) |
| A5 | Low | W1.2 | Off-by-one: a line of exactly `max_line_bytes` content is rejected |
| A6 | Low | W1.2 | Token file is stale after a crash; its `0o600` mode applies only when the file is created |
| A7 | Low | W1.2 | Pipelined lines allow many token guesses on one connection |
| B4 | Low | W4.4 | The create-race fallback in `descend` re-checks a *path*, not the handle |
| C4 | Low | W6.1 | Undrained output over 1 MiB (e.g. a minimised window) is permanently truncated, a silent semantics change |
| F1 | Low | W3.2 | A refused memory growth that the guest recovers from is misreported for any later trap |
| G1 | Plan | W4.2 | `sync_dock` still runs inside `render` and mutates state there |
| H1 | Plan | Releases | Silk went v0.3.0 → v0.5.0: the W1.4 security fix was not shipped on its own (v0.3.1), and the two-step `rt` deprecation was collapsed |
| H2 | Plan | W1.2 | The Control handshake is `weave.handshake`, not V2's `session.hello` (docs and code disagree) |
| E4 | Low | W4.4 | The `LogAndContinue` retry relies on an unverified `process_wrap` behaviour |
| D3 | Low | W3.3 | The probe runs with a different working directory from the worker |

---

## A. Weave TCP transport (W1.2)

### A1 — `plugins.pin` / `plugins.unpin` bypass the TCP plugin gate (High)

The gate is `weave-control/src/server.rs:656`:

```rust
fn is_plugin_method(method: &str) -> bool {
    matches!(method, "plugins.load" | "plugins.reload" | "plugins.unload")
}
```

`plugins.pin` records "always approve this build" (`methods.rs` ≈357–408). On a `Protocol::Control` TCP connection, `forbidden()` (`server.rs:455`) lets it through even when `allow_plugins` is false.

- **What goes wrong:** a remote client can whitelist a plugin build. The next *local* `plugins.load` of that build then skips the human consent prompt. W1.2's intent ("plugin set methods are not served over TCP") is defeated through the consent store instead of the load call.
- **MCP:** `plugins.pin` is in `mcp.rs:28 NOT_TOOLS`, so it is not exposed there. `plugins_unpin` *is* reachable over MCP-on-TCP, as is `plugins.unpin` over Control. Unpin is less dangerous (it only removes approvals), but it is still a consent-store write from a socket.

**Fix direction:** gate every consent-store method (`plugins.pin`, `plugins.unpin`, `plugins.pins` if paths are sensitive). Better still, gate the whole `plugins.*` write surface by prefix rather than by an allow-list of three names. Add a test that runs `plugins.pin` over TCP without `--allow-tcp-plugins` and expects `-32006`.

### A2 — Silk's Weave TCP client is locked out (High, cross-repo)

`silk-tools/src/weave.rs:99` has `Transport::tcp(addr)`. Its first message (`:166`) is:

```rust
transport.call("weave.handshake", &json!({"client": client, "revision": REVISION}))
```

It sends no `token`. Weave's TCP listener now authenticates by default (`handshake()`, `server.rs:664`) and rejects a handshake without a token.

- **Effect:** Silk's `weave` tool cannot reach a default Weave TCP server.
- **Coverage:** nothing in either repo's CI caught it. The Silk side tests against a stub, and the Weave side has no Silk client test.
- **Spec:** V2 W1.2 defines only the server side: write the token file and print its path. It never assigns the Silk client side to anyone, so the break is a gap in the plan, not only in the implementation.

**Fix direction:**

- Silk reads the token from `WEAVE_TOKEN` or from the token file in the same directory `token_dir()` uses, and sends it as `params.token`.
- Add a cross-repo smoke test that runs a real `listen_tcp` against Silk's `Transport::tcp`.

### A3 — Queued lines still run after "close immediately" (Medium)

On a parse error (`server.rs:409`ff) and on a failed handshake, `message()` replies with `close = true`. All `reply()` (`:513`) does then is enqueue `Outgoing::Close` for the writer thread. The connection stays in `self.conns` until the reader thread eventually sends `Incoming::Closed` (`:386`, `:617`).

Every line the reader has already pushed into `rx` is still dispatched in the meantime:

- **After a parse error on an authenticated connection:** the next pipelined requests execute, although the comment says "what follows it cannot be trusted to be framed".
- **After a failed handshake:** each later line is tried again as a handshake (see A7).

**Fix direction:** mark the `Conn` as `closing` when `close = true`. Have `message()` drop lines for a closing connection, or remove the connection at that point.

### A4 — Unbounded queues (Medium)

Both channels are unbounded:

- the server's `rx` (`server.rs:213`, `channel()`);
- each connection's `out` queue.

A subscriber that never reads (`notify`, `server.rs:522`) or a slow TCP reader therefore grows Weave's memory without limit. `max_connections = 32` caps how many connections there are, not how much one connection can queue. V2 bounded the *inbound* side (line size, connection count) but said nothing about outbound queues. This is a gap in the plan that the implementation inherited.

**Fix direction:** use `sync_channel(N)` per connection and `try_send`. On `Full`, close the connection, or drop event notes and set a "resync" flag.

### A5 — Off-by-one on `max_line_bytes` (Low)

`server.rs:600–605`:

```rust
let mut take = reader.by_ref().take((max_line_bytes + 1) as u64);
… if read == 0 || line.len() > max_line_bytes { break; }
```

`line` still includes the trailing `\n`. So a frame of exactly `max_line_bytes` content plus `\n` is `max + 1` bytes long and is rejected. Either trim the newline before comparing or `take(max + 2)`. The connection is also closed without an error reply, so the client cannot tell an over-long frame from a network drop.

### A6 — Token file lifecycle (Low)

- **Stale after a crash.** `TokenFile`'s `Drop` (`server.rs:731`) removes the file only on a clean shutdown. After a crash, `kill -9` or a console close on Windows, the token remains on disk. It is still a valid secret only until the next launch, but tools that check "token file exists" will think a server is running.
- **Mode set only on create.** `write_token` (`:833`) sets `mode(0o600)` (`:842`) only when it creates the file. If an older file with wider permissions exists, `create(true).truncate(true)` keeps those permissions. Either remove and recreate the file, or `set_permissions` after opening.
- **Windows fallback.** When `%LOCALAPPDATA%` is missing, `token_dir()` (`:853`) falls back to `temp_dir()`, and no ACL is applied there.

### A7 — Many token guesses per connection (Low)

Because of A3, each pipelined line on an unauthenticated connection is checked as a fresh `handshake()`. One connection can therefore try as many tokens as it can write before the close lands. With a 256-bit random token this is not practically exploitable. It is still not the "one attempt per connection" the plan describes, and it disappears once A3 is fixed.

---

## B. Silk sandbox write path (W1.4 / W4.4)

### B1 — `dirfd::descend` follows directory symlinks (High)

The module doc (`silk-sandbox/src/dirfd.rs:18`) says every step "refuses to follow a link". The walk itself uses cap-std `Dir::open_dir` (`:82`, `:97`). In cap-std 4.0.3 that call **follows** symlinks, as long as they resolve inside the handle. The no-follow call is `open_dir_nofollow` (cap-primitives `open_dir.rs`).

- **Consequence:** a symlink placed *beside* the policy-approved directory (`allowed/sub -> allowed/other`) silently redirects the write. Policy checked `allowed/sub/...`; the bytes land in `allowed/other/...`. That is exactly the TOCTOU class W4.4 was meant to close.
- **Linux and Windows:** the final `verify` (`final_path` compared with the asked-for path) usually catches the redirect afterwards.
- **macOS:** see B2; nothing catches it.

**Fix direction:**

- Use `open_dir_nofollow` in `descend`.
- Add a test with a directory symlink between the base and the leaf that expects a refusal *before* any write.
- Correct the doc in the meantime.

### B2 — No race protection on macOS / BSD (Medium)

`silk-sandbox/src/handle.rs:101`: under `cfg(all(unix, not(target_os = "linux")))`, `final_path` returns `None`. As a result:

- `dirfd::open`'s `asked_where` check is a no-op;
- `verify` is a no-op;
- `write_base` (`sandbox.rs:361`) picks its base anchor with the path-based `p.is_dir()`, which follows links.

Together with B1, a macOS host gets neither prevention nor detection. V2 does not spell out a per-OS requirement, but it presents W4.4 as closing the parent-swap window "completely" (V2 W1.4, line 253). On macOS that is not true.

**Fix direction:**

- Implement `final_path` with `fcntl(F_GETPATH)` on macOS.
- Rely on `O_NOFOLLOW`/`open_dir_nofollow` at every step so that verification becomes a second line of defence, not the only one.
- If neither is available, fail closed on that platform.

### B3 — `Sandbox::append` is still path-based (Medium)

`sandbox.rs:550`:

```rust
pub fn append(&self, r: &Resolved, bytes: &[u8]) -> Result<(), String> {
    … OpenOptions::new().append(true).open(&r.path) …   // :559
    self.verify(...)
```

`open_append` (`:503`) was moved onto dirfd, but this one-shot `append` was not.

- **macOS (B2):** it follows a leaf symlink with no check at all.
- **Linux and Windows:** `verify` runs *after* the bytes are written, so it reports the escape after the fact rather than preventing it.

**Fix direction:** route `append` through `open_append`.

### B4 — Create-race fallback checks a path (Low)

When `create_dir` loses a race in `descend` (`dirfd.rs:90`), the code falls back to `here.is_dir()` on the *path* and then calls `open_dir` again. Use `dir.open_dir_nofollow(name)` directly and treat `ErrorKind::AlreadyExists` as "open it". That avoids the path-based check entirely.

---

## C. Live mailboxes (W6.1)

### C1 — Chunks over the cap are always dropped (Medium)

`weave-control/src/live_channel.rs:272`:

```rust
if held.bytes + bytes + MARKER_ROOM <= self.cap { push } else { dropped += 1 }
```

With `DEFAULT_STREAM_CAP = 1 MiB` and `MARKER_ROOM = 192`, any *single* chunk larger than about 1 MiB − 192 bytes is dropped, even into an empty mailbox that is drained every frame. Array and frame streams (an image tile, a spectrum, a waveform) regularly exceed that, and the user sees only a truncation marker.

**Fix direction:** always admit at least one item when the mailbox is empty (byte cap = soft cap), or split the cap per port and let large-item ports raise it.

### C2 — Wrong-typed truncation marker (Medium)

`truncation_marker` (`:314`) returns a `Value::str`. It is pushed into the stream of the port that overflowed, whatever that port's declared type. A reader of a typed port (`f64` samples, arrays, frames) then receives a string element. This can fail type conversion in the panel or in a downstream reader that `forward_stream` (`weave-core/src/engine/scheduler.rs:300–313`) feeds.

**Fix direction:** report truncation out of band, as a field on the mailbox flush (`dropped: u64`) or as a separate `stream_truncated` event, never inside the data.

### C3 — Ordering is lost (Medium)

The coalescer keeps separate buckets. `flight.rs:286–308` applies each `NodeUpdate` as all displays, then all progress, then all streams.

- **Within a node:** "progress 100%" can arrive before the last stream chunk, and a display that announced "done" can precede the data it refers to.
- **Across nodes:** streams from several upstream nodes into one reader are regrouped node by node rather than interleaved as produced.

V2 W6.1 only requires order *within* one `(NodeId, DisplayKey)` stream ("preserves every stream chunk in order"), and the implementation does preserve that. The ordering across kinds and across nodes is a semantic change the plan did not address, so this is a gap in the plan as much as in the implementation.

**Fix direction:** keep one ordered queue per node (or a sequence number per item) and merge only adjacent same-kind items.

### C4 — Undrained output is permanently truncated (Low)

Before W6.1, an undrained consumer (minimised window, paused UI) only built up a backlog. Now anything over 1 MiB is discarded for good, and the panel cannot catch up later. That may be intended, but it is a silent change in behaviour for stream-recording panels. It is not mentioned in the release notes or in `docs/`.

---

## D. Python worker-module probe (W3.3)

### D1 — No timeout, and probes run under a global lock (Medium)

`weave-provider/src/process.rs:169` `worker_module` holds the `WORKER_MODULES` mutex (`:145`) across up to two `imports_module` calls. Each call (`:152`, `.status()` at `:160`) launches a Python interpreter with no timeout.

- **Serialisation:** every worker spawn in the process, for any interpreter, waits behind the probe.
- **Hang:** if a site-packages import blocks (network filesystem, a `.pth` hook, an antivirus scan), the whole host's Python provider hangs with it.

**Fix direction:**

- Probe outside the lock: insert a "probing" sentinel, or use a per-key `OnceLock`.
- Use `wait_timeout` (for example, 10 s) and fall back to the legacy module on timeout, with a warning.

### D2 — The cache is never invalidated (Medium)

The result is cached per `(python, PYTHONPATH)` for the life of the process.

- **Upgrade case:** a user upgrading `weave` from 0.2 to 0.3 in the same venv while Weave runs (the documented `pip install -U` flow) keeps the stale module name. Every Python node fails until a restart.
- **No recovery:** a worker that exits on start with "No module named …" does not trigger a re-probe either.

**Fix direction:** evict the entry when a worker fails during start-up with `ModuleNotFoundError`, then re-probe once.

### D3 — Probe cwd differs from the worker's (Low)

The probe uses no `current_dir`, while the worker runs in its configured cwd. A module importable only relative to the worker's cwd (or the reverse) gives a wrong answer. Use the same cwd and environment as `worker_command` (`:191`).

---

## E. Process-tree guard (W4.4)

### E1 — Every spawn error counts as a guard failure (Medium)

`silk-sandbox/src/process.rs:313` `spawn()` passes *any* `wrapped.spawn()` error to `on_guard_failure`:

- **`FailClosed`:** a missing executable (ENOENT), a permission error or a bad cwd is reported as "could not establish a process-tree guard". Users will chase the wrong problem.
- **`LogAndContinue`:** a guard warning is logged, then `plain(build())` fails the same way again. The user gets a misleading warning followed by the real error.

**Fix direction:** look at `io::ErrorKind` (`NotFound`, `PermissionDenied`) or probe for the job/process group separately, and treat only real guard errors as guard failures.

### E2 — `Detached` children are not actually detached (Medium)

`spawn(SpawnPolicy::Detached, …)` returns `plain(build())` (`:314`). It does not set `CREATE_BREAKAWAY_FROM_JOB` on Windows, and on Unix it does not call `setsid` or move the child into its own process group.

- **Windows:** if Silk itself runs inside a job with kill-on-close (Weave's own `JobObject` guard when Silk is a Weave child, a CI runner, or Windows Terminal in some modes), the "detached" OKF daemon (`silk-okf/src/daemon.rs:281–299`) dies with it.
- **Unix:** a terminal `SIGHUP`/`SIGINT` to the foreground group reaches the daemon as well.

Behaviour is therefore unchanged from before, but the variant's name and doc promise more.

**Fix direction:** add `CREATE_BREAKAWAY_FROM_JOB` (where the job allows it) and `process_group(0)`/`setsid` on Unix, or rename the variant to `Unguarded`.

### E3 — Unguarded raw spawns remain (Medium)

- **`silk-nodes/src/kinds/toolchain.rs:210`:** `Command::new(executable)` uses a raw `std::process::Command`. It has no tree guard, no kill on cancel or timeout, and does not go through the sandbox's environment scrubbing. V2 (§1 table, line 36) names `toolchain` explicitly as an agent-run command that must **fail closed** under the tree guard.
- **`silk-tools/src/weave.rs:79`:** `Transport::spawn` uses a raw `Command` too. A spawned Weave child outlives a crashed Silk.

### E4 — The `LogAndContinue` retry rests on an unverified assumption (Low)

The comment at `process.rs:307–312` says `process_wrap` kills the half-started (suspended) child when the `JobObject` wrapper fails. Only the test-only `guarded()` path (`:339`) exercises that, with a fake wrapper. No test shows that a real `JobObject` assignment failure leaves no orphaned suspended process. If it does leave one, every retry leaks a suspended process on Windows.

---

## F. `weave:fn` limits (W3.2)

### F1 — A recovered memory refusal makes later traps look like memory errors (Low)

`TrackedLimits` (`weave-provider/src/wasm.rs:331`, and the copy in `silk-tools/src/wasm.rs:174`) sets `memory_exceeded` on *any* refused growth. `classify_error` (`:419`) checks that flag before it looks at the trap.

A guest can legitimately handle a failed `memory.grow` (−1), for example by falling back to a smaller buffer, and later trap for an unrelated reason (fuel, `unreachable`). That call is then reported as `MEMORY_BUDGET_EXCEEDED`. The reset per call in `arm()` (`:942`) is correct. The problem is only the precedence within one call.

This precedence is exactly what V2 W3.2 specified ("MUST precede `Trap` downcast"), so the code is faithful to the plan. The edge case is in the design itself.

**Fix direction:** report memory only when the trap is consistent with an allocation failure (or when the refusal happened in the trapping frame). Alternatively, report both: "trapped (memory growth was refused earlier in this call)".

---

## G. Render purity (W4.2)

### G1 — `sync_dock` still runs in `render` (Plan)

`apps/weave-gpui/src/lib.rs` ≈896 still calls `self.sync_dock(window, cx)` on every frame. V2 W4.2 said "remove … `sync_dock` … from render". The new comment says it "decides nothing", but `sync_dock` (`dock.rs:469`) still mutates state:

- `panels.retain_nodes(...)` drops panel state;
- `pending_layout.take()` applies a layout;
- it calls `unpin` and `remove_panel`;
- it removes entries from `docks.panel_views`.

Each of these is a state change made during render. That is the class of bug (re-entrancy, a frame-order dependency) W4.2 set out to remove.

**Fix direction:** keep only the measurement and placement pass in render. Move `retain_nodes`, the removal of closed panels and `pending_layout` into the handlers that change the graph or layout. At minimum, add a test that a render with no prior event changes no panel state.

`first_frame` remains as a documented one-shot, which is acceptable. The flush points (`flush_all_edits` / `flush_pending_edits`) are wired at the file commands and in the menu, canvas and dock handlers:

- `lib.rs:769, 933–946`
- `menu.rs:1266, 1625–1642`
- `canvas_pane.rs:1833, 1843`
- `dock.rs:1539, 1608`

No explicit flush was found on *reconnect* or *graph reload from disk*. Confirm that those paths go through one of the above.

---

## H. Releases and API migration (W6.5)

### H1 — Release checkpoints collapsed into one release (Plan)

V2's release table (lines 60, 81, 266, 678–682) has four Silk checkpoints:

| Silk release | Contents |
|---|---|
| v0.3.1 | Right after Wave 1. The sandbox P0 fix (W1.4), "never held for Python deletion". |
| v0.4.0 | After Wave 2 (Python retirement). |
| v0.5.0 | After Wave 4. |
| v0.5.1 → v0.6.0 | The two-step `rt` migration (W6.5). |

What happened instead:

- Silk's tags go `v0.3.0` → `v0.5.0`. There is no v0.3.1, v0.4.0, v0.5.1 or v0.6.0.
- **The W1.4 security fix was not released on its own.** Weave stayed pinned to v0.3.0, which still has the leaf escape, until `5a60f4f`, the same commit that took the 88k-line Python retirement and the AgentLoop rewrite. This is exactly what the plan's rule "never hold a security fix for a cleanup" was meant to prevent.
- **The `rt` migration was collapsed into one step.** `silk-runtime` no longer has a public `rt()`; the only `fn rt` left is a test helper in `silk-ledger/tests/transcript.rs:27`. Weave migrated in the same step. Any other consumer, such as Veil, notebooks or plugins, gets a hard compile break with no deprecation warning first. The acceptance gate "Weave compiles cleanly against both Silk releases" could not be checked, because there was only one release.

Not a bug in the code, but the safety and compatibility windows V2 promised do not exist. Record this in Silk's CHANGELOG. If any consumer besides Weave uses `rt`, cut a v0.5.x with a `#[deprecated] pub fn rt()` shim.

### H2 — Control handshake method name differs from the plan (Plan, Low)

V2 W1.2 specifies `session.hello` and a test named `tcp_control_requires_session_hello_token`. The implementation uses `weave.handshake` (`server.rs`, `HELLO`). The Silk client agrees on that name, so nothing breaks. Still, the V2 text, the contracts docs and any third-party client written from the plan now disagree. Align the documentation with the code.

`shutdown_blocking` (`silk-runtime/src/runtime.rs:963`) checks the runtime flavour as V2 required:

- `block_in_place` on a multi-thread runtime;
- an `Err` on a current-thread runtime.

No issue there.

---

## Suggested order

1. **A1, A2, B1:** security/consent holes and the Silk–Weave TCP break. These are small, local fixes, each needing one test.
2. **B2, B3, E3:** finish what W4.4 promised on every platform and at every spawn site.
3. **C1–C3:** decide mailbox semantics (soft cap, out-of-band truncation, ordered queue) before more panels rely on the current behaviour.
4. **D1, D2, E1, A3, A4:** robustness.
5. The rest are low-severity items and documentation corrections (B1 doc, E2 naming, H1 changelog, H2 method name).

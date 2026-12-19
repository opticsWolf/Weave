# 14 — Review of the fixes for review 13

**Scope.** This reviews the commits that answer [13-SECOND-FIX-REVIEW.md](13-SECOND-FIX-REVIEW.md). Both repos are pushed and tagged.

- **Weave** `906e11c..16ba02b` (`dev_rustify` = `origin/dev_rustify` = `origin/main`, tag `v0.2.2`):
  - `a4d030a`: control / view / host / dev (P3, P4, P6, P7, P8, P9, P11, P13)
  - `29439bb`: provider / gpui (P7 inspector row, P11 client side, P14 stderr wait), merged as `eab259e`
  - `bb578b3`: `SharedClient` forwards `needs_resync` (P4 in the window)
  - `16ba02b`: release 0.2.2, pins Silk `v0.5.2`
- **Silk** `7d552ce..f202c77` (tag `v0.5.2` → `f202c77`):
  - `352cde0`: P1 (CI token), P2, P5, P10, P12, P14 (doc)
  - `f202c77`: release 0.5.2

**Method**

- Read both full diffs and the code around every change.
- Built Weave `16ba02b` **and** `906e11c` (0.2.1) in scratch copies, so every regression below is measured against the previous release, not argued.
- Probes, all scratch-only (never added to either repo):
  - `probe_stdio.py`: a stdio client writes N requests, closes stdin, waits, then reads stdout.
  - `review14_probe.rs`: a TCP subscriber stops reading for 1.5 s or 8 s while 400 × 64 KiB events are logged.
  - `probe_auth.py`: the startup banner compared with what the server actually enforces.
  - A `silk-okf` unit probe of `Tail::read` when the earlier owner's log ends mid-line.
  - `weave-control` started with `WEAVE_CONTROL_TOKEN_FILE` set to a missing and to a valid file.
- Ran the affected Weave tests locally on Windows. All pass:

  | Test target | Result |
  |---|---|
  | `weave-control` lib | 26 pass |
  | `weave-control` `live_channel` | 14 pass |
  | `weave-control` `control`, filtered to burst / server_end / token / stalled / subscriber | 8 pass |
  | `weave-view` `view` | 49 pass |
  | `weave-provider` `process::` | 12 pass |

  The GPUI tests (the inspector row, `remote_token`) were not run.
- Checked the CI runs on both release commits.

Every `file:line` refers to the two release commits. **Severity** uses the same scale as 11–13.

---

## Summary

Most of 13 is fixed properly, and P3 and P6 are now covered by tests built from this review's own probes. Two of the fixes have caused regressions, though. Both are measured against 0.2.1 and both are in the server's connection handling:

- **Q1 (Medium):** a stdio client that closes stdin before reading now gets **no replies at all**. The process still exits with 0.
- **Q2 (Medium):** a TCP subscriber that stops reading for more than 5 s is now **disconnected**. That undoes N4.

CI is a step further along but still has not run a single test on Unix:

- **Silk:** now fetches Weave, then fails at `clippy` on a lint that only fires on Linux. That lint is in the P12 code this release added (Q4).
- **Weave:** still blocked by billing.

---

## 1. Status of the findings from 13

| # | Was | Status | Note |
|---|---|---|---|
| P1 | Medium | **Partly** | Silk has a `WEAVE_READ_TOKEN` secret and the fetch now passes. The `rust` job then fails at `clippy` on Linux (Q4). Weave: every job is still "not started" because of billing / spending limit. **No test has run on Unix in either repo** |
| P2 | Medium | **Fixed (by reading)** | `not_that_directory` now runs `linked_above(dir)` after the identity check, and `linked_above` includes the path itself. Grant roots are canonical (`path::canonical`), so macOS `/var` → `/private/var` is not a false positive. The new `#[cfg(unix)]` test has never run (Q4). Residual: the check runs after the open, so a link swapped in and out again between the two still passes. That is a narrow race, and the read path has the same one |
| P3 | Low | **Fixed (verified)** | `NOTE_LIMIT = OUT_QUEUE − REPLY_RESERVE (64)`. Review 13's 42-request probe is now the test `a_burst_of_pipelined_requests_after_a_stall_still_gets_its_replies`, and it passes |
| P4 | Low | **Fixed** | Notes carry `dropped`. `LineClient` latches it, and `GraphModel::sync` re-reads the graph. `a4d030a` alone missed the window: `SharedClient` fell back to the trait default `false`. `bb578b3` fixed that (Q11) |
| P5 | Low | **Fixed, new edge** | The file is opened for append and `Tail` reads from this start's offset. A refusal is lost when the earlier log ends mid-line (**verified**, Q5). The file now never shrinks |
| P6 | Low | **Fixed (verified)** | `MIN_CHUNK_BYTES = 16` floor. Test `empty_stream_chunks_fill_the_cap_instead_of_growing_forever` passes |
| P7 | Low | **Fixed** | The inspector shows `Stream truncated: N chunks dropped (…)`, and a newer `run_gen` clears the count |
| P8 | Low | **Fixed, but see Q1** | A pipe's outbox is unbounded, so the loop never parks. Combined with the P13 fix, the replies this was meant to protect can now be thrown away at exit |
| P9 | Low | **Partly** | Files are now `control-<host>-<pid>.token` and only this host's are swept. On macOS the label is usually `local` on every machine, and files from 0.2.1 are never swept again (Q7) |
| P10 | Low | **Fixed** | `uncheckable` refuses only targets that are neither Windows nor Unix |
| P11 | Low | **Changed, new issues** | Weave now reads `WEAVE_CONTROL_TOKEN_FILE`, in the server **and** in `weave-gpui --connect`. Three new issues (Q3): a stale value stops a server from starting, the server takes over a client-side variable, and the order differs from Silk's. Still no real cross-repo test |
| P12 | Nit | **Fixed, new CI break** | `runnable_in` searches `PATH` (+ `PATHEXT`). Its non-Windows branch trips `clippy::needless_bool` (Q4). Nit in Q9 |
| P13 | Low (old) | **Fixed for the hang; two regressions** | Write timeout of 5 s, a 500 ms grace, then `shutdown`, then the writer is detached. The detach loses stdio replies (Q1). The timeout drops stalled subscribers (Q2) |
| P14 | Low | **Fixed / accepted** | Weave waits up to 500 ms for stderr to reach EOF instead of sleeping 20 ms (tested). Panic-as-memory is now documented as a Wasm limitation in both repos |

---

## 2. New findings

| # | Sev | Repo | Finding |
|---|---|---|---|
| Q1 | **Medium** | Weave | A stdio client that closes stdin and then reads gets **0 replies**; 0.2.1 gave all of them (**verified**) |
| Q2 | **Medium** | Weave | The 5 s socket write timeout disconnects a subscriber that stalls; 0.2.1 kept it (N4) (**verified**) |
| Q3 | Low | Weave × Silk | The server reads `WEAVE_CONTROL_TOKEN_FILE`: a stale path stops it from starting with an unclear error (**verified**). The precedence is the opposite of Silk's |
| Q4 | Medium | Silk | v0.5.2's own CI fails at `clippy` on Linux (`needless_bool` in `in_directory`), so the Unix tests still have not run |
| Q5 | Low | Silk | `Tail::read` drops this start's first line when the earlier owner's log ends mid-line, so `DB_LOCKED` is lost (**verified**). The log now grows without bound |
| Q6 | Low (old) | Weave | The banner says "`--no-auth`: TCP connections are not authenticated" whenever the token came from a flag or variable. Auth **is** enforced (**verified**) |
| Q7 | Low | Weave | The host label falls back to `local` on macOS, so P9 is still open there. Old `control-<pid>.token` files are never swept |
| Q8 | Nit | Weave | `end()`'s 500 ms grace cuts replies to a slow peer that half-closes, and blocks the loop for up to 600 ms each time |
| Q9 | Nit | Silk | `runnable_in` accepts `PATHEXT` matches that `Command` never runs, and it reads Silk's `PATH`, not the child's |
| Q10 | Nit | Weave | A lib test sets process-wide token variables behind a gate only it takes |
| Q11 | Nit | Weave | `Client::needs_resync` defaults to `false`, so a wrapper that forgets to forward it fails silently. That is how `a4d030a` shipped P4 unwired in the window |

### Q1 — A stdio client that reads late loses every reply (Medium, regression)

**What happens.** P13 changed `Server::end` (`crates/weave-control/src/server.rs:634`):

1. Wait 500 ms for the writer to signal `finished`.
2. Shut the socket. A pipe has none.
3. Wait 100 ms more.
4. If the writer still has not finished, *leave it detached* rather than join it.

For a pipe, the writer has not finished whenever the peer is not reading yet. A stdio server has one connection, and `serve` returns once it ends (`if self.opened && self.conns.is_empty()`, `server.rs:561`). `weave-control`'s `main` then returns (`crates/weave-host/src/bin/weave-control.rs:142`), and the process exits with the detached writer and every queued reply still inside it. The exit code is 0.

**Measured** (`probe_stdio.py`: N × `graph.kinds`, about 140 KB per reply, stdin closed, then a pause before reading):

| Binary | N | Pause before reading | Replies received |
|---|---|---|---|
| 0.2.1 (`906e11c`) | 3 | 2 s | **3** |
| 0.2.1 | 40 | 2 s | **40** (5.6 MB) |
| 0.2.2 (`16ba02b`) | 3 | 2 s | **0** |
| 0.2.2 | 40 | 2 s | **0** |
| 0.2.2 | 40 | 0–0.8 s | 40 |
| 0.2.2 | 400 | 0 s | 400 |

**Who it hits.** This is the exact client P8 was written for: one that "writes its requests before reading any reply (a stdio client piped into a consumer that reads at EOF)". Other examples:

- a script that writes a batch file into `weave-control` / `weave-dev serve` and parses stdout afterwards;
- any consumer that is slower than about 0.6 s behind the server.

The failure is silent: the output is empty or truncated, and the exit code is 0.

**Fix.** Detaching is only needed for a socket whose peer can block a write forever. Options:

- Join the writer when the transport is `Local`. It is the process's own trusted peer, and the pre-P13 behaviour was correct for it.
- Or keep detached writers in a list and join them (without a timeout for pipes) before `serve` returns.

A test: spawn the binary, write 3 large requests, close stdin, sleep 2 s, read, and expect 3 replies.

### Q2 — The write timeout disconnects a stalled subscriber (Medium, regression of N4)

**What happens.** `listen_tcp`'s accept loop now sets `stream.set_write_timeout(Some(WRITE_TIMEOUT))` with a 5 s timeout on **every** accepted socket (`server.rs:478`). The intent was only to unblock a writer during `end()`. But the writer thread treats any write error as fatal (`if wrote.is_err() { break; }`). So once a peer has not read anything for 5 s while its kernel buffers are full, the writer exits, `SocketWriter::drop` shuts the socket, and the next `try_send` sees `Disconnected` and gives the connection up.

N4's rule was the opposite: "a subscriber that stalled for a moment — a window redrawing, a laptop that slept — must not lose the server over it." The note queue still skips notes politely, but the writer underneath it now quits.

**Measured** (`review14_probe.rs`): subscribe, log 400 × 64 KiB events, read nothing for the stall, then send one `graph.describe`:

| Binary | Stall | `graph.describe` answered | Notes received |
|---|---|---|---|
| 0.2.1 | 1.5 s | yes | 257 |
| 0.2.1 | 8 s | **yes** | 257 |
| 0.2.2 | 1.5 s | yes | 193 |
| 0.2.2 | 8 s | **no: connection closed** | 2 |

**Who it hits.** `weave-gpui --connect` reads its socket only inside `LineClient::call`, which runs on the window's tick. Any pause longer than 5 s on that thread can lose the connection while a run is streaming `node.live` chunks: a modal dialog, a debugger breakpoint, or a remote client's laptop going to sleep. The same applies to any slow consumer of a subscription.

**Fix.** Keep the timeout for its purpose, ending a connection, and nothing else. Either:

- the writer retries on `TimedOut` / `WouldBlock` while the connection is not closing (a shared `AtomicBool` that `end()` sets). This needs a manual write loop, because `write_all` loses track of a partial write;
- or set no timeout at accept, and in `end()` rely on `shutdown(Both)` (Linux/macOS interrupt a blocked `send`), plus the existing detach for Winsock.

Add the 8 s case above as a test.

### Q3 — `WEAVE_CONTROL_TOKEN_FILE` on the server side (Low)

`launch_token` (`server.rs:1227`) now reads the variable that Silk and `weave-gpui --connect` use as **clients**. It does so after `--token` / `--token-file` and before `WEAVE_CONTROL_TOKEN`.

- **A stale value stops the server from starting.** The documented flow is that the server prints "token in X" and the user exports `WEAVE_CONTROL_TOKEN_FILE=X` for their clients. The server deletes X when it exits. So the next `weave-control --tcp` started from that shell fails:
  - **Verified:** `weave-control: --tcp 127.0.0.1:0: The system cannot find the file specified. (os error 2)`, exit 2.
  - The message names neither the variable nor the path. 0.2.1 ignored the variable and started.
- **A client setting changes what a server does.** With a valid X, a new server silently reuses another server's token, prints no "token in …" line, and writes no token file of its own.
- **The order is the opposite of Silk's.**

  | Repo | Order |
  |---|---|
  | Silk (`crates/silk-tools/src/weave.rs:210`) | explicit → `WEAVE_CONTROL_TOKEN` → `WEAVE_CONTROL_TOKEN_FILE` |
  | Weave (server and `remote_token`) | file flag → `WEAVE_CONTROL_TOKEN_FILE` → `WEAVE_CONTROL_TOKEN` |

  With both variables set, Silk presents one token and a Weave server started from the same shell expects the other. `29439bb`'s "one path serves both" holds only when exactly one variable is set.

**Fix.**

- Read the variable on the client side only, or name the variable in the error and fall through to a fresh token when the file is missing.
- Agree on one order across both repos. "File first" is the better one, and Silk should flip to it.
- A real Silk → Weave TCP test is still missing (P11).

### Q4 — Silk v0.5.2's CI fails on Linux at `clippy` (Medium)

The P1 fix works: the `Fetch Weave's lock file and contracts` step passes on both pushes of `f202c77` (runs `48396832277` and `48396831905`). The job then fails at `clippy`:

```
error: this `if` guard returns a bool literal and is followed by another
   --> crates/silk-sandbox/src/process.rs:474:5
474 |     if executable(&dir.join(name)) { return true; }
    ...  #[cfg(not(windows))] false
    = note: `-D clippy::needless-bool` implied by `-D warnings`
```

Clippy only sees the problem on non-Windows targets, where the `#[cfg(windows)]` block disappears. The commit lists `cargo clippy … -D warnings` among its gates, but that ran on Windows. The cross-target `cargo check` runs for Linux and macOS type-check only and do not lint. As a result:

- `tests`, `pins` and `deny` never ran;
- the P2 test, N5, the B1 symlink case, `F_GETPATH` and `setpgid` are all still unexecuted on any Unix.

**Fix.**

- Restructure `in_directory`: an `if`/`else` per `cfg`, or `executable(..) || windows_ext(..)`.
- Add `cargo clippy --target x86_64-unknown-linux-gnu --all-targets -D warnings` to the local gate.
- Settle Weave's billing block, because Weave's own CI has still never run on 0.2.x.

### Q5 — The okf stderr tail drops the start's own line (Low)

`Tail::read` (`crates/silk-okf/src/daemon.rs:765–780`) marks the first line as cut when the byte *before* `begin` is not `\n`, even when `begin == from`, i.e. even when nothing was clipped. When a start begins at `from`, that byte belongs to the **earlier owner's** log. If that log ends mid-line, the refused start's first line is removed, and that line is usually the start's only one, the `DB_LOCKED` JSON. An earlier log ends mid-line when:

- an owner was killed mid-write, or
- an owner is still writing a line in pieces. Rust's stderr is unbuffered, so `eprintln!` can take several `write` calls.

**Verified** with a unit probe: the earlier log is `"owner said something without a newline"`, followed by the refusal line. Result: `read() = None`, `locked() = false`. The manager then cannot attach to the holder and reports a failed start.

Separately: the file is now **never truncated**. Every start and every owner appends to `<db>.serve.err.log` in the project's `.okfgraph/` folder for as long as that folder exists.

**Fix.**

- `let cut = begin > from && byte_before_begin != b'\n'`. A tail that starts at this start's own offset is never cut.
- For the growth: rotate or truncate the file when a start finds no live owner (no lock held), or cap it at a size.

### Q6 — The banner claims no authentication when a token is in use (Low, pre-existing)

`weave-control` and `weave-dev serve` print the token file when they made one. **Otherwise** they print "`--no-auth`: TCP connections are not authenticated" (`crates/weave-host/src/bin/weave-control.rs:131`, and the same in `crates/weave-dev/src/main.rs`). "Otherwise" includes `--token`, `--token-file`, `WEAVE_CONTROL_TOKEN` and now `WEAVE_CONTROL_TOKEN_FILE`.

**Verified** on 0.2.1 and 0.2.2 with `--token abc`: the banner says no auth, but an unauthenticated `graph.describe` gets `-32005 "authenticate first"`. The message is false, and it makes a correctly secured server look open, or teaches users to ignore the line.

**Fix.** Print the source instead: "token from --token", "token from WEAVE_CONTROL_TOKEN_FILE=…", or the real `--no-auth`.

### Q7 — The host label is `local` on macOS (Low)

`host_name()` (`server.rs:1377`) reads `/proc/sys/kernel/hostname`, then `/etc/hostname`, then `$HOSTNAME`, then `%COMPUTERNAME%`.

- **macOS has neither file.** zsh, the default shell, does not set `HOSTNAME`, and bash sets it without exporting it. So nearly every Mac labels itself `local`, and two Macs sharing a home folder still sweep each other's live tokens. That was the P9 case.
- **Containers given the same `--hostname`** also share a label.
- **Old files are never swept.** `token_pid` now requires the host, so `control-<pid>.token` files left by 0.2.1 crashes stay forever.

**Fix.**

- Call `gethostname(2)`. `libc` is already in reach for `kill(pid, 0)`.
- Sweep (or just ignore) the old pattern once.

### Q8 — `end()`'s grace applies to every close (Nit)

Every `Incoming::Closed` waits up to 500 ms + 100 ms on the server loop when the writer still has data. For a peer that half-closes its side and keeps reading (`printf … | nc -N host port`), the reply is cut after 500 ms by `shutdown(Both)`. Over a remote link, a few MB of `graph.kinds` can take longer than that. Loopback is unaffected.

### Q9 — `runnable_in` and the real loader (Nit)

On Windows, `runnable_in` accepts `name.CMD` / `.BAT` / `.COM` through `PATHEXT`. Rust's `Command` only appends `.exe`, and it also searches the executable's own directory and the system directories. Both functions also read Silk's own `PATH`, not the child's scrubbed environment. This affects classification only (`refused_the_program`), never the spawn.

### Q10 — A process-wide `set_var` in a lib test (Nit)

`a_token_file_in_the_environment_is_read_before_the_token_itself` sets and restores `WEAVE_CONTROL_TOKEN_FILE` / `WEAVE_CONTROL_TOKEN` behind `TOKEN_ENV_GATE`. Only this test takes that gate, so any lib test that reaches `launch_token` in parallel would see the values. Silk removed exactly this pattern (N18). Prefer an env-lookup parameter, as `remote_token` now has.

### Q11 — `needs_resync` fails open (Nit)

`Client::needs_resync` has a default body of `false`. `a4d030a` therefore compiled and passed its tests while the window's `SharedClient` never forwarded the flag, until `bb578b3` added the forward. The test wrappers `Recorded` (`apps/weave-gpui/tests/app_shell.rs:288` and `tests/shell.rs:3747`) still do not forward it.

**Fix.** Either drop the default, so every wrapper must decide, or add a view test that goes through `SharedClient`.

---

## 3. What checks out

- **P3 headroom.** The reserve is guaranteed whenever notes are what filled the queue: notes stop at 192 counted lines, and replies can use all 256. The burst test is the review's own probe.
- **P4 end to end.**
  - `dropped_since` uses the same rule as `events.take`.
  - `sync` reads `needs_resync()` after `events.take`, so a note that arrives during that call is also seen.
  - The note's own events are not applied on top of the fresh read (tested).
  - The only cost: a window that subscribes from 0 to a long-running server with a trimmed log reads the graph once more.
- **P6.** The 16-byte floor bounds a port at `cap / 16` chunks. Real numeric chunks only reach truncation sooner when the queue is not being drained.
- **P7.** The inspector row is selector-tested, and the count resets with `run_gen`.
- **P8 for the loop.** The pipe outbox is unbounded, and notes on pipes are still bounded by the `queued` count. Only Q1 undoes the benefit.
- **P13 for the hang.** A half-closed, non-reading peer now costs the loop at most about 600 ms instead of hanging it (tested). It is the side effects (Q1, Q2) that need rework, not the goal.
- **P14 (Weave).** `StderrTail` waits on the reader's EOF (channel disconnect), bounded at 500 ms, and both the slow and the stuck case are tested.
- **Silk P2.** `linked_above` now asks the root itself, and since grant roots are canonical, legitimate system links (`/var`, `/tmp`, FreeBSD `/home`) are already resolved.
- **Silk P10 and P12.** Both are correct in intent and logic. Only the lint (Q4) and a nit (Q9) remain.
- **Silk P1.** `WEAVE_READ_TOKEN` exists (set 2026-12-09) and the cross-repo fetch passes.
- **Pins.** Weave's `Cargo.lock` points every Silk crate at `v0.5.2#f202c77`, so P2/P5/P10/P12 reach Weave.

---

## 4. Suggested order

1. **Q1 and Q2:** both are regressions in 0.2.2 against 0.2.1, both are in `Server::end` / the writer, and both have ready-made tests in this review's probes. Worth a 0.2.3.
2. **Q4:** a one-line lint fix that finally lets Silk's Unix tests run. In parallel, clear Weave's billing block (P1).
3. **Q3 and Q6:** settle the token variables and their order across both repos, and make the banner tell the truth.
4. **Q5 and Q7:** small, self-contained fixes.
5. The nits.

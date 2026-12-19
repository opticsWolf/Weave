# 13 — Review of the fixes for review 12

**Scope.** This reviews the commits that answer [12-FIX-REVIEW.md](12-FIX-REVIEW.md). Both repos are now pushed and released.

- **Weave** `40112b0..906e11c` (`dev_rustify` = `origin` = `main`):
  - `90ab5b7`: control / view (N1–N4, N15, N16)
  - `000dbee`: provider / gpui (N6–N10)
  - `906e11c`: release 0.2.1, pins Silk `v0.5.1`
- **Silk** `804651f..7d552ce` (tag `v0.5.1` → `7d552ce`):
  - `5b66475`: N5, N11–N14, N17, N18
  - `7d552ce`: release 0.5.1

**Method**

- Read both full diffs and the code around every change.
- Built Weave `906e11c` in a scratch copy and ran three probe tests against it. The probes were never added to either repository.
- Ran the affected Weave tests locally on Windows:

  | Test target | Result |
  |---|---|
  | `weave-control` lib + `live_channel` | 21 + 13 pass |
  | `weave-control` `control`, filtered to subscriber / batch / token / pipe / truncation / live | 15 pass |
  | `weave-provider` `process` | 11 pass |
  | `weave-view` | 48 pass |

- Checked the CI runs on both release commits.

Every `file:line` refers to the two release commits.

**Severity** is the same scale as in 11 and 12.

---

## 1. Status of the findings from 12

| # | Was | Status | Note |
|---|---|---|---|
| N1 | High | **Fixed (verified)** | One queue item per replace key. Probe: 100,000 interleaved display/progress frames now leave **2** items. Residual: zero-byte chunks (P6) |
| N2 | Medium | **Partly** | `node.live` now carries `"truncated"`, and `weave-view` records `stream_dropped`. No shell displays it (P7) |
| N3 | Medium | **Fixed** | A pipe's reply waits for its writer; an ended pipe is removed. Trade-off in P8 |
| N4 | Medium | **Fixed for the reported case** | A full note queue skips the note and keeps the subscriber. Two residues (P3, P4) |
| N5 | Medium | **Fixed for entries; regression at the grant root** | Unix compares `(st_dev, st_ino)`. The grant-root open lost its ancestor-link check (P2). Never executed on Unix (P1) |
| N6 | Medium | **Fixed** | No task before the first frame; one deferred attempt otherwise |
| N7 | Plan | **Accepted as design** | Documented on `place_dock`. The right-dock flash is gone (`arranging` guard) |
| N8 | Low | **Fixed** | Matches only `weave_node` / `weave`, and re-probes once per successful start. The 20 ms stderr race remains (P14) |
| N9 | Low | **Fixed** | `Arc<Probe>` with a `OnceLock` per key; tested with 8 concurrent spawns |
| N10 | Low | **Fixed** | `set_cwd`, `cwd` and `ProbeKey.cwd` removed |
| N11 | Low | **Fixed** | `PermissionDenied` is no longer the program's by default. The sidecars use `spawn` (no program), so `LogAndContinue` retries unguarded. Nit in P12 |
| N12 | Low | **Documented** | Both effects are written on `toolchain::run` |
| N13 | Low | **Fixed, new issue** | Stderr goes to `<db>.serve.err.log`, but a refused second start truncates the running owner's file (P5) |
| N14 | Low | **Partly** | `WEAVE_TOKEN` removed. `WEAVE_CONTROL_TOKEN_FILE` is still not a Weave name, and there is still no real cross-repo test (P11) |
| N15 | Low | **Fixed, new edge** | Dead pids are swept; Windows refuses the `temp_dir` fallback. The sweep can delete live tokens on a shared home (P9) |
| N16 | Low | **Fixed** | `forbidden` checks every batch element; batches and over-long lines get `-32600` / `-32700` before the close |
| N17 | Low | **Partly** | Silk now says "fuel budget exceeded". Rust panics still read as memory in both repos (P14) |
| N18 | Low | **Partly** | `set_var` test replaced by `scrubbed_env_from`. The B1 symlink case and all Unix paths still have not run anywhere (P1) |
| N19 | Plan | **Fixed** | Both pushed. Silk tagged `v0.5.1`; Weave pins it (`Cargo.lock` → `7d552ce`), so B1/B3/N5 now reach Weave. CI is red on both (P1) |

---

## 2. New findings

| # | Sev | Repo | Finding |
|---|---|---|---|
| P1 | Medium | Both | Neither release commit has a CI run. Weave's jobs were never started (billing); Silk's job cannot fetch private Weave. No Unix path has executed |
| P2 | Medium | Silk | Unix grant-root check is identity-only, so a link placed on a directory *above* the root passes. The Linux `final_path` check used to catch it |
| P3 | Low | Weave | Notes fill all but about one queue slot, so a stalled subscriber that pipelines requests is reset (**verified**) |
| P4 | Low | Weave | Skipped notes resync from a 10,000-event log, but the note has no `dropped` flag, so long stalls lose events silently |
| P5 | Low | Silk | `File::create` on `<db>.serve.err.log` truncates a *running* owner's stderr when a second start is refused |
| P6 | Low | Weave | Zero-byte (and `Opaque`) stream chunks are never capped (**verified**: 101,000 retained, 0 truncations) |
| P7 | Low | Weave | No shell reads `stream_dropped`; it also accumulates across runs while `streams` resets |
| P8 | Low | Weave | A pipe's blocking reply freezes the whole server loop, and can deadlock with a client that writes without reading |
| P9 | Low | Weave | The token sweep deletes live servers' tokens when the folder is shared across hosts or pid namespaces |
| P10 | Low | Silk | `uncheckable` still refuses every write on other Unixes, though the identity check no longer needs `final_path` |
| P11 | Low | Silk × Weave | `WEAVE_CONTROL_TOKEN_FILE` is not one of "Weave's own names"; the A2 test still uses a fake listener |
| P12 | Nit | Silk | `runnable()` resolves a bare program name against the cwd, not `PATH` |
| P13 | Low (old) | Weave | `Incoming::Closed` joins the writer on the server loop; a half-closed, non-reading TCP peer hangs the server |
| P14 | Low | Both | Leftovers: Rust panics still reported as a memory stop; 20 ms stderr race at worker start |

---

### P1 — No release commit has CI behind it (Medium)

- **Weave** `906e11c`, workflows `rust-ci` and `checks`: every job failed in 2–4 s with *"The job was not started because recent account payments have failed or your spending limit needs to be increased"*. On `macos-latest` the runner was never acquired. No Weave test has run in CI for this release.
- **Silk** `7d552ce`, workflow `rust`, step *Fetch Weave's lock file and contracts*: `fatal: repository 'https://github.com/opticsWolf/Weave/' not found`. The workflow checks out a private repo with the default token, so the job dies before building. It failed the same way on `e36d423` (v0.5.0) and `bac950c`. Silk's CI has therefore not tested a release since at least v0.5.0.

**Consequence:** every Unix-only path in this round has only been type-checked (`cargo check --target …`):

- the N5 identity checks;
- `linked_above`;
- macOS `F_GETPATH`;
- the relative-symlink case of B1 (`write_leaf.rs:93`), which this Windows machine can only run as a junction;
- the `setpgid` / `EPERM` side of N11.

The Silk commit's "858 passed" is a Windows run.

**Fix direction:**

- Give the Silk workflow a token that can read Weave: a deploy key, or a fine-grained PAT stored as a secret, passed through `actions/checkout`'s `token:`. Alternatively, vendor the two files it fetches.
- Clear the Actions billing block on the account.
- Run Linux and macOS before treating B1 and N5 as closed. Until then, the v0.5.1 security claims are unverified on two of the three platforms.

### P2 — Unix grant-root check misses an ancestor link (Medium)

`silk-sandbox/src/dirfd.rs` `open` → `not_that_directory` (Unix):

```rust
let Ok(at_name) = handle::identity_at(dir) ...      // symlink_metadata(dir)
match opened_identity(opened) { Some(id) if id == at_name => None, ... }
```

`Dir::open_ambient_dir(dir)` follows every link in `dir`. `symlink_metadata(dir)` does not follow the **last** component, but it does follow every component **above** it.

Suppose a directory above the grant root has been replaced by a persistent link, for example `proj/sub → /elsewhere` while the grant root is `proj/sub/out`. Then:

- the open resolves to `/elsewhere/out`;
- the `lstat` resolves to `/elsewhere/out` too;
- the identities match, and the write proceeds into `/elsewhere/out`.

Before `5b66475`, Linux compared `final_path` (`/proc/self/fd/N`), which is `/elsewhere/out`, with the canonical root and **refused**.

The read path got the matching guard: `sandbox.rs` `changed_under_hand` calls `handle::linked_above(&r.path)` after the identity test, with a comment explaining exactly this gap. The write path's root check did not. It matters when the agent has write access above another grant (nested or overlapping grants) or runs tools that can create links there.

**Fix direction:**

- Call `handle::linked_above(dir)` in the Unix `not_that_directory` as well.
- Better, open the grant root from `/` one no-follow component at a time, the same `open_dir_nofollow` walk `descend` already does below the root.
- Add a test with a link swapped in above the root. It only runs on Unix, which brings this back to P1.

### P3 — Notes leave a stalled subscriber about one reply slot (Low)

`server.rs` `notify` skips building a note when `c.queued >= OUT_QUEUE`. `queued` counts the line the writer is currently writing, so while the writer is blocked the channel holds `OUT_QUEUE - 1` notes, and exactly one slot is left. The next reply takes it. A further reply finds the queue `Full`, and over TCP the connection is given up (A4's rule).

**Probe** (scratch build of `906e11c`): this repeats `a_stalled_subscriber_keeps_its_connection_and_catches_up` (900 × 8 KiB notes, 1.5 s stall) and then calls the way `LineClient::call` does.

| Requests written after the stall | Result |
|---|---|
| 1 (`id 42`) | reply received after 278 notes ✔ |
| 2 | reply received ✔ |
| 42, pipelined | **the server reset the socket** while the requests were being written ✘ |

`weave-view`'s `LineClient` makes one call at a time, so the GUI is safe today. The shipped test only checks notifications without an `id`, which never need a reply. Any client that pipelines requests (an async MCP or JSON-RPC client, a batch of `node.describe` calls) loses the connection after a stall, which is the outcome N4 was meant to prevent.

**Fix direction:** stop notes at a high-water mark that leaves room for replies, for example `queued >= OUT_QUEUE - REPLY_RESERVE` with a reserve of 32–64. Then replies hit the give-up only when the peer is not reading at all.

### P4 — A catch-up note cannot say it is incomplete (Low)

A skipped note is resent from `control.events_since(since)`. The event log keeps the newest `log_limit = 10_000` events (`lib.rs:651`). `events.take` reports `"dropped": c.dropped_since(since)` (`handlers/events.rs:13`), but the `weave.events` note built in `notify` carries only `events` and `last`.

Before N4, a subscriber that fell 256 notes behind was disconnected, which was loud. Now it stays connected for as long as it likes. Suppose it falls more than 10,000 events behind: a laptop asleep during a remote evaluation, with `node.live` at roughly 40 per second per busy node, reaches that in minutes. Its catch-up note then starts at the log's front, with nothing to say that events are missing. A `weave-view` client then keeps a stale graph, for example missed edits or a missed `computing` → `finished` pair.

**Fix direction:**

- Add `"dropped": control.dropped_since(since)` to the note.
- In `weave-view`, answer `dropped: true` with a `graph.describe` resync.

### P5 — A refused second start truncates the running owner's stderr (Low)

`silk-okf/src/daemon.rs`: every start runs `std::fs::File::create(&stderr)` on `<db>.serve.err.log`, which truncates the file, and hands it to the new child. The doc says "each start truncates it, so what it holds is always the owner that is running now". That is not true when the start is **refused**, because another owner already holds the lock. That owner may be the one a different Silk window started, which is writing to **the same file**.

- The running owner keeps writing at its old offset (no `O_APPEND`). The file gets a zero-filled hole: sparse on Unix, but really allocated on NTFS. Its earlier log is gone.
- The refused child writes its `DB_LOCKED` line at offset 0. `Tail::read` reads only the last 64 KiB. If the running owner's offset is past 64 KiB, the refusal line is outside the tail and `locked()` returns `None`. The exit code 3 still shows the start was refused, but the holder URL is lost.
- Also, the file sits next to the database, often inside a user's project folder, and grows for the whole life of the daemon.

**Fix direction:** open the file with `append(true)` and no truncation, or write each start to `<db>.serve.<n>.err.log` and keep the name in the record. Truncate only once the lock has been won, which the owner can do itself.

### P6 — Zero-byte stream chunks bypass the cap (Low)

`push_chunk` admits a chunk when `held.chunks == 0 || held.bytes + bytes <= cap`. `value_bytes` (`live_channel.rs:147`) returns `0` for `Value::None`, `""`, `[]` and `{}`, and `8` for any `Value::Opaque`, whatever it points at. Empty chunks therefore never fill a port.

**Probe:** with a 1,024-byte cap, 100,000 `""` chunks followed by 1,000 (`None` chunk, display) pairs, with no drain:

```
zero-byte chunks: 101001 updates, 0 truncations ... stream frames retained: 101000
```

Each retained `Value` is small, so this is slow growth, not N1's. A token streamer that emits empty keep-alive chunks, or a port that streams host objects (`Opaque`), still escapes the bound the module doc promises.

**Fix direction:** charge each chunk at least a fixed overhead (for example `max(value_bytes, 16)`), or add a per-port chunk-count cap next to the byte cap.

### P7 — Truncation stops at the view model (Low)

`NodeView::stream_dropped` (`weave-view/src/graph.rs:88`) is filled from `node.live`, but nothing under `apps/` or `weave-gpui-ext` reads it. A grep finds it only in `weave-view`. The editor therefore still draws a shorter stream with no sign of loss, which is N2's actual user-facing symptom.

It is also summed across runs and never reset, while `node.streams` is cleared when a newer `run_gen` arrives (`graph.rs:417`). Once a panel shows it, a node that lost chunks in run 3 would still say "stream is short" during a complete run 4.

**Fix direction:** reset the count together with `streams` on a newer `run_gen`, and show it in the stream panel's header.

### P8 — A pipe's reply can stall the whole server (Low)

When a `Transport::Local` queue is full, `Conn::send` now calls the blocking `self.out.send(pending)` (`server.rs` ≈278). It runs on the server loop thread, so while it waits:

- no other connection is served (TCP clients, the GUI);
- `serve()` does not tick evaluations.

There is also a deadlock. A stdio client that writes many requests before reading any reply (`weave-control < requests.jsonl` with stdout piped to a consumer that reads only at EOF) fills OUT_QUEUE (256). The server then blocks on `send`, stops reading, and the reader thread blocks on SERVER_QUEUE (1024). The client's `write` to stdin blocks once the OS pipe is full. Neither side moves.

Before A4 the queue was unbounded, so this could not happen; after N3 it can.

This is defensible for a trusted pipe, and much better than N3's silent zombie. It should still be written down in the server's module doc. Alternatively, keep the line in a per-pipe overflow `VecDeque` (memory a trusted peer is allowed to cost) instead of blocking the loop.

### P9 — The token sweep trusts pid liveness across machines (Low)

`sweep_tokens` (`server.rs` ≈1158) deletes `control-<pid>.token` whenever `kill(pid, 0)` returns `ESRCH`. On Unix, `token_dir()` is `$XDG_RUNTIME_DIR/weave`, or **`$HOME/.local/state/weave`** when there is no runtime dir. On HPC and NFS-home setups, ssh sessions without systemd have no `XDG_RUNTIME_DIR`, so that home folder is shared by every node.

There, a Weave started on node A deletes the token of a live Weave on node B, whose pid does not exist on A. The same happens across pid namespaces (containers, Flatpak) that share the folder. Clients that discover servers by reading the folder then cannot connect.

**Fix direction:** put the hostname, or the boot/namespace id, in the file name (`control-<host>-<pid>.token`), and sweep only this host's files.

### P10 — Other Unixes still refuse every write (Low)

`handle::uncheckable` still refuses whenever `!final_path_supported()`, which covers FreeBSD, Android and other non-Linux, non-macOS targets. `dirfd::open`, `dirfd::verify` and `Sandbox` all check it first. Since N5, Unix verification no longer uses `final_path` at all: `(st_dev, st_ino)` and `fstatat` exist on every Unix.

The refusal is now stricter than necessary, and its message ("this platform cannot report where an open handle leads") describes a check the Unix path no longer performs.

**Fix direction:** make `uncheckable` `cfg(not(unix))`-only, or base it on identity support. Then add those targets to the cross-target `cargo check`.

### P11 — Token names: the claim and the test (Low)

The Silk commit says `control_token` now reads "Weave's own two names". Weave reads `WEAVE_CONTROL_TOKEN` and a `--token-file` **flag** (`server.rs:1061–1092`, `weave-dev/src/main.rs:109`, `weave-gpui/src/main.rs:168`). No Weave binary reads `WEAVE_CONTROL_TOKEN_FILE`, so that variable is still Silk-only.

Separately, Weave writes an auto-generated token to `token_dir()/control-<pid>.token` and tells nobody where except on stderr. A Silk user still has to copy that path into `WEAVE_CONTROL_TOKEN_FILE` by hand.

`silk-tools/tests/weave_tcp.rs` still tests against `weaver()`, a hand-written fake of Weave's handshake. 12's point stands: the test that would have caught A2 is a real `weave-control --tcp` from the `v0.2.x` tag that Silk already fetches in CI. That depends on P1 being fixed.

**Fix direction:**

- Either have Weave honour `WEAVE_CONTROL_TOKEN_FILE` too, or correct the doc.
- Optionally, export the path of the token file Weave wrote to the children Weave launches.

### P12 — `runnable()` and bare program names (Nit)

`refused_the_program` settles a `PermissionDenied` with `runnable(program)` (`silk-sandbox/src/process.rs` ≈440), which calls `std::fs::metadata(program)`. A bare name such as `cmd`, `sh` or `llama-server` is resolved against Silk's **cwd**, not `PATH` or the child's `current_dir`, so it is always "not runnable". The guard's denial is then reported as the program's.

Today only `FailClosed` callers pass a program (`run`, `toolchain::run`, `Transport::spawn`), and both answers refuse; only the wording differs. Before passing a program from a `LogAndContinue` caller, resolve it through `PATH` (`which`-style), or N11 comes back for bare names.

### P13 — `Incoming::Closed` can hang the server loop (Low, pre-existing)

`Server::end` (`server.rs` ≈555) drops the connection and **joins its writer thread on the server loop**.

Consider a TCP peer that half-closes (`shutdown(SHUT_WR)`, so its reader sees EOF and sends `Closed`), does not read, and has enough replies queued to fill the socket buffer. Its writer is stuck in `write_all`, and the join never returns. The whole server stops: every connection, plus `serve()` ticks. Only an authenticated client can queue that many replies, so this is a robustness issue rather than an exposure.

It predates this round, but `end` is new and now also runs from `reply` and `notify`. Those only reach it when the writer has already ended, so they are safe.

**Fix direction:** set a write timeout on TCP sockets, or `shutdown(Write)` the socket before joining a writer whose peer has already closed.

### P14 — Leftovers (Low)

- **Rust panics read as memory (from 12 N17).** A Rust guest's panic is an `unreachable` trap. After any recovered growth refusal it is still reported as `MEMORY_BUDGET_EXCEEDED`, in Weave (`weave-provider/src/wasm.rs:444`) and in Silk (`silk-tools/src/wasm.rs` ≈284). Neither repo changed this.
- **Stderr race at worker start (from 12's D notes).** `start_failure` (`weave-provider/src/process.rs:513`) still sleeps 20 ms and then reads the stderr tail. A slow interpreter (cold start, antivirus) prints `No module named 'weave_node'` later, so N8's narrowed re-probe does not fire. Wait for the stderr reader to reach EOF (the child has exited), with a timeout, instead.

---

## 3. What checks out

- **N1.** `push_replacing` keeps `slots` exact. Every queue mutation is a push at the back, a removal that renumbers the slots, or a drain that clears both. Ordering is preserved: the newest value sits at the position it was sent, so a `done` display still follows its chunks. Measured: 100,000 → 2 items.
- **N3 / N4 counter.** `queued` is incremented only on the server thread after a successful `try_send`, and decremented by the writer after each line. The writer's decrement can precede the increment, but the server thread never reads the value in between, so it never sees a wrapped value.
- **N6.** `apply_dock_layout_with(…, allow_retry)` spawns no task when there is no window, and at most one deferred attempt otherwise. The two new GPUI tests cover both. I did not run the GPUI tests.
- **N9.** A waiter that holds the old `Arc<Probe>` after a `claim_reprobe` swap finishes with the old answer. That is harmless, and the next spawn reads the new one.
- **N16.** A bare `GET` / `POST` line still closes with no reply. Only `[`-lines and over-long lines get a JSON-RPC error.
- **N19.** `crates/weave-silk/Cargo.toml` pins all eight `silk-*` crates at `v0.5.1`, and `Cargo.lock` resolves them to `7d552ce` = `refs/tags/v0.5.1^{}` on `origin`.

---

## 4. Suggested order

1. **P1:** fix both CIs and run Linux and macOS. Nothing on Unix in v0.5.1 has executed.
2. **P2:** add the ancestor-link check (or a no-follow walk) to the Unix grant-root open, with a Unix test.
3. **P3, P4:** reserve reply slots in the note queue; add `dropped` to `weave.events` and resync on it.
4. **P5:** stop truncating a running owner's stderr.
5. **P7:** show `stream_dropped` in the panel and reset it per run.
6. The rest: P6, P8–P14.

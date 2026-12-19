# 17 — Fix & Architectural Untangling Plan (Response to Review 16)

- **Date:** 2026-12-10
- **Baseline:**
  - **Weave:** `v0.2.4` (`5f0d980` on `dev_rustify` / `main`)
  - **Silk:** `v0.5.4` (`b549c2d` on `dev_rustify` / `main`)
- **Input:** [16-FOURTH-FIX-AND-REFACTOR-REVIEW.md](16-FOURTH-FIX-AND-REFACTOR-REVIEW.md) (Findings `R1`–`R13`, CI failures, provider Windows test harness, and §6 cross-file spaghetti audit).
- **Philosophy:** Relentless structural perfection. Every fix is verified by a test that **fails on the old code**. Every refactor must **reduce real coupling and state-sharing**, never merely move methods of the same god struct into more files.

---

## 0. Global Hard Rules (Apply to EVERY Task)

### What Is ALWAYS Required
1. **Prove every bug fix with a failing-first check:** Every bug-fix regression test (`R1`, `R2`, `R5`, `R6`, `R10`, `R13`) must be proven to fail against the pre-fix code before being accepted.

   > ⚠️ **Amendment:** R7 (Tail identity) and R8 (deleting token files) also change behaviour and need failing-first tests. R13-Weave (pure render) needs a test seam before it can be tested at all. See §3, AM-30.

2. **Measure aggregate cross-file structure, not just per-file smells:** After every structural wave, verify **methods-per-type summed across all files**, **hub fan-out**, **file-level SCC call cycles**, and **clone groups**.

   > ⚠️ **Amendment:** CodeRadar has no built-in methods-per-type-across-files metric. The numbers in review 16 came from a scratch script that is not in either repo. See §3, AM-31.

3. **Zero silent error swallowing:** Never pipe `orca` or test/check commands to `Out-Null`; never silently fall back when an explicit config/env var is broken (`R6`).
4. **Pure behavior preservation on refactors:** Wire formats, JSON schemas, RPC error codes, CLI flags, GPUI selectors, and 42 Silk parity scenarios must remain byte-identical unless an item explicitly fixes a documented bug (`R1`, `R5`, `R6`, `R10`, `R13`).

   > ⚠️ **Amendment:** This list covers wire formats but not the **Rust/Python public API**. R11 happened because nothing checked it. See §3, AM-32.


### What Is NEVER Allowed (Global Prohibitions)
1. **NO fake decomposition by file-splitting:** Adding more `impl WeaveWindow`, `impl Engine`, `impl OnnxSidecarManager`, or `impl AgentLoop` methods in new or existing files is **strictly forbidden**. Extracting a helper that still takes `&mut WeaveWindow` or `&mut Engine` does not untangle anything — extract an **owned struct or GPUI `Entity<T>`** with its own fields and narrow interface.

   > ⚠️ **Amendment:** **Contradiction with E3/E4.** E3 explicitly allows `dispatch_menu_command` on `WeaveWindow`, and every extracted GPUI entity needs a subscription handler on the window. Say how many coordinator methods per extracted component are allowed. See §3, AM-23.

2. **NO tramp-data proliferation:** Do not extract helpers that pass 5+ identical context arguments down a call chain; introduce a small owned/borrowed context struct instead.
3. **NO speculative API resurrection:** Do not re-add unused private/internal attributes (e.g. `R11` `Worker.instances`/`.lock`/`.frames`/`.compute()`) unless an actual caller needs them. Document clean public boundaries instead.
4. **NO unverified tags/releases:** Never tag or publish a Weave or Silk release while CI is broken or blocked without an explicit release-gate sign-off (`R4`).
5. **NO crate-boundary violations:** Weave headless `default-members` must have **0** `gpui`/`lace`/`silk` crates; Silk `silk-runtime`/`silk-nodes`/`silk-gpui` must have **0** `ort`/`lbug`/`pyo3`/`rusqlite`/`llama*` crates.
6. **NO pushing or tagging by workers:** Workers commit locally on their worktree branch only; the coordinator reviews, runs cross-file CodeRadar checks + full gates, merges, and releases.

   > ⚠️ **Amendment:** **Conflicts with A1.4.** The Silk CI fix can only be proven by a GitHub run, which needs a push. See §3, AM-4.


---

## 1. Wave Architecture & Execution Order

```text
Wave A — Correctness, Security & CI Blockers (R1–R13 + CI + Provider Harness)
  ├── A1 [Silk / Opus]  R1 + R7 (OKF owner-only log rotation + handle-safe Tail) + Silk CI rust.yml fontconfig
  ├── A2 [Silk / Vibe]  R6 (token file error parity + docs) + R10 (child PATH resolution) + R13-Silk (reconcile waiting error)
  ├── A3 [Weave / Opus] R2 + R3 + R5 + R8 + R9 (TCP backstop timeout + injectable test + real abort_write + token sweep + attach doc)
  └── A4 [Weave / Vibe] R11 (Python changelog/doc + tramp-data cleanup) + R12 (explicit ViewEvent match) + R13-Weave (pure center_when_settled) + Provider Windows path fix

Wave B — Leftover Clones, File Cycles & Hub Functions
  ├── B1 [Silk / Vibe]  Remaining Silk prod clones (4-way settings-row, 3-way converter/task/worker, hook_popover/model_picker, gguf/hf, tool_tree/whitelist, models/vram)
  ├── B2 [Weave / Vibe] Remaining Weave prod clones (edit_buffer 3x, document.rs, pulse/node) + break both file-level call cycles (kinds↔runtime, definition↔structure)
  └── B3 [Weave / Opus] Flatten top hubs: weave-silk/control.rs::call_with (handler table) + weave-dev/lang.rs::check (per-lang table)

Wave C — True Component Extraction: Silk God Structs (0 God Classes, Clean Ownership)
  ├── C1 [Silk / Opus]  OnnxSidecarManager -> owned Discovery, SidecarClient, SidecarSupervisor structs (break 4-file impl sprawl)
  ├── C2 [Silk / Opus]  AgentLoop -> owned ModelCaller + RoundDriver structs; AgentKernel unify run_detached/run_sync
  └── C3 [Silk / Opus]  OkfDaemonManager -> extract OwnerLifecycle / StartHandshake (drop WMC 55 -> <35; 0 Silk god-classes)

Wave D — True Component Extraction: Weave Core & View
  ├── D1 [Weave / Opus] Engine (169 methods / 5 files) -> owned TopologyState, SchedulerState, ShapeApplier sub-structs
  └── D2 [Weave / Opus] CanvasView<C> (86 methods, WMC 308) -> owned HitTester + PointerController; decompose form.rs::field (CC 38), subway::astar/inflations/stats, Host::load_one

Wave E — True Component Extraction: WeaveWindow (336 methods, 38 fields -> Thin Shell + GPUI Entities)
  ├── E1 [Weave / Opus] Extract GroupDialog + Minimap as standalone GPUI Entities / owned components (remove fields from WeaveWindow)
  ├── E2 [Weave / Opus] Extract InspectorPanel as standalone GPUI Entity (53 methods, decompose field_row CC 24 & panel_body CC 23, align with lace-widgets)
  ├── E3 [Weave / Opus] Extract MenuBar as owned component/Entity (51 methods, decompose menu_rows/field_rows/run_action CC 23-25)
  └── E4 [Weave / Opus] Extract DockController + CanvasSurface state so WeaveWindow is a thin coordinator (<= 15 fields, <= 60 methods)
```

---

## Wave A — Correctness, Security & CI Blockers (`R1`–`R13` + CI)

### A1. Silk OKF Log Rotation (`R1`, `R7`) & Silk Linux CI (`fontconfig.pc`)
- **Repo:** Silk | **Recommended Agent:** Claude Opus `medium`
- **Owned files:**
  - `crates/silk-okf/src/log_tail.rs`
  - `crates/silk-okf/src/daemon.rs`
  - `.github/workflows/rust.yml`
- **What needs to be done:**
  1. **`R1` (Owner-only rotation):** Remove unconditional rotation from `open_stderr` at start time. Rotate `<db>.serve.err.log` -> `.1` **only** when no live owner holds the database (i.e. inside the confirmed owner / under the database lock, or after confirming no active owner exists before spawning a fresh daemon). Fix the inaccurate doc comment in `log_tail.rs` (Windows `std::fs::File` opens with `FILE_SHARE_DELETE`, so `rename` *does* succeed on an open file and breaks the live owner).

     > ⚠️ **Amendment:** **Design gap.** Silk never holds "the database lock": the `okf serve` child takes it *after* spawn, and the child's stderr handle must be opened *before* spawn. "Under the database lock" is not available to Silk, and checking "no live owner" before spawning is racy. See §3, AM-1.

  2. **`R1` Regression test:** Add a real test that creates a `> 4 MiB` `serve.err.log`, holds an open append handle simulating a live owner, invokes the start/open path, writes a line through the owner handle, and asserts the owner's log was **not** moved aside and the owner's line is still read by the base log / `Tail`.

     > ⚠️ **Amendment:** Once rotation no longer lives in `open_stderr`, "invokes the start/open path" needs an ownership seam. Use `silk-okf/src/fake.rs::FakeOwner`. See §3, AM-2.

  3. **`R7` (Handle-safe `Tail` + owner rotation note):** Keep `Tail` reading from the opened file handle (or verify file identity on re-open) so a concurrent rotation cannot cause `from` to index into a different file. Document the long-running owner rotation boundary clearly.

     > ⚠️ **Amendment:** "*Keep* `Tail` reading from the opened file handle" is wrong: `Tail::at(stderr, start_offset)` (`daemon.rs:272`) reads **by path** today. This is a change, not a keep. See §3, AM-3.

  4. **Silk Linux CI fix:** Add the `libfontconfig1-dev libfreetype6-dev` apt-get install step to `.github/workflows/rust.yml` (matching `.github/workflows/coverage.yml:57-64`) so `yeslogic-fontconfig-sys` builds cleanly on Ubuntu CI.

     > ⚠️ **Amendment:** `coverage.yml:60-65` installs **six** packages (`libfontconfig1-dev libfreetype6-dev libxkbcommon0 libxkbcommon-x11-0 libgl1 libegl1`). `rust.yml:91` then runs `cargo test --workspace`, which reaches `silk-gpui`. Copy the whole step, not just two packages. See §3, AM-4.

- **What is NOT allowed:**
  - Do **not** rotate `serve.err.log` before confirming ownership.
  - Do **not** truncate an existing file on open (preserve `P5` append semantics).
  - Do **not** touch `crates/silk-sandbox/` or `crates/silk-tools/`.
- **Gates:**
  - `cargo fmt --all --check`
  - `cargo clippy -j 4 -p silk-okf --all-targets -- -D warnings`
  - `cargo test -j 4 -p silk-okf` (including the new `R1` live-owner-handle test)
  - YAML validation of `.github/workflows/rust.yml`

### A2. Silk Token Parity (`R6`), Child `PATH` (`R10`), Supervisor Reconcile (`R13`)
- **Repo:** Silk | **Recommended Agent:** Vibe
- **Owned files:**
  - `crates/silk-tools/src/weave.rs`
  - `crates/silk-tools/tests/weave_tcp.rs`
  - `crates/silk-sandbox/src/process.rs`
  - `crates/silk-mcp/src/supervisor.rs`
- **What needs to be done:**
  1. **`R6` (Token file error parity + docs):** In `crates/silk-tools/src/weave.rs::control_token`, if `WEAVE_CONTROL_TOKEN_FILE` is set and non-empty but unreadable, missing, or empty, return an explicit error (matching `apps/weave-gpui/src/main.rs`) instead of silently falling back to `WEAVE_CONTROL_TOKEN`. Update the stale module doc at `weave.rs:20-22` to state the true precedence (`explicit -> WEAVE_CONTROL_TOKEN_FILE -> WEAVE_CONTROL_TOKEN`) and clarify the test comment at `weave_tcp.rs:95-96`. Add a test asserting that an unreadable/missing `WEAVE_CONTROL_TOKEN_FILE` fails even when `WEAVE_CONTROL_TOKEN` is set.

     > ⚠️ **Amendment:** `pub fn control_token(explicit: Option<String>) -> Option<String>` (`weave.rs:219`) cannot return an error. This is a **public signature change**, and it reads the process environment directly, so the required test needs a `control_token_with(explicit, env)` seam to obey the no-`set_var` rule. See §3, AM-5.

  2. **`R10` (Child `PATH` resolution):** In `crates/silk-sandbox/src/process.rs`, resolve bare program names against the **child's** effective `PATH` (if the caller configured/overrode `PATH` on the child `Command`/env spec, pass that `PATH` into `resolve_program_with`; only inherit Silk's `PATH` when the child inherits it). Add a unit test proving a child with a custom `PATH` resolves against the child's `PATH`, not Silk's.

     > ⚠️ **Amendment:** There is no `resolve_program_with`. The seam is `runnable_in(program, path)` (`process.rs:455`), and it already takes `PATH`. R10 only affects how `refused_the_program` *classifies* a `PermissionDenied` (`process.rs:429`); the OS resolves the actual spawn. Scope the fix to that. See §3, AM-6.

  3. **`R13-Silk` (Explicit error on reconcile drop):** In `crates/silk-mcp/src/supervisor.rs`, when reconcile removes a slot, send an explicit `Err(McpError::Closed / removed)` to every pending waiter in `slot.waiting` before dropping the slot, instead of silently dropping the senders. Add a unit test verifying waiters receive the explicit error.

     > ⚠️ **Amendment:** The leak is in `close_session` (`supervisor.rs:711-715`), which reconcile (`:662`) and `handle_close_node` (`:703`) both call. `handle_close` (`:691`) already sends `Closed`. Fix it once in `close_session`. See §3, AM-7.

- **What is NOT allowed:**
  - Do **not** use `std::env::set_var` in tests (pass env closures / explicit `PATH` parameters).
  - Do **not** regress `Q4` (`clippy::needless_bool` on Linux) or `Q9` (exact name / `.exe` only on Windows).
  - Do **not** touch `crates/silk-okf/`.
- **Gates:**
  - `cargo fmt --all --check`
  - `cargo clippy -j 4 -p silk-tools -p silk-sandbox -p silk-mcp --all-targets -- -D warnings`
  - `cargo clippy -j 4 -p silk-sandbox --all-targets --target x86_64-unknown-linux-gnu -- -D warnings`
  - `cargo clippy -j 4 -p silk-sandbox --all-targets --target aarch64-apple-darwin -- -D warnings`

    > ⚠️ **Amendment:** This needs `rustup target add aarch64-apple-darwin x86_64-unknown-linux-gnu`, and any C build script in the dependency tree will fail when cross-checking from Windows. Confirm it runs on the baseline before making it a gate. See §3, AM-8.

  - `WEAVE_CONTRACTS=D:/User/Documents/Python/Weave/crates/weave-contracts/contracts cargo test -j 4 -p silk-tools -p silk-sandbox -p silk-mcp`

### A3. Weave TCP Backstop Timeout, Real `abort_write`, Effective Q2 Test & Token Sweep (`R2`, `R3`, `R5`, `R8`, `R9`)
- **Repo:** Weave | **Recommended Agent:** Claude Opus `medium`
- **Owned files:**
  - `crates/weave-control/src/server.rs`
  - `crates/weave-control/tests/control.rs`
- **What needs to be done:**
  1. **`R5` (Long backstop `SO_SNDTIMEO`):** Add a configurable `write_timeout: Option<Duration>` (default `Some(Duration::from_secs(60))` — well above any legitimate subscriber stall, but preventing infinite leaked threads/sockets on half-closed peers) to `TcpConfig` (or internal test seam) and apply it on accepted TCP sockets. Do **not** retry partial/timed-out writes on Winsock (remember the Winsock `SO_SNDTIMEO` double-write bug from Review 14: a timeout at 60 s is terminal and closes the connection cleanly!).

     > ⚠️ **Amendment:** This is a **behaviour change**: a subscriber stalled for more than 60 s is dropped again, which is Q2's original complaint but with a longer fuse. Document it in the protocol doc, not just the code. See §3, AM-9.

  2. **`R3` (Real `abort_write` + accurate `end()` doc):** Implement a real `abort_write: Arc<AtomicBool>` shared with the writer thread (checked before every write and set in `Server::end()` right before `shutdown(Shutdown::Both)`) OR if not needed on blocking writes, ensure every symbol named in `Server::end()`'s doc comment actually exists in the code and matches the exact shutdown sequence.

     > ⚠️ **Amendment:** An `AtomicBool` checked *before* each write cannot wake a writer already blocked *inside* `write`. Only `shutdown` or the R5 timeout can. The doc must not claim it wakes the writer. See §3, AM-9.

  3. **`R2` (Effective Q2 regression test):** Update `a_tcp_subscriber_that_stalls_past_the_write_timeout_stays_connected` so it tests against a real threshold (e.g. stalls longer than the old 5 s timeout, **or** configures a short injectable test timeout vs. a live stall below the 60 s backstop AND adds a companion test proving a peer stalled past the backstop *is* reaped rather than leaking forever). Fix the misleading "500 ms" comment.
  4. **`R8` (Sweep legacy `control-<pid>.token` + document macOS DHCP):** Extend token sweeping to also remove dead-PID legacy `control-<pid>.token` files (from pre-hostname releases) in the local state directory, and document the macOS DHCP hostname caveat clearly.

     > ⚠️ **Amendment:** **Data-loss hazard.** Legacy names carry no host, and the pid-alive check is local. On a shared or roaming state directory, this can delete **another host's live** token. Needs a guard (age or mtime) and a failing-first test. See §3, AM-10.

  5. **`R9` (Doc on `Server::attach`):** Add a clear doc note on `Server::attach` stating that `Server::end` joins `Transport::Local` writers unconditionally, so callers should not mix slow pipe readers with TCP connections in the same `Server` loop.
- **What is NOT allowed:**
  - Do **not** retry a `TimedOut`/`WouldBlock` write on a Windows TCP socket (causes duplicate newline corruption on Winsock).
  - Do **not** break `Q1` (`stdio_client_that_closes_stdin_before_reading_gets_every_reply` must stay 100% green).
  - Do **not** change `TokenSource` precedence or RPC error codes (`-32005`, `-32006`, `-32700`).
- **Gates:**
  - `cargo fmt --all --check`
  - `cargo clippy -j 4 -p weave-control -p weave-host --all-targets --no-deps -- -D warnings`
  - `cargo test -j 4 -p weave-control -- --test-threads=4` (repeat `tcp_*` 3x)
  - `cargo test -j 4 -p weave-host`

### A4. Weave Polish: `R11` (Python Tramp Data & Doc), `R12` (Explicit Match), `R13-Weave` (Pure Render), Provider Windows Path Fix
- **Repo:** Weave | **Recommended Agent:** Vibe
- **Owned files:**
  - `sdk/python/src/weave_node/worker.py`
  - `sdk/python/src/weave_node/lint.py`
  - `sdk/python/src/weave_node/component.py`
  - `crates/weave-view/src/graph.rs`
  - `apps/weave-gpui/src/dock.rs`
  - `crates/weave-provider/tests/common/mod.rs`
- **What needs to be done:**
  1. **`R11` (Document intentional internal boundary + eliminate Wave 5 tramp data):**
     - Do **not** re-add unused `Worker.instances`/`.lock`/`.frames`/`.compute()` attributes; add a clear module/class docstring on `Worker` explicitly naming its public API (`Worker(defs, inp, out).run()`, `REVISION`, `HOOKS`, `python -m weave_node.worker`).
     - Introduce a private `_LintCtx` dataclass in `lint.py` to eliminate the 5–6 repeated context parameters across `_assign_findings`, `_blocking_findings`, `_compute_findings`, `_compute_qt_findings`, `_state_findings`, `_call_findings`, `_hook_findings`.
     - Introduce a private `_ComputeCall` dataclass/struct in `component.py` to drop `_compute` from 8 positional parameters to <= 4.
  2. **`R12` (Exhaustive match in `graph.rs`):** Replace the `_ => { relaunch_requested = true }` catch-all in `apply_view_event` (or equivalent `ViewEvent` match) with explicit variant arms so any new variant causes a compile error.

     > ⚠️ **Amendment:** **This cannot be done as written.** `apply_view_event` matches on JSON **strings** (`event["kind"]`), not a `ViewEvent` enum, so no compile error is possible. The caller (`graph.rs:507`) already filters to exactly the 3 kinds. Review 16 overstated R12. See §3, AM-11.

  3. **`R13-Weave` (Pure `surface`):** Move `center_when_settled`'s state mutation out of `WeaveWindow::surface` (render) into the layout/sync event path so `surface` is 100% pure placement with zero window-state mutation.

     > ⚠️ **Amendment:** `center_when_settled` (`dock.rs:1477`) needs the canvas size, which is only known at layout, and it spans frames (`request_animation_frame`). There is no existing "layout/sync event path". Moving it likely needs a new hook, which **conflicts with A4's "no new methods on `WeaveWindow` in `dock.rs`"**. See §3, AM-12.

  4. **Provider Windows `\\?\` path fix:** In `crates/weave-provider/tests/common/mod.rs:27-34`, strip the Windows `\\?\` verbatim prefix (e.g. `strip_prefix(r"\\?\")` or avoid `canonicalize()`) when constructing `CARGO_TARGET_DIR` in `guest_target()`, and verify `component_tool`, `conform`, `function`, and `native` all pass on Windows!

     > ⚠️ **Amendment:** The root cause was **not confirmed** in review 16. `Path::strip_prefix(r"\\?\")` does not work: `\\?\C:\` is a single `Prefix` component. The same `canonicalize()` pattern is in `weave-control/tests/native_plugins.rs:25,52` and `weave-lint-rust/tests/cli.rs:16`, which are not owned here. See §3, AM-13.

- **What is NOT allowed:**
  - Do **not** resurrect dead/unused `Worker` attributes (`R11`).
  - Do **not** add any new methods to `WeaveWindow` in `dock.rs`.
  - Do **not** add new dependencies to `Cargo.toml`.
- **Gates:**
  - `python -m unittest discover -s sdk/python/tests`
  - `cargo fmt --all --check`
  - `cargo clippy -j 4 -p weave-view -p weave-provider --all-targets --no-deps -- -D warnings`
  - `cargo clippy -j 2 -p weave-gpui --all-targets --no-deps -- -D warnings`
  - `cargo test -j 4 -p weave-view`
  - `cargo test -j 4 -p weave-provider --test component_tool --test conform --test function --test native`
  - `cargo test -j 2 -p weave-gpui --test shell --test app_shell`

    > ⚠️ **Amendment:** The `python -m unittest` gates in A4 and B2 must use the project interpreter (`developenv`), not a bare `python` on `PATH`. See §3, AM-14.


---

## Wave B — Leftover Clones, File Cycles & Hub Functions

### B1. Remaining Silk Production Clones (§5.4)
- **Repo:** Silk | **Recommended Agent:** Vibe
- **Owned files:**
  - `crates/silk-nodes/src/kinds/{endpoint,mcp_aggregator,model,model_endpoint,converter_settings,task,worker,gguf_loader,hf_download,gguf_pool,pool_monitor}.rs` (plus `crates/silk-nodes/src/kinds/mod.rs` or `kernel.rs` for shared helpers)
  - `crates/silk-gpui/src/controls/{mod,hook_popover,model_picker,tool_tree}.rs` & `crates/silk-gpui/src/whitelist.rs`
  - `crates/silk-runtime/src/vram.rs`
  - `bins/silk-onnx-serve/src/models.rs`
- **What needs to be done:**
  1. Deduplicate the **4-way settings-row clone** across `endpoint`, `mcp_aggregator`, `model`, `model_endpoint` (lines ~143–173) into one shared helper.

     > ⚠️ **Amendment:** B1's file list leaves out the `silk-ledger/src/store.rs:86-92 / 98-104` clone. The "11" baseline also counts `fake-mcp-server.rs` (a test binary) and the `cfg(test)` loader clones. See §3, AM-15.

  2. Deduplicate the **3-way clone** across `converter_settings`, `task`, `worker`.
  3. Deduplicate `hook_popover.rs:188-197` vs `model_picker.rs:174-183` (C5 second pair), `gguf_loader` vs `hf_download`, `gguf_pool` vs `pool_monitor`, `tool_tree` vs `whitelist`, `vram.rs`, and `silk-onnx-serve/src/models.rs`.
- **What is NOT allowed:**
  - Do **not** touch `#[cfg(test)]` loader clones (lines 180–212) or `process.rs` `wrap`/`wrap_std`.
  - Do **not** change any node declaration JSON, port names, or error text.
- **Gates:**
  - `cargo fmt --all --check`
  - `cargo clippy -j 4 --workspace --all-targets -- -D warnings`
  - `WEAVE_CONTRACTS=D:/User/Documents/Python/Weave/crates/weave-contracts/contracts cargo test -j 4 -p silk-nodes -p silk-gpui -p silk-runtime -p silk-onnx-serve`
  - CodeRadar `find-clones`: Silk prod clones (`>= 0.9`) drop from 11 to **<= 2**.

### B2. Remaining Weave Production Clones & File-Level Call Cycles (§5.4, §6.5)
- **Repo:** Weave | **Recommended Agent:** Vibe
- **Owned files:**
  - `apps/weave-gpui/src/edit_buffer.rs`
  - `crates/weave-core/src/document.rs`
  - `crates/weave-core/src/node.rs` & `apps/weave-gpui/src/pulse.rs`
  - `crates/weave-silk/src/kinds.rs` & `crates/weave-silk/src/runtime.rs`
  - `sdk/python/src/weave_node/spec/definition.py` & `sdk/python/src/weave_node/spec/structure.py`
- **What needs to be done:**
  1. Deduplicate `edit_buffer.rs:419 / 597 / 742` (3x C3 leftover), `document.rs:814 vs :845`, and `pulse.rs:42` vs `weave-core/src/node.rs:56`.

     > ⚠️ **Amendment:** `pulse.rs` is in `apps/weave-gpui` (review 16 §5.4 wrongly said `weave-control`). Sharing it with `weave-core/src/node.rs:56` means **adding a `weave-core` public fn**. These clones are 4–10 lines each, so readability may suffer. See §3, AM-16.

  2. **Break Cycle 1 (`weave-silk/src/kinds.rs` <-> `runtime.rs`):** Move the shared types/walker into one direction (or a tiny shared helper module) so `kinds.rs` depends on `runtime.rs` (or vice versa), with **0** mutual call edges.
  3. **Break Cycle 2 (`sdk/python/src/weave_node/spec/definition.py` <-> `structure.py`):** Break the 1-> / 3<- cycle by moving the shared type/helper so dependency is strictly acyclic (DAG).
- **What is NOT allowed:**
  - Do **not** touch the intentional C template vs example clone.
  - Do **not** add new methods to `WeaveWindow` in `edit_buffer.rs`.
- **Gates:**
  - `cargo fmt --all --check`
  - `cargo clippy -j 4 -p weave-core -p weave-silk --all-targets --no-deps -- -D warnings`
  - `cargo test -j 4 -p weave-core` & `cargo test -j 2 -p weave-silk`
  - `python -m unittest discover -s sdk/python/tests`
  - CodeRadar cross-file call graph: **0** file-level SCC cycles across Weave!

### B3. Flatten Hub Functions (`call_with` & `lang::check`) (§6.4)
- **Repo:** Weave | **Recommended Agent:** Claude Opus `medium`
- **Owned files:**
  - `crates/weave-silk/src/control.rs`
  - `crates/weave-dev/src/lang.rs`
- **What needs to be done:**
  1. **`weave-silk/src/control.rs::call_with` (fan-out 18, CC 20):** Replace the monolithic dispatch `match` with a static `LazyLock<HashMap<&'static str, SilkHandler>>` (or sorted slice table) mirroring `weave-control`'s handler registry, reducing `call_with` to <= 15 LOC, CC <= 5, fan-out <= 5.

     > ⚠️ **Amendment:** `call_with` (`control.rs:162-184`) is **already a flat one-line-per-method `match`**. Its CC of 20 is just the arm count, and review 16 §6.4 overstated it as the worst hub. Handlers take three different signatures, so a table needs adapter closures. Low value; the `METHOD_NOT_FOUND` text must stay byte-identical. See §3, AM-17.

  2. **`weave-dev/src/lang.rs::check` (fan-out 12, CC 26):** Split per-language checking into focused `check_rust`, `check_python`, `check_ts`, `check_c` handlers behind a clean dispatch table/enum, reducing `check` to CC <= 10, fan-out <= 6.
- **What is NOT allowed:**
  - Do **not** alter any RPC method name, error code, or CLI diagnostic text.
  - Do **not** touch `weave-silk/src/kinds.rs` or `runtime.rs` (owned by B2).
- **Gates:**
  - `cargo fmt --all --check`
  - `cargo clippy -j 4 -p weave-dev --all-targets --no-deps -- -D warnings`
  - `cargo clippy -j 2 -p weave-silk --all-targets --no-deps -- -D warnings`
  - `cargo test -j 4 -p weave-dev --lib --test compile --test sidecar --test ts_scaffold`
  - `cargo test -j 2 -p weave-silk`

---

## Wave C — True Component Extraction: Silk God Structs (§6.1, §6.3, §6.4)

### C1. Untangle `OnnxSidecarManager` (50 methods across 4 files, WMC 152)
- **Repo:** Silk | **Recommended Agent:** Claude Opus `medium`
- **Owned files:**
  - `crates/silk-models/src/onnx/{mod,types,discovery,client,supervisor}.rs`
- **What needs to be done:**
  - Replace the 4 scattered `impl OnnxSidecarManager` blocks with **distinct owned sub-components**:
    - `discovery.rs`: `pub(crate) struct BinaryDiscovery` (or pure functions over `&OnnxConfig`) — zero `impl OnnxSidecarManager` methods!
    - `client.rs`: `pub(crate) struct SidecarClient` (owns HTTP client + base URL/timeout) — zero `impl OnnxSidecarManager` methods!
    - `supervisor.rs`: `pub(crate) struct SidecarSupervisor` (owns process/lease state machine) — zero `impl OnnxSidecarManager` methods!
    - `mod.rs`: `OnnxSidecarManager` becomes a thin facade (<= 15 methods, WMC <= 35) delegating to `SidecarSupervisor` / `SidecarClient`.

      > ⚠️ **Amendment:** **Numbers disagree:** this says <= 15 methods / WMC <= 35, but the C1 gate says <= 18 / WMC <= 45. The baseline has **16** `pub fn` on the manager (`mod.rs` 13 + `client.rs` 2 + `discovery.rs` 1), and "do not change any `pub` export" keeps all of them. See §3, AM-18.

- **What is NOT allowed:**
  - **FORBIDDEN:** Adding or leaving `impl OnnxSidecarManager` blocks in `discovery.rs`, `client.rs`, or `supervisor.rs`.
  - Do **not** change any `pub` export in `silk_models::onnx` or `silk_runtime::onnx`.
- **Gates:**
  - `cargo fmt --all --check`, `cargo clippy -j 4 -p silk-models -p silk-runtime --all-targets -- -D warnings`
  - `cargo test -j 4 -p silk-models -p silk-runtime`
  - Cross-file CodeRadar: `OnnxSidecarManager` aggregate methods <= 18, WMC <= 45.

### C2. Untangle `AgentLoop` (43 methods across 3 files, WMC 132) & `AgentKernel` Hub (`run_detached`/`run_sync`)
- **Repo:** Silk | **Recommended Agent:** Claude Opus `medium`
- **Owned files:**
  - `crates/silk-core/src/agent_loop/{mod,config,events,model_call}.rs`
  - `crates/silk-nodes/src/kinds/agent.rs`
- **What needs to be done:**
  1. **`AgentLoop`:** Move `model_call.rs` methods onto a dedicated `ModelCaller<'a>` struct and `events.rs` onto `RunEmitter` so `model_call.rs` and `events.rs` have **zero** `impl AgentLoop` blocks. Keep `AgentLoop` focused on top-level run orchestration (<= 22 methods, WMC <= 65).
  2. **`AgentKernel` (`crates/silk-nodes/src/kinds/agent.rs`):** Unify `run_detached` and `run_sync` (fan-out 14 duplicate) into one shared `execute_run` parameterized by a small `DeliveryMode` (`Sync` vs `Detached`), eliminating the duplicated setup/wiring fan-out.
- **What is NOT allowed:**
  - **FORBIDDEN:** Leaving `impl AgentLoop` blocks in `model_call.rs` or `events.rs`.
  - Zero change to event ordering or the 42 frozen parity scenarios.
- **Gates:**
  - `cargo fmt --all --check`, `cargo clippy -j 4 -p silk-core -p silk-nodes --all-targets -- -D warnings`
  - `WEAVE_CONTRACTS=D:/User/Documents/Python/Weave/crates/weave-contracts/contracts cargo test -j 4 -p silk-core -p silk-nodes`

### C3. Untangle `OkfDaemonManager` (WMC 55 -> < 35; 0 Silk God Classes)
- **Repo:** Silk | **Recommended Agent:** Claude Opus `medium`
- **Owned files:**
  - `crates/silk-okf/src/daemon.rs`
  - `crates/silk-okf/src/lib.rs` (only for `mod` declaration if adding a submodule)
  - Optional new `crates/silk-okf/src/handshake.rs`
- **What needs to be done:**
  - Extract start-handshake / owner-attachment logic (`StartHandshake` struct owning spawn args, poll deadline, and `Tail`) out of `OkfDaemonManager` so `OkfDaemonManager` drops below WMC 35 (eliminating Silk's **last** god-class!).
- **What is NOT allowed:**
  - Do **not** regress `R1`/`R7` owner-only log rotation or `P5` stderr preservation.
  - **FORBIDDEN:** Putting `impl OkfDaemonManager` in the new module.
- **Gates:**
  - `cargo fmt --all --check`, `cargo clippy -j 4 -p silk-okf --all-targets -- -D warnings`
  - `cargo test -j 4 -p silk-okf`
  - CodeRadar: **0** god-classes across the entire Silk workspace!

---

## Wave D — True Component Extraction: Weave Core & View (§5.3, §6.1, §6.3)

### D1. Untangle `Engine` (169 methods across 5 files, WMC 436)
- **Repo:** Weave | **Recommended Agent:** Claude Opus `medium`
- **Owned files:**
  - `crates/weave-core/src/engine/{mod,topology,scheduler,shape,params}.rs`
- **What needs to be done:**
  - Stop spreading 169 `impl Engine` methods across 5 files. Introduce owned internal sub-structs inside `Engine` (`topology: Topology`, `scheduler: Scheduler`, `params: ParamStore`) or explicit scoped views (`ShapeSession<'a>`) so internal graph/scheduling/shape/param mechanics live on the sub-structs that own their data, while `Engine`'s public API remains a clean facade (<= 65 methods on `Engine`).

    > ⚠️ **Amendment:** **Contradiction.** `Engine` has **129 `pub fn` methods** at baseline (`mod.rs` 48, `params.rs` 23, `scheduler.rs` 31, `topology.rs` 19, `shape.rs` 8). "<= 65 methods" together with "FORBIDDEN: breaking any public method signature" cannot both hold. Also, the names differ from the §1 diagram (`TopologyState/SchedulerState/ShapeApplier` vs `Topology/Scheduler/ParamStore/ShapeSession`). See §3, AM-19 and AM-20.

- **What is NOT allowed:**
  - **FORBIDDEN:** Breaking `pub struct Engine`, `NodeId(pub u32)`, or any public method signature on `Engine`.
  - **FORBIDDEN:** Adding a second uid index or un-generationed free list (per `09-IMPROVEMENT-PLAN-AMENDMENTS.md` A6).
- **Gates:**
  - `cargo fmt --all --check`, `cargo clippy -j 4 -p weave-core -p weave-control -p weave-view -p weave-dev --all-targets --no-deps -- -D warnings`
  - `cargo test -j 4 -p weave-core -p weave-control -p weave-view`

### D2. Untangle `CanvasView<C>` & Remaining `weave-view` / `weave-plugin` Hotspots (§5.3, §6.3)
- **Repo:** Weave | **Recommended Agent:** Claude Opus `medium`
- **Owned files:**
  - `crates/weave-view/src/lib.rs` (or `canvas.rs` where `CanvasView<C>` lives)

    > ⚠️ **Amendment:** `CanvasView<C>` lives in `crates/weave-view/src/canvas.rs`. See §3, AM-21.

  - `crates/weave-view/src/form.rs`
  - `crates/weave-view/src/subway.rs`
  - `crates/weave-plugin/src/lib.rs`
- **What needs to be done:**
  1. **`CanvasView<C>` (86 methods, WMC 308):** Extract owned `Viewport` (pan/zoom/coordinate transforms) and `HitTest` / `GestureState` sub-structs so `CanvasView<C>` drops below 50 methods and `pointer_down` (CC 21) <= CC 14.
  2. **`form.rs::field` (CC 38):** Split by field/control kind into focused builders so `field` <= CC 15.
  3. **`subway.rs`:** Decompose `RouteCtx::astar` (CC 25 -> <= 15), `compute_subway_routes_with_stats_internal` (223 LOC, fan-out 12 -> <= 80 LOC), and flatten `compute_inflations` (depth 7 -> <= 4).
  4. **`weave-plugin/src/lib.rs::Host::load_one` (185 LOC, CC 21):** Split into manifest validation, backend instantiation, and registration helpers (<= 60 LOC, CC <= 12).
- **What is NOT allowed:**
  - Do **not** pull `weave-core` or `gpui` into `weave-view` default features.
  - Do **not** alter subway routing output, form JSON schema, or plugin load diagnostics.
- **Gates:**
  - `cargo fmt --all --check`, `cargo clippy -j 4 -p weave-view -p weave-plugin --all-targets --no-deps -- -D warnings`
  - `cargo test -j 4 -p weave-view -p weave-plugin`

---

## Wave E — True Component Extraction: `WeaveWindow` (336 methods, 38 fields -> Thin Shell + GPUI Entities) (§6.2)

> **Architectural Goal:** Dismantle the 336-method, 38-field `WeaveWindow` god struct by extracting **real GPUI `Entity<T>` / owned components** that own their own state and communicate with `WeaveWindow` via typed events or a narrow handle — never `&mut WeaveWindow`. Execute E1 -> E2 -> E3 -> E4 sequentially (each merges cleanly before the next starts, since all touch `WeaveWindow` fields in `apps/weave-gpui/src/lib.rs`).

### E1. Extract `GroupDialog` & `Minimap` Components
- **Repo:** Weave | **Recommended Agent:** Claude Opus `medium`
- **Owned files:**
  - `apps/weave-gpui/src/group_dialog.rs`
  - `apps/weave-gpui/src/map.rs`
  - `apps/weave-gpui/src/lib.rs`
  - `apps/weave-gpui/src/dock.rs` (call sites only)
- **What needs to be done:**
  1. Turn `GroupDialog` (currently 14 methods on `WeaveWindow`, `group_dialog_element` 271 LOC) into its own `struct GroupDialog` / GPUI `Entity<GroupDialog>` owning all group-dialog state fields, emitting a typed `GroupDialogEvent` (`Confirm { ... }`, `Cancel`), and decomposing `group_dialog_element` into <= 80 LOC helpers.

     > ⚠️ **Amendment:** A `pub struct GroupDialog` already exists (`group_dialog.rs:36`) as a state struct. So does `pub(crate) struct MenuController` (`menu.rs:1680`), which E3 refers to, and `DockHost` (`dock.rs:1291`). The work is moving *methods* onto them. See §3, AM-24.

  2. Turn `Minimap` (`map.rs`, 9 methods on `WeaveWindow`) into its own owned `struct Minimap` / `Entity<Minimap>` taking a read-only viewport/layout snapshot and emitting pan/jump commands.
  3. Delete their fields and `impl WeaveWindow` blocks from `WeaveWindow` (reducing `WeaveWindow` by ~23 methods and removing their fields).
- **What is NOT allowed:**
  - **FORBIDDEN:** Leaving `impl WeaveWindow` methods in `group_dialog.rs` or `map.rs`.
  - Do **not** break any existing GPUI selector (`group-dialog:*`, etc.) or shell test.

### E2. Extract `InspectorPanel` GPUI Entity (53 methods)
- **Repo:** Weave | **Recommended Agent:** Claude Opus `medium`
- **Owned files:**
  - `apps/weave-gpui/src/inspector_pane.rs`
  - `apps/weave-gpui/src/lib.rs`
  - `apps/weave-gpui/src/dock.rs` (panel host wiring only)
- **What needs to be done:**
  1. Extract `InspectorPanel` as an owned GPUI `Entity<InspectorPanel>` owning inspector-specific state (item models, subscriptions, scroll/collapse state) with a clear boundary: `(selected target snapshot, node/group form data)` in -> typed `InspectorCommand` (`SetParam`, `RunAction`, `EditGroup`, `TogglePin`, ...) out.
  2. Decompose `field_row` (CC 24 -> <= 14) and `panel_body` (CC 23 -> <= 14) inside `InspectorPanel`.
  3. Where controls have `lace-widgets` counterparts, route through them consistently.

     > ⚠️ **Amendment:** **Conflicts with the agreed GPUI rule**: every control moves to its lace-widgets counterpart **all at once**, not panel by panel. Doing it only inside E2 leaves mixed controls. See §3, AM-25.

  4. Remove the 53 `impl WeaveWindow` methods from `inspector_pane.rs`.
- **What is NOT allowed:**
  - **FORBIDDEN:** Passing `&mut WeaveWindow` into `InspectorPanel` rendering or event handlers.
  - Do **not** regress `W4.2`/`G1` pure render or `P7` stream-truncation banner (`inspector:stream-dropped`).

### E3. Extract `MenuBar` Component (51 methods)
- **Repo:** Weave | **Recommended Agent:** Claude Opus `medium`
- **Owned files:**
  - `apps/weave-gpui/src/menu.rs`
  - `apps/weave-gpui/src/lib.rs`
  - `apps/weave-gpui/src/dock.rs` (menu bar slot only)
- **What needs to be done:**
  1. Extract `MenuBar` (expanding `MenuController` into a full owned component/`Entity<MenuBar>`) owning menu open/hover/search state, building rows from a read-only `MenuSnapshot`, and emitting typed `MenuCommand` values that `WeaveWindow` flushes edits and executes.
  2. Decompose `menu_rows` (CC 23, depth 6, 197 LOC), `field_rows` (CC 25), and `run_action` (CC 23) inside `MenuBar` so every method is <= CC 15 and depth <= 4.
  3. Remove the 51 `impl WeaveWindow` methods from `menu.rs`.
- **What is NOT allowed:**
  - **FORBIDDEN:** Leaving `impl WeaveWindow` methods in `menu.rs` (except a thin `dispatch_menu_command(&mut self, cmd: MenuCommand, ...)` on `WeaveWindow`).
  - Preserve the single pre-dispatch `flush_all_edits` invariant.

    > ⚠️ **Amendment:** `menu.rs` calls `flush_all_edits` from **three** sites (`:1270`, `:1700`, `:1708`). Write down which one is "the single pre-dispatch" flush before extracting. `CanvasMenu` (`menu.rs:461`) is not covered by E3 at all. See §3, AM-24.


### E4. Extract `CanvasController` & `DockManager` Boundaries (Thin `WeaveWindow` Shell)
- **Repo:** Weave | **Recommended Agent:** Claude Opus `medium`
- **Owned files:**
  - `apps/weave-gpui/src/canvas_pane.rs`
  - `apps/weave-gpui/src/dock.rs`
  - `apps/weave-gpui/src/lib.rs`
- **What needs to be done:**
  1. Move `canvas_pane.rs`'s card/port/group builders onto a `CanvasRenderer<'a>` / `CanvasController` struct (and flatten `port_elements` from depth 7 to <= 4).
  2. Move `dock.rs`'s dock arrangement & panel-placement logic onto `DockHost` (which already exists as a struct!) instead of `impl WeaveWindow` (76 methods).
  3. Target for `WeaveWindow` after E4: **<= 18 fields**, **<= 75 aggregate methods across all files** (down from 336 methods / 38 fields / WMC 1134!).

     > ⚠️ **Amendment:** **Targets disagree:** §1 says <= 15 fields / <= 60 methods; E4 and §2 say <= 18 / <= 75. The arithmetic is tight too: `edit_buffer` 22 + `file` 20 + `lib` 18 + `app_shell` 7 + `title` 6 = **73 methods no E task touches**, so <= 75 leaves room for 2 coordinator methods in total and <= 60 is impossible. See §3, AM-22.

- **What is NOT allowed:**
  - **FORBIDDEN:** Mutating state during `render()` / `surface()`.
  - Do **not** break any `shell`, `app_shell`, `remote`, `theme`, `silk_app_shell`, or `silk_shell` test.
- **Gates (after each of E1, E2, E3, E4):**

  > ⚠️ **Amendment:** Rule 0.2 requires a cross-file CodeRadar check per structural task, but no E gate lists one. There is also no keyboard/focus test (extracting entities moves `FocusHandle`s) and no manual run of the app. See §3, AM-26.

  - `cargo fmt --all --check`
  - `cargo clippy -j 2 -p weave-gpui --all-targets --no-deps -- -D warnings`
  - `cargo clippy -j 2 -p weave-gpui --features silk --all-targets --no-deps -- -D warnings`
  - `cargo test -j 2 -p weave-gpui`
  - `cargo test -j 2 -p weave-gpui --features silk --test silk_app_shell --test silk_shell`

---

## 2. Final Perfection Verification & Release Gate (`R4`)

Before tagging **Silk `v0.5.5`** and **Weave `v0.2.5`**:

1. **Cross-File CodeRadar Spaghetti Audit (Must Pass All Thresholds):**
   - **God classes (per-file AND cross-file aggregate):** **0** in Silk, **0** in Weave.

     > ⚠️ **Amendment:** **Cannot be met with Waves A–E.** No task touches `Document` (65 methods, WMC 185), `History<O>` (51), `ProcessBackend` (WMC 108), `WasmBackend` (93), `Server` (87), `plugin::Host` (79), `Nd` (86), `SilkRuntime` (90) or `AgentKernel` (WMC 132; C2 only merges two of its methods). See §3, AM-27.

   - **`WeaveWindow`:** <= 75 aggregate methods (down from 336), <= 18 fields (down from 38).
   - **`Engine`:** <= 65 aggregate methods (down from 169).
   - **`OnnxSidecarManager`:** <= 18 aggregate methods (down from 50).
   - **File-level call cycles (SCC >= 2):** **0** in Silk, **0** in Weave.
   - **Production clones (`>= 0.9`, excl. `#[cfg(test)]` & intentional C template):** **<= 2** in Silk, **<= 1** in Weave.
   - **Rust `TODO`/`FIXME` & stubs:** **0** in both repos.

     > ⚠️ **Amendment:** This is already 0 in both baselines (`TODO|FIXME|todo!|unimplemented!`), so it is a guard, not work. See §3, AM-35.

2. **Full Multi-Tier Verification:**
   - Silk: `fmt`, `clippy --workspace -D warnings`, cross-target Linux & macOS clippy on `silk-sandbox`, full `--workspace` tests (incl. `R1`, `R6`, `R10`, `R13` tests), `xtask pins --weave`, `cargo deny check bans licenses sources`.
   - Weave: `fmt`, all 3 clippy tiers, all headless/control/dev/provider (incl. `component_tool`, `conform`, `function`, `native` on Windows!), GPUI, Silk GPUI, and Python SDK tests, `cargo deny check bans licenses sources`, headless `cargo tree` check.
3. **CI Gate (`R4`):**
   - **Silk `v0.5.5`:** Push `dev_rustify` first and confirm GitHub Actions Linux CI (with the new `fontconfig.pc` apt step) is **green** before tagging `v0.5.5`!
   - **Weave `v0.2.5`:** Do **not** tag `v0.2.5` until either GitHub Actions billing is unblocked and CI runs green, or the user explicitly approves a local-verified tag without CI release artifacts.

     > ⚠️ **Amendment:** **Missing step:** Weave must **repin Silk `v0.5.5`** (submodule) and re-copy the vendored contracts *before* the Weave gates run. Order: Silk tag, then Weave repin, then Weave gates, then Weave tag. Retroactive CI for v0.2.3/v0.2.4 is also missing. See §3, AM-28 and AM-29.

---

## 3. Amendments: gaps, contradictions and warnings (added 2026-12-10)

> **Nothing above this section was changed.** The `⚠️ Amendment` callouts in the plan body are additions that point here. Every `file:line` was checked against the plan's baselines, Weave `5f0d980` and Silk `b549c2d`. Where an amendment corrects [review 16](16-FOURTH-FIX-AND-REFACTOR-REVIEW.md) itself, it says so.

### Summary

| Kind | Amendments |
|---|---|
| **Contradictions that block a task as written** | AM-1 (R1 rotation design), AM-11 (R12), AM-19 (Engine <= 65 vs public API), AM-22 (WeaveWindow targets), AM-27 (0 god classes) |
| **Number or name mismatches inside the plan** | AM-18, AM-20, AM-22, AM-24 |
| **Wrong file or symbol names** | AM-3, AM-6, AM-7, AM-21, AM-24 |
| **Hazards** | AM-9, AM-10, AM-12, AM-13 |
| **Missing work or gates** | AM-4, AM-5, AM-8, AM-14, AM-15, AM-26, AM-28 – AM-33 |
| **Corrections to review 16** | AM-11, AM-16, AM-17 (summarised in AM-34) |

---

### Wave A

#### AM-1: R1 "rotate under the database lock" is not available to Silk *(blocks A1.1)*

- In the start path, `open_stderr` runs **before** `spawn_owner` (`daemon.rs:265-267`), because the child inherits the handle as its stderr.
- The database lock belongs to the **`okf serve` child**, which takes it after spawn. Silk only learns the outcome (`Waiting::Record` or `Waiting::Locked`) afterwards. So Silk cannot "rotate under the database lock".
- Rotating *after* `Waiting::Record` for our own `child_pid` repeats R1 against our own child, which is already writing the base file.
- "After confirming no active owner exists before spawning" is a check-then-act race: two Silk processes starting at once can both see no owner. One rotates while the other's child has already opened the file.

Workable options, to be chosen before A1 starts:

1. **Silk-side rotation lock.** Use an advisory lock file such as `<db>.serve.err.lock`, held across "probe for a live owner, rotate, open, spawn". Any process that finds a live discovery record or a lock holder skips rotation.
2. **Rotate only when the discovery record is absent and its pid is dead**, and accept the residual race. Document it, and add the R7 identity check so the race cannot cross files.
3. **Let `okf serve` rotate its own stderr** (an okfgraph change). This also fixes the "long-running owner never rotates" half of R7.

Option 3 is the only one that bounds a long-lived owner's log.

#### AM-2: The R1 test needs an ownership seam *(A1.2)*

- Today the bug is visible by calling `open_stderr` directly; my probe did exactly that.
- After the fix, rotation depends on the ownership decision, so a test that only calls `open_stderr` no longer exercises it.
- Use `crates/silk-okf/src/fake.rs::FakeOwner` to stand in for a live owner, and assert on the *start* path.
- The test must also run on Linux. `rust.yml:218` runs `silk-okf` `--ignored` tests single-threaded, so mark it accordingly if it is slow.

#### AM-3: R7: `Tail` reads by path today; "keep" is a change *(A1.3)*

- `Tail::at(stderr, start_offset)` (`daemon.rs:272`) stores the **path**, and every `Tail::read` re-opens it.
- Holding the handle would work: Rust opens files with `FILE_SHARE_DELETE`, so it would not block a rename (the same reason R1 happens). But it ties the `Tail`'s lifetime to an open handle for the whole wait.
- The alternative is to record `(volume serial, file index)` / `(dev, ino)` at `open_stderr` and treat a mismatch on re-open as "rotated; read `.1` from `from`".
- Either way, this needs its own failing-first test (AM-30).

#### AM-4: Silk CI step: copy all six packages; a worker cannot prove it *(A1.4, rule 6)*

- `coverage.yml:60-65` installs `libfontconfig1-dev libfreetype6-dev libxkbcommon0 libxkbcommon-x11-0 libgl1 libegl1`.
- The plan names only the first two. Clippy will pass with two, but `rust.yml:91` (`cargo test --workspace`) also links and **runs** `silk-gpui` tests, which need the X/GL runtime libraries.
- "YAML validation" does not prove the fix. Workers may not push (global rule 6), so the coordinator must own the proof: push to a branch and wait for a green `rust` run.

#### AM-5: R6 changes a public signature and needs an env seam *(A2.1)*

- `pub fn control_token(explicit: Option<String>) -> Option<String>` (`silk-tools/src/weave.rs:219`) has no error channel. Returning an error means `Result<Option<String>, _>`, a **public API change**, and every caller (`Transport::tcp`) must handle it.
- The function reads `std::env` directly. A test of "unreadable file errors even when `WEAVE_CONTROL_TOKEN` is set" therefore needs a `control_token_with(explicit, env: impl Fn(&str) -> Option<OsString>)` seam. Otherwise it breaks A2's no-`set_var` rule. Weave already has the pattern (`launch_token_with`).
- Decide the error *text* deliberately: it is user-facing in the `weave` tool's output.

#### AM-6: R10: wrong symbol, and the scope is smaller than described *(A2.2)*

- `resolve_program_with` does not exist. The resolver is `runnable_in(program, path: Option<&OsStr>)` (`silk-sandbox/src/process.rs:455`), and it **already** takes `PATH` as a parameter, with tests at `:974-984`.
- It is used only by `refused_the_program` (`:429`), via `runnable` (`:449`), which reads **Silk's** `PATH`. Its own doc says it is "a classification, never a gate": it only decides whether a `PermissionDenied` is called "unexecutable image" or "guard refused".
- The OS and Rust's `Command` resolve the actual spawn, and they honour a `PATH` set on the child.
- The fix is to thread the child's effective `PATH` from `spawn_program` (`:367`) into `refused_the_program`. Nothing else should change.
- Correction to review 16: R10 was described as a resolution bug. It is a mis-*classification* bug, Low at most.

#### AM-7: R13-Silk: fix `close_session`, not reconcile *(A2.3)*

- `close_session(slot)` (`supervisor.rs:711-715`) closes the session and **drops `slot.waiting`**.
- It is called by reconcile (`:662`) and by `handle_close_node` (`:703`), so both paths leak.
- `handle_close` (`:691-694`) and shutdown (`:511-512`) already send `McpError::Closed(..)`.
- Send `Closed` inside `close_session`, with a reason argument, so all three paths share one implementation.

#### AM-8: Cross-target clippy gates need setup and may not work from Windows *(A2 gates)*

- They need `rustup target add x86_64-unknown-linux-gnu aarch64-apple-darwin`.
- `cargo clippy --target` still runs build scripts. Any `cc`/`pkg-config` dependency of `silk-sandbox` fails when cross-checking from Windows.
- Prove both commands pass on the **baseline** before making them gates. Otherwise a worker will be blocked by its environment, not its change.

#### AM-9: R5/R3: what the backstop and `abort_write` can and cannot do *(A3.1, A3.2)*

- **R5 is a behaviour change.** A subscriber stalled for more than 60 s is disconnected again. That is the opposite of Q2's goal, only with a longer fuse. It belongs in the control-protocol doc and the changelog, not only in a code comment.
- **Why the backstop is the only real lever.** On Windows, `TcpStream::try_clone` duplicates the socket handle (`WSADuplicateSocketW`), so dropping the server's clone does **not** close the writer's socket. And `shutdown` does not reliably wake a `send` blocked against a non-reading, half-closed peer.
- **`abort_write` has a narrow role.** An `AtomicBool` checked *before* each write stops the *next* write only. It cannot interrupt one in progress.
- If A3 implements it, `end()`'s doc must describe exactly that. Rule: every symbol a doc names must exist (R3's original sin).

#### AM-10: R8 legacy sweep can delete another host's live token *(A3.4, hazard)*

- Host-labelled names exist precisely because a state directory can be shared (an NFS or roaming home, and the macOS case in R8).
- Legacy `control-<pid>.token` names carry **no host**, and the "pid is dead" test is local only. Sweeping them can delete a token that a running Weave on **another machine** still serves.
- Guard it. For example, sweep legacy files only if their mtime is older than a threshold *and* the pid is dead locally. Or do not sweep them at all and document a manual cleanup.
- This deletes user files, so it needs a failing-first test (AM-30).

#### AM-11: R12 cannot produce a compile error; review 16 overstated it *(A4.2, correction)*

- `StaleBatch::apply_view_event` (`crates/weave-view/src/graph.rs:273-288`) matches `event["kind"].as_str()`, a **JSON string**. There is no `ViewEvent` enum, so "any new variant causes a compile error" is impossible.
- Its only caller (`graph.rs:507`) already routes exactly `"view.select" | "view.focus" | "app.relaunch_requested"`, so the catch-all can only ever see `app.relaunch_requested` today.
- The honest fix is an explicit `"app.relaunch_requested"` arm plus `_ => debug_assert!(false, "unrouted view event {kind}")`.
- Better: share one `const` list of view-event kinds between the router at `:507` and the match, so adding a kind in one place without the other fails a unit test.
- Correction to review 16 (R12): the risk is lower than stated. It is a Nit.

#### AM-12: R13-Weave: no "layout/sync event path" exists, and the move conflicts with A4's own rule *(A4.3)*

- `center_when_settled` (`apps/weave-gpui/src/dock.rs:1477-1497`) needs the canvas's **laid-out size**, which is known only during layout. It also deliberately waits a frame (`request_animation_frame`) for the dock splits to settle.
- Moving it out of `surface` means one of:
  - recording the size in a `canvas(prepaint)` callback and centring in a `cx.on_next_frame` / `cx.defer` closure; or
  - observing window bounds.
- Either way it needs new code on `WeaveWindow` or a free function taking `&mut WeaveWindow`. That collides with A4's "Do **not** add any new methods to `WeaveWindow` in `dock.rs`" and with global prohibition 1.
- State the allowance explicitly, for example "one free function in `dock.rs`", or move R13-Weave into E4, which owns `dock.rs` and the render-purity rule anyway.
- A failing-first test of "render does not mutate" also needs a seam, such as a render counter or a debug assertion on mutated fields during `surface`.

#### AM-13: Provider path fix: confirm the cause first; `strip_prefix` will not work *(A4.4, hazard)*

- **The cause is a likely trigger, not a confirmed one.** Review 16 found that all four suites fail even when run serially, and that a plain `cargo build` into the same folder succeeds. Setting a `\\?\` `CARGO_TARGET_DIR` by hand did **not** reproduce it.
- **Step 1: confirm the cause.** Print `guest_target()`. Then run one suite with `workspace()` built **without** `canonicalize()`. Only then commit the fix.
- **`strip_prefix` will not work.** `Path::new(r"\\?\C:\x").strip_prefix(r"\\?\")` fails, because `\\?\C:` is one `Prefix(VerbatimDisk)` component. Either:
  - rebuild from the string (`s.strip_prefix(r"\\?\")` on `to_str()`, only for `VerbatimDisk`; UNC verbatim paths need `\\` added back); or
  - drop `canonicalize()` and normalise `..` lexically.
  `dunce` would be a new dependency, which A4 forbids.
- **Other sites.** The same `canonicalize()` + `target/p4-guests` pattern is in `crates/weave-control/tests/native_plugins.rs:25,52` and `crates/weave-lint-rust/tests/cli.rs:16`. Neither is in A4's owned files, and neither is in any gate. Add them, or the fix is partial.

#### AM-14: Python gates must use the project interpreter *(A4, B2)*

`python -m unittest …` resolves to whatever `python` is first on `PATH`. Run Weave's Python with the `developenv` interpreter (`…\developenv\Scripts\python.exe`). Otherwise a gate can pass against the wrong site-packages.

---

### Wave B

#### AM-15: B1's clone list is incomplete and the gate counts test code *(B1)*

The 11 "production" groups in review 16 §5.4 were:

| Group | In B1? |
|---|---|
| gguf_loader / hf_download, the 4-way, the 3-way, tool_tree / whitelist, hook_popover / model_picker, `silk-onnx-serve models.rs:275/410`, gguf_pool / pool_monitor, `vram.rs:414/454` | yes (8) |
| `crates/silk-ledger/src/store.rs:86-92` vs `:98-104` | **no**: add it to B1's owned files |
| `crates/silk-mcp/src/bin/fake-mcp-server.rs:130/156` | test fixture binary: exclude |
| classifier / embedder / reranker loader `:180-241` | `cfg(test)`: exclude (B1 says so) |

"11 to <= 2" must say whether test code counts. If it does, B1 cannot reach <= 2 without touching test code, which B1 forbids. If it does not, the real baseline is 9, and B1 as written leaves 1 (silk-ledger).

#### AM-16: B2: `pulse.rs` location, and the cost of deduping tiny clones *(B2, correction)*

- `pulse.rs` is `apps/weave-gpui/src/pulse.rs`. Review 16 §5.4 wrongly said `weave-control`; plan 17 has it right.
- Sharing it with `crates/weave-core/src/node.rs:56-65` means making a `weave-core` helper **public**. That is a public API addition, which AM-32 should record.
- The clones are small: `edit_buffer.rs` 419-422 / 597-600 / 742-745 and `document.rs` 814-817 / 845-848 are **4 lines each**. Dedupe them only if the shared helper has a name that explains *why*; otherwise prefer a comment over an abstraction.

#### AM-17: B3: `call_with` is already a flat dispatch *(B3, correction)*

- `call_with` (`crates/weave-silk/src/control.rs:162-184`) is a single `match method { "x" => x(runtime, params), … }` with one line per method.
- Its CC of 20 is the arm count, and its fan-out of 18 is one handler per method. That is a dispatch table already, not spaghetti. Review 16 §6.4 ranked it "the worst" hub; that was an overstatement.
- Handlers come in three shapes: `(runtime)`, `(runtime, params)` and `(runtime, params, compiled)`. A `HashMap` table needs adapter closures, which adds indirection for no behavioural gain.
- Recommendation: keep the `match`, and add a test that every method in the Silk namespace descriptor has an arm and vice versa. If the table is kept, the `METHOD_NOT_FOUND` message (`unknown silk method {other:?}`) must stay byte-identical.
- `lang::check` is the real target. `Lang` has **five** variants (`Rust, C, Cpp, Ts, Python`), and C/Cpp share one branch, so `check_c` must take the C++ flag.

---

### Wave C / D

#### AM-18: C1: facade numbers disagree, and there are 16 public methods to keep *(C1)*

- The C1 text says <= 15 methods / WMC <= 35; the C1 gate and §2 say <= 18 / WMC <= 45.
- At baseline, `onnx/mod.rs` has 13 `pub fn`, `client.rs` 2 and `discovery.rs` 1: **16** public methods. If they are all on `OnnxSidecarManager` and "do not change any `pub` export" holds, the facade keeps at least 16 delegators. The 15-method target is then impossible; 18 is feasible.
- Use one number everywhere.

#### AM-19: D1: Engine's public API is 129 methods; "<= 65 and no signature break" is impossible *(D1, blocks)*

- At baseline, `impl Engine` has **129 `pub fn`**: `mod.rs` 48, `scheduler.rs` 31, `params.rs` 23, `topology.rs` 19, `shape.rs` 8.
- "Engine's public API remains a clean facade (<= 65 methods)" plus "FORBIDDEN: breaking … any public method signature on `Engine`" cannot both be true.
- Choose one:
  - **(a)** Count only *non-public* methods towards the target, keeping all 129 as one-line delegators. The aggregate then stays at 129 or more, and §2's "Engine <= 65" fails.
  - **(b)** Allow a deprecation cycle: move groups of methods to `engine.topology()`, `engine.params()` and similar accessors, keep `#[deprecated]` delegators for one release, then remove them. This is a public API change and needs AM-32's diff gate plus the callers in `weave-control`, `weave-view`, `weave-provider`, `weave-silk`, `weave-gpui` and `weave-dev`.
  - **(c)** Relax the target to what (a) yields.
- Without this decision a D1 worker will either break the rule or miss the gate.

#### AM-20: D1: names and gates *(D1)*

- The §1 diagram says `TopologyState / SchedulerState / ShapeApplier`; the D1 text says `Topology / Scheduler / ParamStore / ShapeSession<'a>`. Pick one.
- The D1 gates compile only `weave-core / weave-control / weave-view / weave-dev`. `Engine` is also used by `weave-provider`, `weave-silk`, `weave-host` and `apps/weave-gpui`. Add `cargo check --workspace --all-targets` and the GPUI tier, even if the public API is meant to be unchanged.
- A6 from report 09, which D1 cites (no second uid index, no un-generationed free list), still stands.

#### AM-21: D2: owned file *(D2)*

`CanvasView<C>` lives in `crates/weave-view/src/canvas.rs` (`pointer_down` is at `canvas.rs`), not `lib.rs`. List `canvas.rs` explicitly so ownership is not ambiguous between parallel workers.

---

### Wave E

#### AM-22: `WeaveWindow` targets disagree, and the arithmetic is tight *(E4, §1, §2)*

- §1 says **<= 15 fields / <= 60 methods**. E4 and §2 say **<= 18 fields / <= 75 methods**.
- The baseline split is: dock 76, canvas_pane 60, inspector_pane 53, menu 51, edit_buffer 22, file 20, lib 18, group_dialog 14, map 9, app_shell 7, title 6.
- E1–E4 touch group_dialog, map, inspector_pane, menu, canvas_pane and dock: 263 methods.
- The untouched remainder is edit_buffer 22 + file 20 + lib 18 + app_shell 7 + title 6 = **73**.
- So <= 75 means *every* dock and canvas_pane method leaves, and the whole of Wave E may add **two** coordinator methods. At the same time, E3 already permits `dispatch_menu_command`, and each new entity needs a subscription handler (AM-23).
- <= 60 is impossible without also extracting `edit_buffer` (for example an `EditBuffers` component owning pending edits) and `file` (a `DocumentFile` controller).
- Either add an **E5** for those two files, or set the target to about 85 methods and say why.

#### AM-23: Global prohibition 1 vs the coordinator methods Wave E needs *(rule 0 #1, E3)*

- Prohibition 1 forbids adding any `impl WeaveWindow` method.
- But each extracted `Entity<T>` emits events, and the window must subscribe (`cx.subscribe(&entity, Self::on_inspector_event)`), which is a method or a closure. E3 itself allows `dispatch_menu_command`.
- Write the rule as: **at most one subscription/dispatch method per extracted component, no other new `WeaveWindow` methods**. Otherwise workers will either break the rule or hide logic in long closures.

#### AM-24: Existing structs, an uncovered menu, and `flush_all_edits` call sites *(E1, E3, E4)*

- These already exist:
  - `pub struct GroupDialog` (`apps/weave-gpui/src/group_dialog.rs:36`), state only, with its 14 methods still on `WeaveWindow`;
  - `pub(crate) struct MenuController` (`menu.rs:1680`);
  - `pub(crate) struct DockHost` (`dock.rs:1291`).
- The task is moving *methods and fields* onto them, not creating them. Say so, so a worker does not create a second `GroupDialog`.
- `pub struct CanvasMenu` (`menu.rs:461`, the canvas context menu) is not mentioned by E3 or E4. Assign it.
- **"The single pre-dispatch `flush_all_edits` invariant".** `menu.rs` calls `flush_all_edits` at `:1270`, `:1700` and `:1708`, and `canvas_pane.rs:2094` and `file.rs:203,225` call it too. Write down the invariant precisely, for example "every `MenuCommand` is preceded by exactly one flush, done by the window, never by the component", and add a test for it before extraction.

#### AM-25: lace-widgets: "all at once", not per panel *(E2)*

- The agreed GPUI rule is that every control uses its lace-widgets counterpart, all at once, with `gpui-kit` only where Lace has none.
- E2.3 migrates only the inspector's controls. That leaves menus, dialogs and dock controls on the old kit, a mixed state the rule exists to prevent.
- Either make the lace-widgets migration its own task across *all* GPUI files (before or after Wave E), or drop E2.3.

#### AM-26: Wave E gates are missing the structural check, focus tests and a real run *(E gates)*

- **No CodeRadar check.** Rule 0.2 requires a cross-file aggregate check per structural wave, but the E gates list only fmt, clippy and tests. Add the aggregate `WeaveWindow` methods/fields count (AM-31) to **each** of E1–E4, with an intermediate target.
- **No focus tests.** Extracting entities moves `FocusHandle`s. Keyboard shortcuts, Tab order and Escape-to-close (group dialog, menus) can silently stop working. Add a `shell` test per extracted component that drives one keyboard path.
- **No manual check.** GPUI regressions are often visual. Add a manual smoke run of the app per E task: open a graph, use the inspector, open a menu, open the group dialog, dock and undock.

---

### Release gate (§2)

#### AM-27: "0 god classes (per-file AND cross-file aggregate)" cannot be met by Waves A–E *(blocks the release gate)*

No task touches these large types (review 16 §5.1 and §6.1):

| Type | Size | Covered by |
|---|---|---|
| `weave-core` `Document` | 65 methods, WMC 185 | — |
| `weave-core` `History<O>` | 51 methods, WMC 93 | — |
| `weave-provider` `ProcessBackend` | WMC 108 | — |
| `weave-provider` `WasmBackend` | WMC 93 | — |
| `weave-control` `Server` | WMC 87 | A3 adds to it |
| `weave-plugin` `Host` | WMC 79 | D2 splits `load_one` only |
| `weave-numpy` `Nd` | WMC 86 | — |
| Silk `SilkRuntime` | WMC 90 | — |
| Silk `AgentKernel` | 45 methods, WMC 132 | C2 merges 2 methods |

Either define "god class (aggregate)" with explicit thresholds and an exclusion list (for example, data-heavy facades like `Document` and `History`), or add waves for these types. As written, the release gate can never pass.

#### AM-28: Missing step: Weave repins Silk 0.5.5 and re-copies the vendored contracts *(§2.3)*

- Weave tracks Silk as a submodule on Silk's `dev_rustify`, and carries vendored copies of the contracts.
- The release order must be:
  1. Silk gates;
  2. Silk tag `v0.5.5` after green CI;
  3. Weave submodule bump to `v0.5.5`, with the vendored contracts re-copied;
  4. Weave gates, including the GPUI `--features silk` tier;
  5. Weave tag `v0.2.5`.
- §2 lists the two tags independently and has no repin step. Without it, Weave `v0.2.5` would ship against Silk 0.5.4 and none of Wave A's Silk fixes.

#### AM-29: R4 follow-ups that no task owns *(§2.3)*

- **Billing.** Unblocking GitHub Actions billing is an account action only the user can take, and no wave lists it. Until it is done, the Weave condition in §2.3 always falls through to the "explicit approval" branch.
- **Retroactive CI.** v0.2.3 and v0.2.4 were tagged without CI or artefacts. Once CI runs, run the workflows on those tags (or on `5f0d980`) and record the result. Releases built on them will otherwise inherit unknown Linux and macOS breakage.
- **Unix coverage.** Weave has had no Unix test run since billing blocked CI. The Unix-only paths changed since then (`gethostname` FFI, token sweep, A3's socket options) are untested.

---

### Cross-cutting

#### AM-30: Failing-first list is incomplete *(rule 0 #1)*

Add to the failing-first list:

- **R7**: `Tail` identity across a rotation.
- **R8**: the sweep deletes user files; it needs a test that a *live* legacy token and a token from another host survive.
- **A3's 60 s backstop**: a stalled peer is reaped with an injected short timeout (A3.3 mentions this; make it mandatory).

For **R13-Weave**, define the test seam first (AM-12).

#### AM-31: Make the aggregate CodeRadar metrics reproducible *(rule 0 #2)*

- CodeRadar's `get-smells` god-class rule scores **per file**. The methods-per-type-across-files, hub, SCC and ping-pong numbers in review 16 §6 came from a scratch script fed by `coderadar query 'functions select …' --format json`. That script is not in either repo.
- Rule 0.2 and §2.1 depend on those numbers.
- Commit an equivalent script, for example `tools/coderadar/spaghetti.py`, with:
  - the review-16 baselines as fixtures;
  - its thresholds (fan-out >= 12 with CC >= 8; SCC >= 2 files);
  - an explicit list of excluded paths: tests, `cfg(test)`, fixture binaries and the C template.
- Otherwise each worker measures differently.

#### AM-32: Add a public-API diff gate *(rule 0 #4)*

- R11 happened because a refactor removed public Python attributes while claiming "no public API change", and no gate looked.
- This plan changes public surfaces on purpose in several places:
  - AM-5: `control_token`;
  - AM-16: a new `weave-core` helper;
  - AM-19: possibly `Engine`;
  - AM-18: `OnnxSidecarManager`.
- Add `cargo public-api` (or a committed `cargo doc --document-private-items=false` symbol list) for the Rust crates, and a `dir()` snapshot for `weave_node`'s documented API.
- The diff must be empty, or listed in the task's notes and the changelog. Apply this especially to tasks assigned to Vibe (A2, A4, B1, B2), given R11's origin.

#### AM-33: Parallelism and file ownership across waves *(§1)*

§1 lists the waves but does not say whether waves, or tasks within a wave, run in parallel. These files are owned more than once:

| File | Owners |
|---|---|
| `silk-okf/src/daemon.rs` | A1, C3 |
| `apps/weave-gpui/src/dock.rs` | A4 (R13), E1, E2, E3, E4 |
| `apps/weave-gpui/src/edit_buffer.rs` | B2 (and E5 if added, AM-22) |
| `apps/weave-gpui/src/lib.rs` | E1, E2, E3, E4 (sequential, as stated) |
| `crates/weave-silk/` crate | B2 (`kinds.rs`, `runtime.rs`) and B3 (`control.rs`): different files, same crate and same test gate |

State the rule: **waves run strictly in order, and tasks within a wave run in parallel only when their owned files are disjoint**. A4's R13-Weave either moves to E4 (AM-12) or must merge before E1 starts.

#### AM-34: Corrections to review 16 that this plan inherited

| Review 16 said | Actually | Effect on plan 17 |
|---|---|---|
| §5.4: `weave-control pulse.rs:42` | `apps/weave-gpui/src/pulse.rs:42` | none; plan 17 already has the right path |
| R12: a new `ViewEvent` variant silently relaunches | string kinds; the caller filters to 3 kinds; Nit | A4.2 as written cannot be done (AM-11) |
| §6.4: `call_with` is the worst hub | flat one-line-per-arm dispatch | B3.1 has low value (AM-17) |
| R10: Silk resolves the program against its own `PATH` | only the *classification* of a `PermissionDenied` uses Silk's `PATH` | A2.2 scope is smaller (AM-6) |

#### AM-35: Already met

- **`TODO`/`FIXME`/`todo!`/`unimplemented!`:** 0 in both baselines. §2.1's gate is a guard against regressions, not new work.
- **The 42 Silk parity scenarios** cited in rule 0.4 exist: `crates/silk-core/tests/parity/scenarios.json`, run by `tests/parity.rs`.

# 09: Amendments to the Improvement Plan (08)

**Date:** 2026-12-08
**Amends:** [08-IMPROVEMENT-PLAN.md](08-IMPROVEMENT-PLAN.md)
**Checked against:** the same refs as 00–08:
- Weave `main` @ `7fb4a28`;
- Silk `v0.3.0` @ `bac950c`.

All `file:line` references point at those refs.

## 0. Verdict

The plan's structure is sound:
- the wave order;
- "CI before refactors";
- disjoint file ownership;
- concrete gates.

Its verification of the 15 findings in §1 holds up. I re-checked each §1.2 nuance, and all are correct apart from one overstatement (A1.6b).

The problems are in the **fix designs**. Several of them would ship a regression, a weakened test, or an incomplete security fix if built as written. In priority order:

| # | Where | Problem | Impact if built as written |
|---|---|---|---|
| 1 | W1.3 | `O_NOFOLLOW` only covers the last path component. The planned cleanup (`remove_file` after a failed `verify`) can **delete a victim file outside the grant**. | Security fix is incomplete and adds a new hazard |
| 2 | W2.2 | `cargo test --workspace --exclude weave-gpui --exclude weave-dev` still builds **`weave-silk`**, which brings in the Silk git dependency tree. That breaks the headless rule. | CI changes scope without anyone noticing; builds get slower |
| 3 | W1.1 | The "`session.hello` must be the first message" rule breaks **MCP**, because a conforming MCP client sends `initialize` first. | `--tcp --mcp` stops working with every MCP client |
| 4 | W1.5 | Lowering `min_live_hz` to 3.5 Hz on macOS weakens the one test that proves live push. | The test passes while the guarantee is lost |
| 5 | W4.4 | Taking `job.rs`'s error checking doesn't fix attach-after-spawn on Windows. The callers also discard attach errors (`.ok()`). | Process-tree escape stays open for commands an agent runs |
| 6 | W6.1 | Coalescing per `(NodeId, DisplayKey)` with "latest wins" **drops stream chunks**. | Display streams lose data |
| 7 | W6.5 | `pub rt` → `pub(crate)` breaks Weave, because `weave-silk` reads `runtime.rt` in 5 places. | Weave stops compiling after the Silk version bump |
| 8 | W3.3 | Renaming the worker module without a compatibility path breaks every installed `weave-node-py` 0.2. | Python plugins fail to start after the host upgrade |
| 9 | W5.1 | A free list of slots without generation counters makes stale `NodeId`s in `Flight` and `weave-silk` point at **different nodes**. `NodeId(pub u32)` is public API. | Silent mis-wiring |

Sections A1–A7 give the evidence and the corrected design for each.

---

## A1. Corrections to §1 (Verification audit)

| §1 item | Status | Amendment |
|---|---|---|
| 1.1 #3 | Confirmed | `is_builtin_namespace` only runs when a namespace is **registered**, not on every request. Of the three rebuilds, only `call`/`dispatch` (`lib.rs:1194`, `:1247`) are on the hot path. The cache is still worth having. |
| 1.2 #1 | Confirmed | `server.rs:229-246`: `control_message` parses the line, then `handle_text` parses it again. |
| 1.2 #2 | Confirmed | `contracts.rs:58-72` skips without conditions. **But the plan's fixed path is wrong too** (see A2.2). |
| 1.2 #3 | Confirmed, with residuals | `write_atomic` and `open_append` are not create-before-verify. They still have other races (A2.3). |
| 1.2 #4 | Confirmed | Run 48011702415 on `7fb4a28`: ubuntu ✔, windows ✔, macOS ✘, `compiler-gates` skipped. `shell.rs` uses `gpui_kit::TestAppContext`. |
| 1.2 #5 | Confirmed, plus a difference | Weave also has **fuel** (`wasm.rs:553` `consume_fuel`) and maps `Trap::OutOfFuel`. Silk has no fuel and also matches `"memory.grow"` (`silk-tools/src/wasm.rs:129`). The hosts don't share a failure taxonomy yet, so "identical error strings" needs a decision first (A4.2). |
| 1.2 #6 (process tree) | Confirmed, with a correction | `Tree::adopt` (`process.rs:159-181`) ignores errors and opens the process by PID. That part is correct. But `job.rs` isn't the clean model the plan suggests: `ProcessGroup::attach` checks errors, and three of its four callers then discard them (`llama_pool.rs:512`, `onnx.rs:1576`, `onnx.rs:1939` all use `.ok()`; only `llama_pool.rs:1694` uses `match`). Both implementations also attach **after** spawn (A5.4). |
| 1.2 #6b (PEP 420) | **Overstated** | `import weave.sdk` only fails with `ModuleNotFoundError` when W&B's `weave` and `weave-node-py` are in **different** `sys.path` entries (user site and venv, or an editable install). When both are in the same `site-packages`, pip merges them into one `weave/` directory. `import weave.sdk` then **works**, but first runs W&B's `weave/__init__.py`, which is a heavy import with side effects. Both outcomes are bad, so the rename (W3.3) still stands. Only the stated reason changes. |
| 1.2 #7 | Confirmed | `lib.rs` `#[cfg(test)]` starts at line 5812, a 19-line block. `weave-provider` uses `weave_node::` in 8 files. `python -m weave.sdk.worker` is live: `process.rs:281` passes `["-m", "weave.sdk.worker"]`, and the docs at `process.rs:16`, `:104`, `:113` and `native_plugins.rs:8`, `:42` describe it. |
| §1.1 #14 | Confirmed | `gpui-kit` uses caret `"0.8.0"` in `apps/weave-gpui/Cargo.toml:33,48` and `crates/weave-gpui-ext/Cargo.toml:15,20`, and exact `"=0.8.0"` in `crates/weave-silk/Cargo.toml:63`. |

**Correction to my own report:**
- [07-METRICS.md](07-METRICS.md) says `apps/weave-gpui/src/lib.rs` "ends in large test modules". That is wrong: it applies to `silk-models/src/llama_pool.rs`, not `lib.rs`. The production line count for `lib.rs` is 5,811 of 5,831.

---

## A2. Wave 1 amendments

### A2.1 W1.1: TCP hardening

1. **Fix the caller count.**
   - `listen_tcp` has **2** non-test callers: the `weave-control` binary (`bin/weave-control.rs`) and `weave-dev serve` (`weave-dev/src/main.rs`). The plan says 4.
   - Change the signature directly. Don't keep a permissive `listen_tcp` for tests: default the test helper to loopback, with a token.
2. **MCP-compatible authentication.**
   - Making `session.hello` the required first message only works for `Protocol::Control`.
   - For `Protocol::Mcp`, the first message is always `initialize` (the MCP lifecycle), and generic MCP clients can't send a custom method first.
   - Accept the token in either form:
     - `session.hello {token}` (Control);
     - `initialize` with `params._meta["weave/token"]` (MCP).
   - Refuse everything else before authentication.
   - Add a test for each protocol.
3. **`Conn.transport` doesn't exist yet.**
   - The capability check in step 5 needs a transport tag on the connection state, set where TCP connections are accepted.
   - Add this field explicitly in the file ownership. Stdio and in-process connections must default to `Transport::Local`.
4. **Check for error-code collisions.**
   - `-32001` and `-32003` are in the JSON-RPC server-error range. Before using them, grep `RpcError` for existing codes in `-32000..-32099`.
   - Record both codes in the `weave-control` contract (`weave-contracts`), so clients can tell an auth failure from a method error.
5. **Framing check.** "Starts with `{`" must:
   - skip leading ASCII whitespace;
   - skip a UTF-8 BOM, or reject it explicitly;
   - accept `[` only if the server implements JSON-RPC batches. Otherwise reject `[` too.
6. **Bounded reads.**
   - Use `reader.by_ref().take(max + 1)` for **each line**. A `take` built once caps the whole connection, not one line.
   - `read_line` returns `InvalidData` on non-UTF-8 input. Treat that as a framing failure and close.
   - Use `read_until(b'\n')` into a `Vec<u8>`, then `from_utf8`. That avoids the partial-string state of `read_line`.
7. **Closing on `-32700`.**
   - Grep `tests/control.rs` and `weave-view` tests for any test that sends malformed JSON and expects the connection to **stay open**.
   - Change those tests to use stdio, or update their expectations.
8. **Token file.**
   - A custom owner-only ACL on Windows takes real effort. Write the token file under `%LOCALAPPDATA%\Weave\` (or `$XDG_RUNTIME_DIR` on Unix, mode `0600`). These folders already allow only the user through inherited permissions.
   - Print the path, not the token, to stderr.
9. **Single parse (bonus).** Correct. Add a `Control::handle_value(&J)` and have `handle_text` call it.
   - This puts a change in `crates/weave-control/src/lib.rs`, which **overlaps W1.4's ownership** (see A7).

### A2.2 W1.2: Silk CI gates

1. **Wrong path.**
   - `CARGO_MANIFEST_DIR` is `Silk/crates/silk-wire`. One `..` gives `Silk/crates`, two give `Silk`, three give the parent folder.
   - So the sibling-checkout fallback is `../../../Weave/crates/weave-contracts/contracts`. The plan's `../../../../Weave/…` goes one level too high.
   - The `xtask` form, `repo_root().join("../Weave/Cargo.lock")`, is correct.
2. **Base the strict mode on `CI` only.**
   - Decide strictness from `CI` and `SILK_OFFLINE` only.
   - A developer who sets `WEAVE_CONTRACTS` to a wrong path should get a clear error. They shouldn't get a panic message that reads like a CI failure.
   - The negative test (`WEAVE_CONTRACTS=/nonexistent` must fail) should set `CI=1`.
3. **The `cargo tree` gate.**
   - Silk's `Cargo.lock` contains **no** `rusqlite`, `libsqlite3-sys` or `lbug`, so asserting their absence proves nothing today. Keep them as a guard against regressions, but don't count them as coverage.
   - `ort` / `ort-sys` **are** in the lock file. Before writing the assertion, run `cargo tree -p silk-runtime -e normal -i ort` and `-p silk-nodes`. Assert what is true today; don't assume it.
   - Use `-e normal --target all`, so dev-dependencies and platform-only edges don't hide or invent hits.
4. **Add the sparse-checkout paths now.**
   - Also sparse-check `crates/weave-provider/tests/fixtures/fn-guest`, or the shared conformance spec from A4.2. W3.2 needs it.
   - Adding it now avoids a second CI edit in Wave 3.

### A2.3 W1.3: sandbox `open_write`

The plan only fixes the **last** path component. Four corrections:

1. **Parent directories are still followed.**
   - `O_NOFOLLOW` and `FILE_FLAG_OPEN_REPARSE_POINT` apply only to the last component.
   - If a parent directory inside the grant is swapped for a symlink between resolve and open, `open(create)` still creates a file **outside** the grant. `verify` then fails, but the file already exists.
2. **The planned cleanup can delete a victim file.**
   - `open_write` uses `create(true)`, not `create_new`, so after a failed `verify` it can't tell whether the file existed before.
   - A `remove_file(&r.path)` at that point goes through the same (possibly swapped) parent. It can delete a **pre-existing file outside the grant**.
   - Corrected sequence:
     1. Try `create_new(true)`.
     2. On `AlreadyExists`, open without `create`.
     3. Clean up **only** if this call created the file.
     4. On Windows, delete through the handle (`SetFileInformationByHandle` with `FileDispositionInfoEx`, POSIX semantics), not by path.
     5. On Unix, unlinking by path stays racy. Accept and document a leftover empty file in that case. Never risk deleting a file we didn't create.
3. **`write_atomic` still has a parent-swap window.**
   - The sequence is: `create_new(tmp)` → `verify` → write → `rename(tmp, r.path)`.
   - A parent directory swapped between `verify` and `rename` sends the rename outside the grant. The renamed file is ours, but it lands outside the grant.
4. **The real fix is to resolve paths relative to directory handles.**
   - Open the grant root once, then walk with `openat` + `O_NOFOLLOW | O_DIRECTORY` for each component (`openat2(RESOLVE_BENEATH)` on Linux 5.6+).
   - Then `openat`/`renameat` the leaf.
   - `cap-std` does this portably, including on Windows. The plan's §W3.4 notes that the sandbox chose "handle verification instead of cap-std". Reconsider that choice **for the write paths only**.
   - Land the narrow `O_NOFOLLOW` fix now as P0. Add the dirfd rewrite to Wave 4, owned by W4.4's `silk-sandbox` worker.

**Tests:**
- Add a **parent-swap** test: grant `A`, replace `A/sub` with a symlink to `B` → the write must fail **and** create nothing in `B`.
- Add a pre-existing-victim test: `B/keep.txt` must survive a failed write.
- On Windows, skip symlink tests with an explicit `eprintln!` + `return` only when `symlink_file` returns `PermissionDenied`. Never let them pass silently. GitHub-hosted Windows runners run elevated, so the tests run in CI.

### A2.4 W1.4 + W1.5: spec cache and the macOS flake

1. **Don't lower the threshold to 3.5 Hz.**
   - `control.rs:939-948` already relaxes 20 Hz to 6 Hz and 9 ticks to 3 on CI. Lowering it again for macOS turns "live events are pushed at the kernel's rate" into "some events arrive".
   - Instead, measure **relative to the work**: count the kernel's own progress emissions (or simulated steps) and assert that at least N−k live events arrive **before** `evaluated`, with no polling.
   - That tests the push behaviour, not timer accuracy on a shared virtual machine. If a rate must stay, assert it only when `CI` is unset.
2. **Drop the `< 2 ms` micro-benchmark gate.** Wall-clock assertions are exactly what just failed on macOS. If allocation-freedom matters:
   - use a counting `#[global_allocator]` in one test binary; or
   - just assert that `is_mutating` agrees with `specs()` for every method. That check is already in the plan and is enough.
3. **`is_builtin_namespace`** only runs at registration time (A1). Caching it is harmless, but don't list it as a hot-path fix.
4. **Ownership.** W1.1 (single-parse `handle_value`) and W1.4 both edit `crates/weave-control/src/lib.rs` and `tests/control.rs`. See A7 for the order.

---

## A3. Wave 2 amendments

### A3.1 W2.1: dependency pins

1. **Narrow the scope.**
   - Centralising pays off only for dependencies used by **two or more** manifests: `gpui-kit` (3 manifests, caret/exact drift) and `lace-gpui` / `lace-widgets` (2).
   - `wasmtime`, `wasmtime-wasi` and `arrow-*` are used only by `weave-provider` (`Cargo.toml:25-29,41-42`), and `tokio` only by `weave-silk` (`:57`). Moving them adds indirection without preventing drift.
   - Move them only if `cargo xtask pins` in Silk compares them. Otherwise leave them where they are.
2. **`default-members`: confirmed.** `weave-gpui-ext` is in `default-members` and depends on `gpui-kit`. Remove it as planned.
   - Note: this only affects bare `cargo build` / `cargo test`. Any `--workspace` command includes all members anyway (A3.2).

### A3.2 W2.2: CI parity (most important CI fix)

1. **`--workspace` brings in Silk.**
   - `cargo test --workspace --exclude weave-gpui --exclude weave-dev` still builds `crates/weave-silk`, which is in `members`. That fetches Silk by git tag and builds its runtime.
   - This contradicts the root `Cargo.toml` comment that keeps `weave-silk` out of `default-members` "so a headless CI host builds the default set without Silk".
   - Either:
     - run `cargo test` **without** `--workspace` (default members), plus explicit `-p` jobs for the excluded crates; or
     - add `--exclude weave-silk` and keep the existing dedicated `weave-silk` job.
   - The same applies to `cargo clippy --workspace`.
2. **GPUI system packages.** A workspace clippy or test that includes `weave-gpui` / `weave-gpui-ext` on Linux needs the GPUI build dependencies (xkbcommon, wayland, X11 headers and so on). Copy the `apt-get` step from the job that builds `weave-gpui` today, or Silk's equivalent.
3. **`cargo fmt --all` causes churn.**
   - The first `fmt` run will touch many files, which collides with every Wave 1–3 branch.
   - Land it as its **own commit before Wave 1 branches are cut** (or right after Wave 1 merges), and have workers rebase. See A7.
4. **SDK jobs.**
   - `sdk/c/examples/gain/CMakeLists.txt` exists: confirmed.
   - Use `-Werror` on GCC/Clang only (ubuntu). The MSVC flags are different.
   - `npx tsc --noEmit` needs `typescript` in `sdk/ts/package.json` `devDependencies`, or `npx -p typescript tsc`. Check before writing the job.
   - The 11 tests in `sdk/ts/tests/worker.test.mjs`: confirmed.

### A3.3 W2.3: retiring Silk's Python

1. **Confirmed safe for the Rust build.** No Rust source refers to the Python directories. The only reference is a doc comment in `crates/silk-core/tests/parity.rs:6` mentioning `parity/record.py`. Update that comment when `record.py` goes.
2. **The scenario count is 42, not 40.** `scenarios.json` has 42 entries; W4.3's gate says "40/40". State the count as "all scenarios in `scenarios.json`", not a number.
3. **Ship the security fix separately.** Don't bundle W1.3 (security) into the same release as the 88k-line deletion. See A6.

---

## A4. Wave 3 amendments

### A4.1 W3.1: TypeScript runtime

1. **The API names differ.**
   - The template (`templates/ts/weave_node.ts`) exports `Port`, `Control`, `NodeDef`, `defineNode`, `serve` and others.
   - The SDK (`sdk/ts/src/index.ts`) exports `PortDecl`, `ControlDecl` and builder functions (`port`, `float`, `integer`, `toggle`, `text`, `choice`, `display`, `button`, `separator`).
   - The scaffolded `nodes.ts` imports only `defineNode` and `serve`, so the `include_str!` swap works for **new** scaffolds.
   - Existing projects keep their vendored copy: `lang.rs:219` writes `src/weave_node.ts` without force.
   - A user who re-scaffolds with `--force` and refers to `Port`/`Control` will break. Mention this in the change notes.
2. **The revisions match.** Both files declare `REVISION = "weave-node 1.3"`.
3. **Packaging.**
   - `include_str!("../../../sdk/ts/src/index.ts")` reaches outside the crate, so `cargo package` will fail.
   - There's precedent: `lang.rs:121` already includes `weave-contracts`' header the same way. `weave-dev` has no `publish = false`.
   - Either add `publish = false`, or accept that `weave-dev` isn't publishable and say so.

### A4.2 W3.2: `weave:fn` hosts

1. **Settle the failure taxonomy first.**
   - Weave meters **fuel** and maps `OutOfFuel`. Silk has no fuel.
   - "Identical error strings" means one of two things:
     - Silk adopts fuel; or
     - the fuel scenario is marked Weave-only.
   - Decide this before writing the fixtures.
2. **Where the shared spec lives.**
   - Requiring a byte-identical `fn-guest/src/lib.rs` across repos is fragile.
   - Instead, put a **scenario spec** in `crates/weave-contracts/contracts/weave-fn/1.0/conformance.json`: inputs, expected outcome class and expected error string.
   - Silk's CI already fetches that tree after A2.2. Each host runs the spec against its own guest build. This fits Standing Rule 2 without a new sparse path.
3. **Memory limits.**
   - With `StoreLimits`, a refused `memory.grow` returns `-1` to the guest. It does not trap, unless `trap_on_grow_failure(true)` is set. The guest then usually aborts with `unreachable`.
   - The `TrackedLimits` flag is therefore **required**, and must be checked before the `Trap` downcast. The plan's order is right; this explains why.
   - Reset the flag on every call if a `Store` is ever reused.
4. **The sandbox probe is not a parity scenario.** Weave's `WasmFunctionNode` has no preopens, while Silk preopens the granted paths. The filesystem probe's expected results **differ by design**, so it doesn't belong in the "identical strings" set.

### A4.3 W3.3: Python SDK rename

1. **Compatibility path (missing from the plan).**
   - `process.rs:281` passes `["-m", "weave.sdk.worker"]`. After the rename, any user with `weave-node-py` 0.2 installed gets `No module named weave_node` on every Python node.
   - Probe once when `set_python` picks the interpreter: try `import weave_node`, and fall back to `weave.sdk.worker` with a one-time deprecation warning. Keep the fallback for one minor release.
2. **More files to change:**
   - root `pyproject.toml:12` (comment: "Python plugin authors write against `weave.sdk`");
   - `docs/PYTHON_SDK.md`;
   - `crates/weave-dev/templates/python/nodes.py` (`from weave.sdk import …`), included by `lang.rs:126` as `PY_NODE`;
   - the doc comments at `process.rs:16,104,113` and `native_plugins.rs:8,42`.
3. **The coexistence test should cover both layouts** (see A1, 1.2 #6b): one `sys.path` entry, and separate entries.

### A4.4 W3.4: docs pass

1. **Exclude the analysis folders from the drift guard.**
   - `docs/analysis/**` (this report quotes `rust/…` and `python -m weave.control` on purpose) and `docs/archive/**` must be excluded.
   - Add `weave.sdk` to the guard **after** W3.3 lands, not before: it's live until then.
2. **Check before moving.**
   - `Weave Custom Node Rules Short (Contract-First Edition V6).md` and `Weave_Custom_Node_Implementation_Guidelines - v6.md` define the V6 semantics that Rust code comments refer to (the planned wording is "V6 compatibility semantics"). Grep for links into each file before archiving, and keep a pointer.
   - The worktree branch `opticsWolf/Weave` has **uncommitted edits** to four of the files on the archive list: `HEADLESS_CLI_PLAN.md`, `REFACTOR_HANDOVER.md`, `WIDGET_INTERACTION_PLAN.md` and `Weave Custom Node Rules Short …`. Settle those edits before any move on `main`, or they'll conflict.

---

## A5. Wave 4 amendments

### A5.1 W4.1: `Control::dispatch` and `Session`

1. **The `Session` changes affect far fewer files.**
   - There are exactly **two** `impl Session for`: `NativeSession` (`native.rs:163`) and the test-only `MinimalSession` (`lib.rs:2341`).
   - `weave-silk/src/control.rs` does **not** implement `Session`. It registers namespaces on `NativeSession` (`:127`, `:137`). Nothing in `weave-view` implements it either.
   - With one production implementation, capability traits are a nice-to-have. The handler registry is the valuable part.
   - Do the registry first. Split `Session` only if a second real implementation appears; until then, grouping the default methods by family in one trait is enough.
2. **Record pre-dispatch behaviour before refactoring.**
   - `PreLandPolicy` is reconstructed from a 954-line `match`.
   - **First**, add a table test that records, for every method name, the land/await/flight-reset behaviour it triggers today, using a recording `Session`.
   - Only that makes "zero behaviour change" checkable.

### A5.2 W4.2: pure `render`

1. **Confirmed:**
   - `observe_window_close` at `:5752`;
   - the `close_markdown_edits` / `commit_code_edits` / `commit_text_areas` / `sync_dock` group at `:5766-5769`;
   - `show_title` at `:5803`;
   - an early `return self.render_app(…)` at `:5758`, before the commit group. Side effects therefore already differ between app mode and window mode, so test both.
2. **The purity test is too weak.**
   - "0 RPCs on a second render with no events" probably passes **today**, because the `commit_*` helpers do nothing when no edit is pending.
   - Test the real risk instead: start an edit, render twice mid-gesture, and assert that nothing was committed.
3. **Flush points.** When commits move from render to events, list every flush point:
   - blur and Enter;
   - save, undo/redo, evaluate, selection change;
   - **window close**;
   - **switching a remote session or reconnecting**;
   - **a graph reload that replaces the editor's node**.

   The last three are missing from the plan. Without them, a pending edit is silently lost.

### A5.3 W4.3: `AgentLoop`

- Change the gate from "40/40" to "all **42** scenarios in `scenarios.json`" (A3.3).

### A5.4 W4.4: process tree and sidecars (security)

1. **Attach-after-spawn is the real bug.**
   - Both `Tree::adopt` (`process.rs:159-181`, used at `:239` via `child.id().and_then(tree::Tree::adopt)`) and `ProcessGroup::attach` assign the job **after** the child is running.
   - Any grandchild spawned in that window escapes the job, and the PID-based `OpenProcess` adds a PID-reuse race on top.
   - `configure_command` + `attach_raw` doesn't close this. Options:
     - spawn suspended and assign before resume. std's `Command` doesn't expose the thread handle;
     - (**Recommended**) standardise on `process_wrap`. `silk-mcp/src/transports.rs:136` already uses `process_wrap::tokio::ProcessGroup::leader()`, and `process_wrap` has `JobObject` wrappers for both std and tokio that handle the suspend/assign/resume dance;
     - `PROC_THREAD_ATTRIBUTE_JOB_LIST` via a raw `CreateProcessW`.
2. **Fail closed for agent commands.**
   - `process::run` serves `silk-tools` `node_dev.rs:341` and `toolchain`, which are commands an agent starts. There, a failed job assignment must **refuse the spawn**, not continue without the job.
   - Sidecars (llama, onnx) may log and continue. Replace the `.ok()` at `llama_pool.rs:512` and `onnx.rs:1576,1939` with an explicit policy.
3. **Exception for `okf`.** `silk-okf/src/daemon.rs:287` detaches the daemon on purpose. The unified layer must offer an explicit "detached" mode and never place it in a kill-on-close job. Add a test that the daemon survives the parent's `Tree` being dropped.
4. **New dependency edge.**
   - silk-models has no `silk-sandbox` dependency today. Moving to `silk_sandbox::process::Tree` adds that edge.
   - Check it doesn't create a cycle, and that `silk-sandbox` doesn't pull heavy dependencies into `silk-models`.
5. **Smaller errors:**
   - The file is `crates/silk-mcp/src/transports.rs`, not `transport.rs`.
   - silk-runtime ends up at about **3.8k** LOC after moving `onnx.rs` (about 4.2k of its 8k), not "~1.5k". Most of the rest is real runtime composition.
   - `OnnxSidecarManager` is used by `silk-nodes` (`converters.rs`, `onnx_roles.rs`), silk-runtime and `bins/silk-onnx-serve`. Weave doesn't use it, so the re-export is for Silk's own crates.
6. **Add the dirfd sandbox rewrite here** (A2.3 item 4). The same worker owns `silk-sandbox`.

---

## A6. Wave 5 and 6 amendments, and release

### W5.1: `Engine`

1. **The uid index already exists one level up.**
   - `Document` keeps `ids: HashMap<String, NodeId>`, and `Document::resolve` (`document.rs:337`) validates hits (`eng.contains(id) && eng.uid(id) == uid`). It rebuilds only on a miss.
   - `Engine::find_uid` has **4** call sites. Measure them before adding a second index inside `Engine`.
   - If `graph.apply` resolves through `Document`, the O(k·n) cost is already gone.
2. **Free-list reuse needs generation counters.**
   - `NodeId(pub u32)` (`engine.rs:61`) is a public tuple struct, used by `weave-control/src/flight.rs`, `weave-silk` (`compiled.rs`, `live.rs`), `weave-dev/src/compile/codegen.rs` and tests.
   - `Document` is safe against slot reuse because of the uid check. `Flight` and `weave-silk`'s live wiring are **not**: a stale id would point at the new node in the reused slot.
   - Either:
     - add a private generation (`NodeId { index, gen }` with accessors), which is an API change across the five crates above; or
     - compact only at load/save time, where ids are rebuilt anyway.
   - Tombstones are a `None` slot each (`Vec<Option<NodeData>>`, `engine.rs:427`). Unless `NodeData` is shown to be large, this is low priority.
3. **Small fix:** the field is `Vec<Option<NodeData>>`, not `Vec<Option<Node>>`.

### W5.3: catalog features

The consumer list is incomplete, and the gain is smaller than stated.

- **Consumers that use `weave-control` with default features:**
  - `weave-view` (through `local`, which is **on by default**: `default = ["local"]`);
  - `crates/weave-gpui-ext/Cargo.toml:21` (direct; even though it disables `weave-view`'s defaults);
  - `plugins/veil-kernels/Cargo.toml:21`;
  - `weave-silk` (`:40`, plus dev-dependency `:72`);
  - `weave-dev` (`features = ["plugins-wasm"]`, defaults on);
  - the `weave-control` binary and integration tests.
- **The `[[bin]]` problem.**
  - A `[[bin]]` can't turn on features. `required-features = ["full-catalog"]` makes a plain `cargo run --bin weave-control` fail, which is a worse experience.
  - Prefer the plan's other option: a small `weave-host` crate that owns the binary and turns on the full catalog.
  - For the integration tests, use a dev-dependency on the crate itself with `features = ["full-catalog"]`.
- **Feature unification.** In any `--workspace` build, features are unified, so CI will still compile the full catalog. The saving only shows in isolated builds (`cargo build -p weave-view`) and for downstream users.
  - The gate `cargo tree -p weave-view` only passes if `weave-view`'s `local` feature uses `weave-control` with `default-features = false`.

### W5.4: `weave-protocol`

- `sdk/rust/weave-node` is the guest SDK that gets published. If it depends on a new `weave-protocol` crate, that crate must be **published too** and versioned with the contract.
- Add `weave-protocol` to `weave-contracts`' binder or hash gate, so the `#[repr(C)]` ABI types can't drift.

### Wave 6 table

| Item | Amendment |
|---|---|
| **W6.1** | `display_stream` (see `weave-stdlib/tests/display_stream.rs`) has append semantics. Coalesce with "latest wins" only for **progress/status**. **Concatenate** stream chunks for the same key. Never block a kernel thread on a full channel: use `try_send` plus coalescing, never a blocking `sync_channel` send. Also cover the other unbounded `mpsc::channel()`s: `weave-silk/src/control.rs:98` and `weave-silk/src/compiled.rs:666`. |
| **W6.5** | (a) **Breaks Weave:** `weave-silk` reads `runtime.rt` at `compiled.rs:481` and `control.rs:542,553,574,588`. Add a public `handle()` (or tracked `spawn`) in Silk first, ship it, switch Weave over, and only then make the field `pub(crate)`. This takes two Silk releases. (b) `Handle::try_current()` also succeeds on a **`current_thread`** runtime. Blocking there on a helper thread that needs that runtime deadlocks. Check `RuntimeFlavor`: on `MultiThread` use `block_in_place`; on `CurrentThread` return an error pointing to an async `shutdown().await`. Test both flavours. |
| **W6.6** | Don't use "clone count drops >50%" as a gate. CodeRadar's clone count shifts when it's re-indexed and when Python is removed (W2.3). Gate on the specific clone groups named instead. |

### §9 Release

- **Silk v0.3.1:** tag right after W1.2 + W1.3 (CI gates + sandbox fix).
- **Silk v0.4.0:** for W2.3 (Python removal).
- Don't hold a security fix back for a large deletion.
- W6.5 needs a Silk release before the Weave change (above). Plan for one Silk tag per wave that touches Silk's API.

---

## A7. Corrected worker order (§10)

1. **Step 0 (before any branch is cut):** a single `cargo fmt --all` commit in each repo.
   - Without it, the W2.2 `fmt` gate rewrites files that every other worker owns.
2. **Wave 1, Weave:**
   - `w1-specs-cache-flake` first. It is small, owns `methods.rs` and the spec lookups in `lib.rs`, and the relative-rate test in `control.rs`.
   - `w1-tcp-hardening` **rebases on it**. It also adds `Control::handle_value` to `lib.rs` and the TCP tests to `control.rs`.
   - Running them in parallel conflicts in two files.
3. **Wave 1, Silk:**
   - `w1-silk-ci-gates`: corrected path from A2.2, with the `fn-guest` / conformance sparse path added.
   - `w1-silk-sandbox-fix`: the A2.3 cleanup sequence and the parent-swap tests.
   - Tag Silk `v0.3.1`, then bump Weave's pin.
4. **Wave 2:**
   - `w2-weave-pins`: narrowed scope (A3.1).
   - `w2-weave-ci-parity`: no Silk in `--workspace` (A3.2).
   - `w2-silk-retire-python`: scenario count 42.
5. **Wave 4, Silk:** the process-tree worker also owns the dirfd sandbox rewrite and the `okf` exception.

---

## A8. Items in 03–06 the plan doesn't schedule

These are findings from this deep dive with no wave in 08. I suggest putting them in Wave 6, or "when the file is next touched".

| Item | Source | Suggested slot |
|---|---|---|
| `weave-dev` `conform_backend` written as one long function. Express it as a table of named checks, so a backend-specific skip is data, not a branch. | [03](03-WEAVE-FINDINGS.md) | W6 (S) |
| `weave-numpy` element-wise kernels repeat the same scaffolding. Add a `ufunc!` macro, plus the other weave-numpy P2 items in 03. | [03](03-WEAVE-FINDINGS.md) | W6 (M) |
| `Document::apply` is one large `match` over ops. Use a per-op function or a trait, like W4.1's registry. | [03](03-WEAVE-FINDINGS.md) | W5 alongside W5.1 (M) |
| `silk-nodes` `contract.rs` hand-written rule checks. Use a rules table with one entry per contract rule. | [04](04-SILK-FINDINGS.md) | W6 with W6.3 (S) |
| `PyFormatter` and the other Python-facing helpers once Silk has no Python. Decide whether to keep them (for Weave's Python workers) or delete them. | [04](04-SILK-FINDINGS.md) | W2.3 follow-up (S) |
| A third copy of `is_extension_control_kind`. | [05 §1](05-CROSS-CUTTING.md) | Already in W5.4: do the quick win (D3 step 1) in Wave 1 as a two-line change |

---

## A9. Checks this amendment did not run

- I didn't grep the `RpcError` code table for `-32001` / `-32003` collisions (A2.1 item 4).
- I didn't run `cargo tree` for `ort` on `silk-runtime` / `silk-nodes` (A2.2 item 3).
- I didn't check whether `observe_window_close` already guards itself as one-shot (the comment near `:5750` hints that it might).
- I didn't check the `sdk/ts/package.json` dev-dependencies for `typescript`.
- I didn't look for tests that rely on a TCP connection surviving `-32700` (A2.1 item 7).

Each of these is a 5-minute check for the worker that owns the item, and should come before its design is final.

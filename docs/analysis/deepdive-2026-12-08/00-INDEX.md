# Weave + Silk deep dive (2026-12-08)

This is a structural and quality review of the Rust Weave and Rust Silk code bases. It checks them against their planning documents, using CodeRadar and manual reading.

## Scope and baselines

| Repo | Ref analysed | Notes |
|---|---|---|
| Weave | `main` @ `7fb4a28` (same as `dev_rustify`) | Cargo workspace at the repo root (`Cargo.toml`, `Cargo.lock`). |
| Silk | `dev_rustify` @ `bac950c` (tag `v0.3.0`) | The ref Weave's `crates/weave-silk` pins. |

**Not analysed:** the worktree branch `opticsWolf/Weave` @ `785511e`, where these files sit.
- It is 79 commits behind `main` and 3 docs-only commits ahead.
- It still holds the retired Python/Qt tree.
- All `file:line` references in this report point at the two refs above, not at this worktree.

Both refs were copied to a scratch snapshot and indexed there, so neither main checkout was touched.

## Method

1. **CodeRadar 0.13 index of both snapshots.**
   - Weave: 242 modules, 5,535 functions.
   - Silk: 549 modules, 10,796 functions.
   - Commands run: `get-smells`, `find-clones`, `dead-code`, `find-scaffolding`.
2. **LOC counts** per crate and file, split into test and non-test code.
3. **Reading the plans.**
   - Read in full: `RUST_MASTER_PLAN.md` and `README.md`.
   - Read in part: `SILK_RUST_PLAN.md` (contents, R1–R12, §4.1, §20 milestones, §21 risks, §22 questions).
   - Checked the remaining docs for stale references.
4. **Manual checks of every finding.**
   - Each finding was confirmed by reading the code at the cited line.
   - Each plan claim marked "done" was spot-checked for the artifact it names.

### CodeRadar caveats

- **Dead code in Rust is not reliable.** Every Rust candidate sampled was live, called through traits, macros, `pub` re-exports, or feature-gated paths. Examples: `grouped_opcodes`, `read_json`, `take_events`, `Plugins::new`, `unload`, `panel_body`, `install_app`, `shutdown_runs`. This report therefore makes **no dead-code claims from CodeRadar for Rust**. The only dead-code claims are manual ones in the Python leftovers.
- **Smell thresholds are generic.** Rust `match` dispatchers and builders inflate cyclomatic complexity. Smells are ranked here by real maintenance cost, not by raw counts.
- **Clone detection is reliable.** Each clone group cited was read and confirmed.

## Executive summary

The Rust port is real and largely complete.
- Every phase of the master plan (0–6) has shipped working artifacts.
- The plan's three blockers (the `PluginKernel` 1.1 choke point, lossy `#[derive(Node)]`, and the Windows/test-race bugs) are closed.
- Silk has no dependency on Weave, as Standing Rule 2 requires.
- Silk's CI is stricter than Weave's: workspace `fmt`, `clippy`, tests and `cargo-deny`.

The main problems are in **maintainability, security posture and drift**, not missing features:

1. **Control plane hot path and security.**
   - `weave-control` rebuilds the full method-spec table, about 60 JSON schemas, roughly three times per RPC request, only to read booleans.
   - The TCP control server has no authentication and no line-length limit, yet it exposes `plugins.load`, which loads native code.
2. **Three god objects carry most of the complexity:**
   - `Control::dispatch`: 954 lines, cyclomatic complexity 166.
   - `Engine`: WMC 453, 153 public items.
   - `WeaveWindow`: WMC 634, 56+ fields, its `render` has side effects.
   - Silk's equivalents are `AgentLoop::rounds` and `llama_pool::actor_with`.
3. **Python is not retired in Silk.**
   - The `v0.3.0` tag still carries about 88k lines of Python (`functions/`, `nodes/`, `widgets/`, `tests/`), a PySide6 `pyproject.toml`, a Python `weave-plugin.toml` and a PySide6 CI workflow.
   - Silk's README and most of `docs/` still describe the Python package.
4. **Silk's cross-repo CI gates skip silently.** Weave moved its `Cargo.lock` and contracts out of `rust/`. Silk's CI and `xtask` still look under `rust/`, warn, and carry on. The contract-hash and pin gates (Standing Rule 2) are no longer enforced.
5. **Weave CI covers less than the README claims.**
   - No workspace clippy and no `cargo fmt --check`.
   - Seven crates are never tested in CI.
   - The large GPUI shell test suites (`shell.rs`, `silk_shell.rs`) are not run.
6. **Duplicated runtimes and helpers across crate boundaries:**
   - Two TypeScript guest runtimes with no parity test.
   - Two wasmtime `weave:fn` hosts (Weave and Silk) that classify traps by string match.
   - `is_extension_control_kind` exists three times.
   - Two process-tree killers in Silk.
   - About 155 clone groups in total.
7. **Docs drift.**
   - The plans still use `rust/...` paths about 90 times.
   - There are 84 code comments pointing at retired Python/Qt files.
   - `weave-silk` says it has 38 kinds; it has 53.
   - The Silk docs are almost entirely Python-era.

## Ranked top findings

| # | Severity | Finding | Where | Detail |
|---|---|---|---|---|
| 1 | High (security) | Opt-in TCP control server (`--tcp`): no auth, any bind address, unbounded line reads, threads per connection; exposes `plugins.load` (native code), `fs.list`, `session.load`, `silk.*`; plausibly reachable from a web page by cross-protocol POST | `crates/weave-control/src/server.rs:93`, `:286` | [05 §3.1](05-CROSS-CUTTING.md#31-tcp-control-plane) |
| 2 | High (CI) | Silk cross-repo contract/pin gates silently skip (paths under `rust/` no longer exist in Weave) | Silk `.github/workflows/rust.yml:24,38-45,81,86-91`; `xtask/src/main.rs:326`; `silk-wire/tests/contracts.rs:58-70` | [04 §9](04-SILK-FINDINGS.md#9-ci-and-cross-repo-gates) |
| 3 | High (perf) | `specs()` rebuilt about 3× per request (`call`, `dispatch`, `is_draft`, `is_builtin_namespace`) | `weave-control/src/lib.rs:188,1194,1247`; `methods.rs:539` | [03 §2.1](03-WEAVE-FINDINGS.md#21-per-request-spec-rebuild) |
| 4 | High (maint.) | `Control::dispatch`, a 954-line `match` with cyclomatic complexity 166; fat `Session` trait (about 30 defaulted methods) | `weave-control/src/lib.rs:1204-2160`, `:250` | [03 §2.2](03-WEAVE-FINDINGS.md#22-controldispatch-and-the-fat-session-trait) |
| 5 | High (maint.) | `WeaveWindow` god object; `render` commits edits and syncs the dock | `apps/weave-gpui/src/lib.rs:517`, `:5745` | [03 §6](03-WEAVE-FINDINGS.md#6-appsweave-gpui) |
| 6 | Medium (security) | Sandbox `open_write` uses `create(true)` before `verify`, so a planted symlink can make an empty file outside the grant | Silk `silk-sandbox/src/sandbox.rs:391` | [04 §4](04-SILK-FINDINGS.md#4-silk-sandbox) |
| 7 | Medium (scope) | Python tree, PySide6 packaging and CI still on Silk `dev_rustify` / `v0.3.0` | Silk repo root | [04 §1](04-SILK-FINDINGS.md#1-the-python-tree-is-still-shipped) |
| 8 | Medium (CI) | Weave CI: clippy on 2 crates only, no fmt, 7 crates untested, shell suites not run | `.github/workflows/rust-ci.yml` | [05 §2](05-CROSS-CUTTING.md#2-ci-and-test-coverage-gaps) |
| 9 | Medium (maint.) | `Engine` god class (WMC 453); `find_uid` O(n); never-compacted tombstones | `weave-core/src/engine.rs:426,622,877` | [03 §1](03-WEAVE-FINDINGS.md#1-weave-core) |
| 10 | Medium (maint.) | Two TS guest runtimes, `templates/ts/weave_node.ts` (401 lines) vs `sdk/ts/src/index.ts` (816 lines), with no parity test | `weave-dev/src/lang.rs:124` | [05 §1](05-CROSS-CUTTING.md#1-duplication-across-crate-and-repo-boundaries) |
| 11 | Medium (maint.) | Two wasmtime `weave:fn` hosts with string-matched trap classification | `weave-provider/src/wasm.rs:782`; Silk `silk-tools/src/wasm.rs:129` | [05 §1](05-CROSS-CUTTING.md#1-duplication-across-crate-and-repo-boundaries) |
| 12 | Medium (maint.) | `AgentLoop::rounds` (371 lines, cyclomatic 55, 18 returns) and `llama_pool::actor_with` (333 lines, cyclomatic 44) | Silk `silk-core/src/agent_loop.rs:573`; `silk-models/src/llama_pool.rs:1176` | [04 §2](04-SILK-FINDINGS.md#2-silk-core), [§5](04-SILK-FINDINGS.md#5-silk-models) |
| 13 | Low/Med | Python SDK installs top-level `weave` import package (collides with PyPI `weave`); duplicates `weave-dev` in `sdk/rust.py` | `sdk/python` | [03 §9](03-WEAVE-FINDINGS.md#9-sdkpython-weave-node-py) |
| 14 | Low/Med | Dependency pins for gpui-kit and lace repeated per crate in Weave (Silk centralises them) | crate `Cargo.toml`s | [05 §5](05-CROSS-CUTTING.md#5-dependency-pins-and-workspace-hygiene) |
| 15 | Low | Docs and comment drift: `rust/` paths, Python-era comments, wrong kind count | see [05 §4](05-CROSS-CUTTING.md#4-documentation-drift) | |

## Files in this report

| File | Contents |
|---|---|
| [00-INDEX.md](00-INDEX.md) | This page |
| [01-ARCHITECTURE-MAP.md](01-ARCHITECTURE-MAP.md) | Crate maps, dependency graphs, request and evaluation flows, Silk runtime and sidecar topology, the Weave↔Silk seam |
| [02-PLAN-VS-REALIZED.md](02-PLAN-VS-REALIZED.md) | Master plan phases 0–6, blockers, standing rules, Silk milestones, deviations |
| [03-WEAVE-FINDINGS.md](03-WEAVE-FINDINGS.md) | Weave per crate: separation of concerns, smells, bugs, inefficiencies |
| [04-SILK-FINDINGS.md](04-SILK-FINDINGS.md) | Silk per crate, same structure |
| [05-CROSS-CUTTING.md](05-CROSS-CUTTING.md) | Duplication, CI, docs drift, security, pins, tooling |
| [06-RECOMMENDATIONS.md](06-RECOMMENDATIONS.md) | Prioritised P0/P1/P2 backlog with effort estimates |
| [07-METRICS.md](07-METRICS.md) | Raw numbers: LOC, tests, smells, complexity, clones |
| [08-IMPROVEMENT-PLAN.md](08-IMPROVEMENT-PLAN.md) | Wave-structured improvement plan |
| [09-IMPROVEMENT-PLAN-AMENDMENTS.md](09-IMPROVEMENT-PLAN-AMENDMENTS.md) | Amendments to 08: corrected fix designs, plan errors, missing items, worker order |
| [10-IMPROVEMENT-PLAN-V2.md](10-IMPROVEMENT-PLAN-V2.md) | Revised improvement plan (V2) |
| [11-IMPLEMENTATION-REVIEW.md](11-IMPLEMENTATION-REVIEW.md) | Review of the V2 implementation (Weave `5a60f4f`, Silk `e36d423`): issues and bugs only |
| [12-FIX-REVIEW.md](12-FIX-REVIEW.md) | Review of the fixes for 11 (Weave `40112b0`, Silk `804651f`): status per finding, new bugs |
| [13-SECOND-FIX-REVIEW.md](13-SECOND-FIX-REVIEW.md) | Review of the fixes for 12 (Weave `906e11c` 0.2.1, Silk `v0.5.1`): status per finding, CI state, new bugs |
| [14-THIRD-FIX-REVIEW.md](14-THIRD-FIX-REVIEW.md) | Review of the fixes for 13 (Weave `16ba02b` 0.2.2, Silk `v0.5.2`): status per finding, two verified regressions, CI state |
| [16-FOURTH-FIX-AND-REFACTOR-REVIEW.md](16-FOURTH-FIX-AND-REFACTOR-REVIEW.md) | Review of the fixes for 14 and the CodeRadar refactor (Weave `5f0d980` 0.2.4, Silk `b549c2d` 0.5.4): status per finding, rotation bug, CodeRadar before/after, spaghetti structures |
| [18-PLAN17-IMPLEMENTATION-REVIEW.md](18-PLAN17-IMPLEMENTATION-REVIEW.md) | Review of Plan 17 as built (Weave `6cb92fe` 0.2.5, Silk `752130e` 0.5.5): R1–R13 status, CodeRadar before/after, window-coupling count (carrier structs), gate status, `weave-dev` WL305 bug, test runs |
| [19-REVIEW18-FIX-REVIEW.md](19-REVIEW18-FIX-REVIEW.md) | Review of the fixes for 18 (Weave `79559e3`, Silk `d5ba075`, both unpushed): status per finding, window coupling weighted by size, broken god-class gate in the committed `spaghetti.py`, `window_command` hotspot, N14 race, whole-workspace test runs |
| [20-REVIEW19-FIX-REVIEW.md](20-REVIEW19-FIX-REVIEW.md) | Review of the fixes for 19 (Weave `23f158e`, Silk `8067607`, both unpushed): every metric claim confirmed, window-coupling and `WeaveWindow` gates met, `Document` split, self-test gap in the gate (N23), `doc_ops` parameter lists, CodeRadar dead-code false positives; no tests run |
| [21-REVIEW20-FIX-AND-RELEASE-REVIEW.md](21-REVIEW20-FIX-AND-RELEASE-REVIEW.md) | Review of the fixes for 20 and the releases (Weave `v0.2.6` `d1a4017`, Silk `v0.5.6` `09e956a`): claims confirmed, `SilkRuntime` / `InspectorPanel` / `doc_ops` untangling, Weave v0.2.6 tagged with every CI job blocked by billing (N26), gate not in CI; no tests run |

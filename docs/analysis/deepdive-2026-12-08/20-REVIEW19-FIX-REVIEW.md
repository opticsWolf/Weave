# 20 — Review of the fixes for report 19 (Weave `23f158e`, Silk `8067607`)

This report checks the work done for [19-REVIEW18-FIX-REVIEW.md](19-REVIEW18-FIX-REVIEW.md) (N14–N22 and the §9 flake). It re-runs the CodeRadar spaghetti analysis and checks the implementer's numbers against independent measurements. **No tests were run for this report** (§8).

## 1. Scope and method

| Repo | Before (report 19) | After (this report) | Diff |
|---|---|---|---|
| Weave | `79559e3` | `23f158e` (local `dev_rustify`, **not pushed**, 27 ahead of `origin`) | 20 files, +1,691 / −1,257; 10 commits (4 merges) |
| Silk | `d5ba075` | `8067607` (local `dev_rustify`, **not pushed**, 6 ahead of `origin`) | 3 files, +230 / −166; 2 commits (1 merge) |

- **Snapshots:** both heads were copied with `git archive` into a scratch folder and indexed there. The main checkouts were only read with git.
- **CodeRadar:** `init`, `get-smells`, `find-clones` and a `query` over all functions were run on both snapshots. The results were compared with the report-19 exports.
- **Scripts:**
  - report 18's `cr_spaghetti.py` and `cr_smells.py`;
  - `win_coupling.py` and `win_weight.py`;
  - a new `smell_delta.py`, which lists the smell rows added, removed or changed between two exports;
  - the committed and fixed `tools/coderadar/spaghetti.py`, run on both snapshots and with `--self-test`.
- **Checks:** every claim in the implementer's summary was checked, and every finding was confirmed by reading the code.

## 2. Summary

**Every metric claim holds, and the fixes are real code changes, not just better numbers.**

| Claim | Implementer | Measured here | Verdict |
|---|---|---|---|
| Carrier structs | 0 | 0 | Holds |
| `WeaveWindow` methods (gate ≤ 75) | 78 → 64 | **64** | Holds; gate met |
| Functions that can reach the whole window (gate ≤ 75) | 86 → 73 | **73** | Holds; gate met |
| `menu_run::window_command` | complexity 46 / 154 lines → 10 / 39 | **10 / 39** (CodeRadar) | Holds; it is now a one-level router |
| Weave prod god-class smells | 1 → 0 | **0** (CodeRadar and the fixed `spaghetti.py`) | Holds |
| `Document` | WMC 118 → 65, CBO ≤ 4 | not flagged; summed over `document.rs` + `persist.rs`: 52 methods / WMC 132 / 660 lines | Holds. CodeRadar's god-class WMC is per file, which is where the 65 comes from |
| Silk god-class / brain-method smells | 0 / 6 → 0 / 5 | **0 / 5** | Holds; `RunJob` is gone from the list |
| `RunJob::deliver_detached` | complexity 15 → 2 | 18 lines, not flagged; the work is in `delivered` / `resume` / `drain` / `write_turns` | Holds |
| File-level call cycles | 0 / 0 | **0 / 0** | Holds |

**Weighted by size (`win_weight.py`):**
- The 73 window-reaching functions hold **12 % of GPUI complexity and 13 % of its lines**, down from 15 % / 16 % at `79559e3`, and from 67 % / 79 % before Plan 17.
- `window_command` is no longer the largest of them. The largest is now `apply_canvas_effects`, with complexity 15.

**Report-19 findings:** N14–N21 are fixed (§3). Three small new findings follow from the fixes (N23–N25, §5).
- **N23:** the gate's `--self-test` checks frozen rows only, so it cannot catch schema drift in live CodeRadar output, despite the claim.
- **N24:** splitting `Document` added 6–7-parameter functions to `doc_ops.rs`.
- **N25:** CodeRadar marks about ten of the moved methods as dead code. All of them are called; these are false positives.

**N22 is still open.** Both heads are unpushed, there is no CI run, and both repos still carry the released version numbers (Weave 0.2.5, Silk 0.5.5). Weave still pins Silk `v0.5.5` at `752130e`, so none of the Silk fixes from reports 19 or 20 reach a Weave build.

## 3. Status of report-19 findings

| ID | Finding | Status | Notes |
|---|---|---|---|
| N14 | `SocketWriter::drop` shut both halves, racing the drain | **Fixed** | `drop` now shuts only `Shutdown::Write`, and the comment explains why. The read handle belongs to the reader thread, which drains and then drops it. `Shutdown::Both` remains only where it should: over the connection cap, a socket that refuses the write timeout, `give_up`, and a writer that misses `WRITER_GRACE`. The last two are the stuck-peer cases, where a reset is acceptable. |
| N15 | `spaghetti.py` god-class filter read keys CodeRadar does not produce | **Fixed** (one nit, N23) | `filter_smells` reads `rule_id` and takes the file from `entity_id`. It now prints both god-class and brain-method smells. Run on the snapshots: Weave 0 god class / 18 brain method, Silk 0 / 5. That matches CodeRadar directly. |
| N16 | `window_command` (complexity 46) concentrated the window access | **Fixed** | It is now a router with one arm per family (complexity 10, 39 lines). Each family's code moved to the type that owns its state: `Style::apply_command` returns a `StyleEffect`; `panel_command` / `layout_command` take a `DockCommands` (dock, `DockParts`, canvas, file, inspector); `group_command` takes canvas and status; `relaunch` takes the `Relaunch` state. Only `session_command` and the arrangement step (`DockHost::apply_pending_layout`) still take the window, and both are documented as such. |
| N17 | `weave-conform` skipped WL305 | **Fixed** | `weave_version_range` and `weave_version_findings` now live in `weave_provider::conform`. `conform_set` reports WL305 and returns before starting any component, `weave-conform` exits 1 on it, and `weave-dev` re-exports both functions. `weave-dev/src/conform.rs` is deleted, so the check exists once. |
| `Document` god class | Critical, WMC 118, CBO 5 | **Fixed** | Op application moved out of `Document`, and it is a real separation, not a renaming. `DocState` holds the three maps (ids, meta, groups). `doc_ops.rs` has one free function per op over `(&mut Engine, &mut DocState)`, and none of them sees the history. `Document` keeps the history, the recorded edits and persistence. The data types are in `document/types.rs`, and `impl NodeFactory for Catalog` moved to `kernels/mod.rs`. The cost is N24. |
| N18 | Early return in `canvas_double_click` dropped `Focus` / `CommitHeldEdits` | **Fixed** | `canvas_double_click` now takes `&mut CanvasEffects` (`dock.rs:1925`). |
| N19 | Effects now run after the gesture | **Fixed (documented)** | The handler's doc (`dock.rs:1894`) states that the order is intentional. |
| N20 | `RunJob::deliver_detached` complexity 15, 106 lines | **Fixed** | `deliver_detached` only registers and spawns. The task body is `delivered` (about 49 lines), which uses `resume`, `drain` and `write_turns`. `RunJob` is no longer a brain method. |
| N21 | New 6–7-parameter functions | **Fixed** | **Weave:** `MenuParts<'a>` has 6 of `WeaveWindow`'s 18 fields, built by the `menu_parts!` macro at the borrow site. `context_menu`, `field_target` and `field_command` take ≤ 4 parameters. **Silk:** `StartCtx`, `HealthWait` and `LedgerWrite` bring `bring_up`, `wait_health(_ready)`, `save_turns`, `persist_transcript`, `RunJob::open` and `spawn_run` to ≤ 5. Silk's remaining 6-parameter functions (`Actor::started`, `open_slot`, `handle_call`) predate report 19. |
| N22 | Unpushed, unversioned, Silk pin stale | **Open** | Still the same: unpushed, still 0.2.5 / 0.5.5, still pinned to `752130e`. |
| §9 flake | `a_host_that_dies_on_its_way_up_fails_fast` 5.29 s vs 5 s | **Fixed as suggested (not run here)** | `wait_health` now calls `try_wait` again right after a failed probe, before sleeping, which removes the "one probe late" cause. The test's limit went from 5 s to 10 s against the test's 20 s `start_timeout`, and the comment explains why. The test still rules out waiting for the bound. |

## 4. Details

### 4.1 `Style::apply_command`: behaviour kept, one deliberate change

The style arms moved out of `window_command` into `Style::apply_command` (`lib.rs:493`, complexity 15, 51 lines). They now return a `StyleEffect { theme, font_scale, save_settings, ask_for_theme_file, status, ran }`, which `WeaveWindow::apply_style_effect` carries out. The old and new arm bodies were compared one by one:

- **Same behaviour:**
  - `Theme`: draw the theme, then save the settings only if it applied.
  - `LoadThemeAsking`, `Grid`, `PanelAccent`, `Wires`, `FontScale`, `NextPalette`, `ToggleGeometry`.
  - A theme file that fails to load: the reason goes to the status line, and the command reports not-run.
- **One change, an improvement:** a loaded theme file used to save the settings even when `set_theme` refused its name. Now it saves only when the theme applied, like `Theme`.

`Style::apply_command` is CodeRadar's one new High-complexity function in GPUI. It is the old `style` arm moved to the type that owns its state, so it can no longer reach the window.

### 4.2 `Document`: what the split did to the metrics

| | `79559e3` | `23f158e` |
|---|---|---|
| `Document` (summed over files) | 65 methods / WMC 185 / 927 lines | 52 / 132 / 660 |
| CodeRadar god-class | Critical (WMC 118, CBO 5) | none |
| CodeRadar brain-method | High (WMC 118, max 15) | none |
| `apply` hub (fan-out 13, complexity 15) | `Document.apply` | `doc_ops::apply`, the same function moved |

`Document` still has a wide public API (52 methods), but most of it is now one-line delegation to `DocState`, or a recorded edit built on `edit_op`. That is a facade, which is the right shape here.

### 4.3 N14: what remains is bounded and documented

With `drop` shutting only the write half, the normal refusal path has no race left:
1. The reader sends `Refused`.
2. It drains up to 64 KiB for at most 200 ms.
3. It sends `Closed` and drops its own handle.

Meanwhile the writer writes the reply and sends a FIN. A peer that keeps sending past the drain limits can still get a reset when the last handle closes, but that is the documented limit of `discard_input`, not a race.

## 5. New findings

| # | Severity | Where | Finding |
|---|---|---|---|
| N23 | Nit | Weave `tools/coderadar/spaghetti.py` | **The self-test does not catch schema drift.** `--self-test` runs `filter_smells` on rows recorded in the script, so it passes however CodeRadar's live output changes. The implementer said it "exits non-zero on schema drift", but that applies only to drift in the script itself. A live run whose rows lack `rule_id` still prints "0" and exits 0, which is exactly the N15 failure. In `main`, fail when `get-smells` returns rows but none has `rule_id` and `entity_id`. If the script is meant as a gate rather than a report, also exit non-zero when it finds a prod god class. Two minor points: it calls bare `coderadar` from PATH (on this machine that is the same 0.16.0 build, so the numbers agree), and `main` is now itself a High-complexity function (complexity 22). |
| N24 | Low | Weave `crates/weave-core/src/document/doc_ops.rs` | **New long parameter lists.** `add_port` (7), `connect` (6) and `remove_port` (6) are new long-parameter-list smells. They come from `apply` spreading each `Op` variant's fields into separate arguments next to `eng` and `state`. Passing the variant's fields as one value (or `&Op` with the match inside) would remove them. This is the same trade-off as N21, moved into `weave-core`. |
| N25 | Info | both repos | **Dead-code false positives.** CodeRadar marks several moved functions as unreachable, some at High: `WeaveWindow::apply_style_effect`, `Style::apply_command`, `DocState::snapshot` / `group_of`, `EditBuffer::text_edit`, `SessionFile::show_title`, and Silk's `HealthWait::exited`, `StartCtx::bound` and the new `RunJob` helpers. Every one has a caller, for example `menu_run.rs:546-548`, `doc_ops.rs:202`, `menu_run.rs:200` and `lib.rs:890`. CodeRadar does not follow calls made through a field (`w.style.…`, `self.state.…`) or inside a spawned `async move`. Ignore them, and don't feed CodeRadar's dead-code list to a cleanup. |

## 6. CodeRadar before and after

### 6.1 Smells

| Rule / severity | Weave `79559e3` → `23f158e` | Silk `d5ba075` → `8067607` |
|---|---|---|
| god-class | **1 Critical → 0** | 0 → 0 |
| brain-method Critical / High | 1 / 18 → 1 / **17** (`Document` out) | 0 / 6 → 0 / **5** (`RunJob` out) |
| high-cyclomatic-complexity Critical / High | 35 / 195 → 35 / 196 | 5 / 106 → 5 / 105 |
| long-method High / Medium | 53 / 255 → 53 / 255 | 21 / 169 → 20 / 169 |
| deep-nesting High / Medium | 35 / 163 → 35 / 162 | 6 / 67 → 6 / 67 |
| long-parameter-list High / Medium / Info | 39 / 66 / 128 → 38 / 66 / 127 | 8 / 28 / 50 → 8 / **22** / 51 |
| excessive-returns High / Medium | 11 / 20 → 11 / 20 | 6 / 10 → 6 / 10 |

**What changed in the touched files (`smell_delta.py`):**
- **Gone:**
  - Weave: the `Document` god class and brain method; `window_command`'s Critical complexity and High length; the 7- and 6-parameter menu handlers.
  - Silk: the `RunJob` brain method; `deliver_detached`'s complexity and length; five 6-parameter functions.
- **New:**
  - `Style::apply_command`: complexity 15 (§4.1).
  - `doc_ops::apply`: complexity 15, the moved hub.
  - `doc_ops` long parameter lists (N24).
  - `spaghetti.py::main`: complexity 19 → 22.
  - Dead-code false positives (N25).

### 6.2 Hotspot functions

| Function | `79559e3`: complexity / lines | `23f158e` / `8067607` | Verdict |
|---|---|---|---|
| `menu_run::window_command` | 46 / 154 | **10 / 39** | Router |
| `Style::apply_command` | (inside `window_command`) | 15 / 51 | Moved to its owner |
| `menu_run::step` | 14 / 68 | 14 / 59 | Unchanged |
| `Document.apply` → `doc_ops::apply` | 15 / 22 | 15 / 26 | Moved |
| `RunJob::deliver_detached` | 15 / 106 | small, 18 lines | Split |
| `wait_health` | — | + one `try_wait` after a failed probe | Flake fix |

### 6.3 Clones

The raw `find-clones` output is the same size as in report 19: Weave 20 groups, Silk 29, mostly tests. Report 19's two non-intentional Weave production clones are still present: `pulse.rs` `Waveform.name` ↔ `node.rs` `Role.name`, and the `edit_buffer.rs` three-way `markdown_source` / `text_area_text` / `code_text`. The latter has moved from `WeaveWindow` onto `EditBuffer`. Report 19's §10.6 item "the two remaining clones" is still open.

## 7. Spaghetti analysis

### 7.1 How much GPUI code can reach the whole window

| Snapshot | Functions | Window methods | Take the window | Carrier methods | Their total complexity | Their lines | Share of GPUI complexity | Share of GPUI lines |
|---|---|---|---|---|---|---|---|---|
| `5f0d980` (before Plan 17) | 314 | 314 | 0 | 0 | 1,061 | 7,399 | 67 % | 79 % |
| `6cb92fe` (v0.2.5) | 224 | 75 | 69 | 80 | 685 | 4,505 | 37 % | 45 % |
| `79559e3` | 86 | 78 | 8 | 0 | 279 | 1,616 | 15 % | 16 % |
| **`23f158e`** | **73** | **64** | **9** | **0** | **232** | **1,401** | **12 %** | **13 %** |

Per file at `23f158e`:

| File | Window methods | Take the window |
|---|---|---|
| `lib.rs` | 24 | 0 |
| `file.rs` | 16 | 0 |
| `edit_buffer.rs` | 13 | 0 |
| `app_shell.rs` | 7 | 0 |
| `title.rs` | 3 | 0 |
| `dock.rs` | 1 | 1 |
| `menu_run.rs` | 0 | 4 (`run`, `step`, `window_command`, `session_command`) |
| `canvas_pane.rs` | 0 | 2 |
| `menu.rs` | 0 | 2 |

**Largest coupled functions:**

| Function | Complexity | Lines |
|---|---|---|
| `apply_canvas_effects` | 15 | 40 |
| `menu_run::step` | 14 | 59 |
| `minimap_command` | 14 | 54 |
| `window_command` | 10 | 38 |
| `send_input` | 10 | 34 |
| `commit_pending` | 8 | 50 |

Every function in this group is under complexity 16. The listener-closure caveat from report 19 §7.1 still applies to both counts equally.

**Narrow-borrow structs:** `DockParts` holds 4 references, `MenuParts` 6 of 18 window fields, and `DockCommands` a `DockParts` plus 4 references. Each is a named subset built where it is borrowed, and none of them holds `&mut WeaveWindow`, so they are not carriers. `MenuParts` is close to the upper end of what is still narrow (a third of the window's fields). If it grows, split it by menu family instead of adding fields.

### 7.2 Largest types, summed across files

| Type | `79559e3`: methods / complexity / lines | Now |
|---|---|---|
| `Engine` | 131 / 140 / 401 | 131 / 140 / 401 (unchanged facade; the ≤ 65 gate is still not met) |
| `CanvasView<C>` | 69 / 155 / 797 | unchanged |
| `WeaveWindow` | 78 / 210 / 1,288 | **64 / 193 / 1,184** |
| `CanvasRenderer` | 56 / 174 / 1,728 | unchanged |
| `Document` | 65 / 185 / 927 | **52 / 132 / 660** |
| `DockHost` | 50 / 121 / 820 | unchanged |
| `InspectorPanel` | 38 / 151 / 1,066 | unchanged (it holds 23 of Weave's ≥ 6-parameter GPUI functions) |
| Silk `AgentKernel` | 38 / 77 / 374 | 38 / 77 / 371 |
| Silk `SilkRuntime` | 27 / 90 / 637 | unchanged; now the largest Silk type by complexity and a High brain method |

### 7.3 Hubs and cycles

- **Weave hubs:** `call_with`, `Reduction.compute`, `emit_project`, `analyze`, `doc_ops::apply` (formerly `Document.apply`), `drive_graph`, `RangeND.build`. The set is unchanged.
- **Silk hubs:** one, `web.rs::extract_document`.
- **Cycles:** none at file level, and no file pairs calling each other both ways, in either repo. Confirmed by both `cr_spaghetti.py` and the committed `spaghetti.py`.

## 8. Plan 17 gates

| Gate | `79559e3` / `d5ba075` | Now |
|---|---|---|
| Functions that can reach the whole window ≤ 75 | 86 | **73: met** |
| `WeaveWindow` ≤ 75 methods | 78 | **64: met** |
| `Engine` ≤ 65 methods | 131 | 131: not met (AM-19 option a) |
| No god classes | 1 Critical (gate blind to it) | **0: met**, and the gate can now see one (with the N23 caveat) |
| No brain methods in `engine/` | met | met |
| No file-level call cycles | met | met |
| Clones: Silk ≤ 3, Weave only intentional | Weave 2 not intentional | unchanged |
| R4: tags only on green CI | no CI (unpushed) | **no CI (unpushed)**, N22 |

## 9. Tests

**None were run for this report.** Whole-workspace runs of both snapshots were started and then stopped at the user's request before any test ran: Weave was still compiling, Silk was in its test build. The temporary target folders were deleted.

What this means for the findings:
- Everything above comes from reading the code and from CodeRadar. Nothing in it depends on a test outcome.
- The implementer reports `WEAVE_R19_FINAL_GATES_OK` and `SILK_R19_FINAL_GATES_OK`, the N14 TCP refusal tests passing 10/10, and `tests/onnx.rs` passing 16/16 (the flake test 8/8 in full runs, 5/5 isolated). **This review has not checked any of these.**
- The changes most worth a test run:
  - `weave-core` (the `Document` split; undo and redo go through `doc_ops`);
  - `weave-gpui --test shell` (the menu router and the style effects);
  - `weave-control` (the socket shutdown);
  - `weave-provider --test conform`;
  - Silk `silk-nodes` (`RunJob`), plus `silk-runtime --test onnx` after `cargo build -p silk-onnx-serve`.

## 10. Suggested order

1. **Release (N22):** this is the only report-19 item left, and it blocks all the others from reaching anyone.
   - Bump Silk to 0.5.6 and Weave to 0.2.6.
   - Push, and get CI green.
   - Tag.
   - Repin Weave to the new Silk tag.
2. **Run the test suites named in §9** on the pushed heads, ideally in CI on all three platforms.
3. **N23:** make `spaghetti.py` fail on live rows that lack `rule_id` / `entity_id`. Decide whether it is a report or a gate, and if a gate, exit non-zero on a prod god class.
4. **N24:** pass the `Op` variant's fields as one value to `doc_ops::{add_port, connect, remove_port}`.
5. **Next structural targets:**
   - `Engine` (131 methods; AM-19);
   - `InspectorPanel` (most of the 6–8-parameter GPUI functions);
   - `SilkRuntime` (Silk's largest type, a High brain method);
   - the two remaining Weave clones.
6. **Ignore** CodeRadar's dead-code findings for the moved methods (N25).

## Appendix: scratch artefacts

All under `C:\Users\Main\AppData\Local\Temp\claude\05071bd3347af081\c9ff900b-3fdf-461a-99f8-ed686a0e0fa5\scratchpad\r8\`:

- **Snapshots:**
  - `weave\`: Weave `23f158e`
  - `silk\`: Silk `8067607`
- **Diffs against report 19's refs:** `weave.diff`, `silk.diff`
- **Script:** `smell_delta.py`
- **CodeRadar output, in `cr\`:**
  - `smells-{weave,silk}.json`
  - `clones-{weave,silk}.json`
  - `fns-{weave,silk}.json`
  - `{weave,silk}-smells.txt`
  - `spag-{weave,silk}.txt`
  - `gate-{weave,silk}.txt`: the output of the committed `spaghetti.py`
- **Partial build logs from the stopped runs:** `weave-test.log`, `silk-test.log`

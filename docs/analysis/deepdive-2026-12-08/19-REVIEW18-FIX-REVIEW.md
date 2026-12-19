# 19 — Review of the fixes for report 18 (Weave `79559e3`, Silk `d5ba075`)

This report checks the work done for [18-PLAN17-IMPLEMENTATION-REVIEW.md](18-PLAN17-IMPLEMENTATION-REVIEW.md) (N1–N14 and the §4 residuals). It re-runs the CodeRadar spaghetti analysis and checks the numbers the implementer reported against independent measurements.

## 1. Scope and method

| Repo | Before (report 18) | After (this report) | Diff |
|---|---|---|---|
| Weave | `6cb92fe` (tag `v0.2.5`) | `79559e3` (local `dev_rustify`, **not pushed**) | 38 files, +4,201 / −2,561; 17 commits (8 merges) |
| Silk | `752130e` (tag `v0.5.5`) | `d5ba075` (local `dev_rustify`, **not pushed**) | 11 files, +1,857 / −1,106; 4 commits (2 merges) |

- Both heads were copied with `git archive` into a scratch folder and indexed there. The main checkouts were only read with git.
- CodeRadar commands run on both snapshots: `init`, `get-smells`, `find-clones --max-groups 500`, and a `query` over all functions. The results are compared with the report-18 exports of `6cb92fe` and `752130e`.
- **Scripts used:**
  - report 18's `cr_spaghetti.py` (sums each type across files; finds hubs, cycles, file pairs that call each other both ways);
  - `win_coupling.py`;
  - the newly committed `tools/coderadar/spaghetti.py` and `tools/coderadar/win_coupling.py`;
  - one new script, `win_weight.py`. It weights window coupling by the complexity and lines of each coupled function, using CodeRadar's numbers, so a drop in the *count* can be told apart from a drop in the *amount of code*.
- Every claim in the implementer's summary was checked. Each new finding was confirmed by reading the code.
- Targeted tests were run on both snapshots (§8).

## 2. Summary

**Most of it is real, and the headline coupling claim holds up when weighted by size.**
- **Weave GPUI:**
  - There are no carrier structs left. `CanvasRenderer` and `CanvasController` now borrow named fields (canvas, cards, edits, menus, …), and actions only the window can perform come back as typed `CanvasEffect`s, applied in one place.
  - Functions that can reach the whole window: 314 (before Plan 17) → 224 (v0.2.5) → **86**, the same number the implementer gave.
  - The share of GPUI complexity those functions hold: **67 % → 37 % → 15 %**; the share of GPUI lines: **79 % → 45 % → 16 %** (`win_weight.py`). This is a real untangling, not a relabelling.
- **Weave engine:** `Scheduler` went from 43 methods (total complexity 196) to **15 / 21**. The work moved into `Evaluator` (21 / 86), `Effects` (17 / 72) and `GraphRunner` (4 / 17), each owning its own state. Nothing in `engine/` is flagged as a brain method any more.
- **Silk:**
  - `ModelCaller` now holds seven narrow borrows and no reference to `AgentLoop`.
  - `SidecarSupervisor` went from 38 methods (complexity 110) to 20 / 53, with the slot bookkeeping in a new `SlotTable`.
  - `AgentKernel` went from 48 / 134 to 38 / 77.
  - `BinaryDiscovery`'s largest method fell from complexity 17 to 7.
- **Bug fixes:**
  - N13 (generated plugins refused by the loader) is fixed at the source.
  - N14 (connection reset after a refusal) is largely fixed.
  - N11 (endless repaint at zero canvas size) is fixed.
  - The clones flagged as N8 and the `document.rs` pair are gone.
  - Every Silk residual from report 18 §3/§4.1 has a test.

**Three claims do not hold:**
1. **"0 per-file god-class smells across both repos" is false for Weave.** CodeRadar now reports `Document` as a **Critical** god class (total complexity 118, coupling to 5 other types), new since v0.2.5. The committed `tools/coderadar/spaghetti.py` cannot see this, because its god-class filter reads JSON keys that CodeRadar does not produce (N15). The committed gate can never fail.
2. **The `menu_run.rs` drop from 21 window-taking functions to 3 is mostly a merge, not a narrowing.** Their bodies now sit in one new `window_command(w: &mut WeaveWindow, ..)`: complexity **46**, 154 lines, now the second most complex function in Weave and the largest remaining piece of code with access to the whole window (N16).
3. **`WeaveWindow` grew from 75 to 78 methods**, above the Plan 17 limit of 75 it met in v0.2.5. The new methods are the effect appliers (`apply_canvas_effects`, `inspector_command`, …). This is a reasonable trade-off, but the gate is now missed as written.

**Tests:** both whole workspaces were run on Windows. Weave: 912 passed, 0 failed. Silk: 1,569 passed and 1 failed, an ONNX start-up timing test that is flaky under load and passes when rerun (§9).

**Nothing has been released or run in CI.** Both heads exist only on the local `dev_rustify` branches and still carry the released version numbers (Weave 0.2.5, Silk 0.5.5). Weave still pins Silk `v0.5.5` at `752130e`, so none of the Silk fixes reach a Weave build yet.

## 3. Status of report-18 findings

| ID | Finding | Status | Notes |
|---|---|---|---|
| N1 | `CanvasRenderer` / `CanvasController` were carriers | **Fixed** | Narrow field borrows plus `CanvasEffect`s, applied by `WeaveWindow::apply_canvas_effects`. `CanvasRenderer` still has 56 methods (total complexity 174, 1,728 lines), but none of them can reach the window. Nits in §5 (N18, N19). |
| N2 | `DockHost` associated functions took the window | **Fixed** | Window-taking functions in `dock.rs`: 44 → 1 (`DockHost::apply_pending_layout`, `dock.rs:960`). `DockParts<'a>` holds `panels`, `extensions`, `focus` and `is_app`, and nothing else. |
| N3 | 21 `menu_run.rs` functions took the window | **Partly fixed** | The graph, view, field and history handlers now take narrow parts. The session, panel, layout, group and style handlers were merged into `window_command` (N16). |
| N4 | `Scheduler` was a brain method; `Engine` was 129 forwarders | **`Scheduler` fixed; `Engine` unchanged** | `Engine` still has 131 methods (total complexity 140). The Plan 17 limit of 65 remains unmet; AM-19 option (a) stands. |
| N5 | `ModelCaller { lp: &mut AgentLoop }` was a carrier | **Fixed** | Seven narrow borrows (`engine`, `hooks`, `limits`, `control`, `retry`, `compactor`, plus a `has_tools` flag). |
| N6 | `SidecarSupervisor` was large; `BinaryDiscovery` a brain method | **Fixed** | 20 methods / total complexity 53, plus `SlotTable` 17 / 39. `BinaryDiscovery`'s largest method has complexity 7 and it is no longer flagged. |
| N7 | `AgentKernel` was growing | **Fixed** | 38 / 77, plus `RunJob` and `AgentDelivery`. `RunJob` is a new High brain method (N20). |
| N8 | Clone: `subway.rs` h/v edge blocking | **Fixed** | One `block_edges` over an `EdgeAxis`. |
| N9 | Leftover clones | **Partly fixed** | `document.rs` is fixed (`Op::wire` / `Op::cut`). `pulse.rs:42` vs `node.rs:56` and the `edit_buffer.rs` three-way clone remain. Weave clone groups: 7 → 5, of which 3 are the intentional C template copies. |
| N10 | `call_with` hub | Unchanged by design | |
| N11 | Endless repaint at zero canvas size | **Fixed** | At zero size it clears `open_size` and returns without `cx.notify()`. A new test is in `tests/shell.rs`; the implementer says it failed before the fix, which this review did not re-check. |
| N12 | Python parameter objects | No issue | |
| N13 | `weave-dev` wrote `weave = ">=0.1, <0.2"` | **Fixed** (one gap) | `weave_version_range()` derives the range from `CARGO_PKG_VERSION` and is used by all three generators. `weave-dev conform` reports WL305 before running tier 2. The C and TS example manifests were corrected. The gap: the separate `weave-conform` binary still skips the check (N17). |
| N14 | A refused socket reset the connection instead of closing it | **Mostly fixed** | `discard_input` (at most 64 KiB, 200 ms) and `shutdown(Write)` first. One race remains (§4.1). |
| §4.1 #1 | R1: rotation lock released at timeout | **Fixed** | `release_rotation_after` keeps the lock in a tokio task until the slow child exits; three tests. |
| §4.1 #3 | 64-bit file index on ReFS | **Fixed** | `GetFileInformationByHandleEx(FileIdInfo)` (128-bit id), with a fallback. `FileId` is now `(u64, u128)`. |
| §4.2 | Silent shutdown when setting the write timeout fails; `READ_POLL` undocumented; `attach` complexity 22 | **Fixed** | The failure is logged; `READ_POLL` has a "not a tuning knob" comment. `attach` is split into `Connection::attach` (complexity 3) plus `ConnectionWriter::spawn` (9) and `ConnectionReader::spawn` (13). |
| R6 nit | Whitespace-only `WEAVE_CONTROL_TOKEN_FILE` | **Fixed** | It is trimmed before the emptiness check; there is a test. |
| R10 nit | A cleaned environment with no PATH fell back to Silk's PATH | **Fixed** | `ChildPath::{Inherit, Explicit}`. Nit: the public `spawn_program_with_path(.., None)` still means "inherit", so only a `ChildSpec` can say "explicitly no PATH". |
| AM-31 | Commit the spaghetti scripts | **Done, with a defect** | `tools/coderadar/{spaghetti,win_coupling}.py` are in the tree. The god-class part of `spaghetti.py` is broken (N15). |

## 4. Details

### 4.1 N14: one race remains

`crates/weave-control/src/server.rs`.

**What happens now on a refused line:**
1. The reader thread sends `Incoming::Refused`, leaves its read loop, and then calls `discard_input(socket)` to read and throw away what the peer already sent.
2. Meanwhile the server loop hands the refusal to the writer thread. The writer writes it, exits, and its `SocketWriter::drop` calls `shutdown(Write)` and then **immediately** `shutdown(Both)`.

**The race:** on Windows, `shutdown(SD_RECEIVE)` (part of `Both`) **resets** the connection if received data is still queued or arrives afterwards. That is documented Winsock behaviour for TCP. So when the writer finishes before the reader has drained the rest of the line, the reset this fix exists to avoid still happens. The window is small, because the refusal travels through the server loop and the writer while the reader drains locally, which is why the test passed 10 out of 10 times. It is still a race and not an ordering guarantee.

**Fix:** in `SocketWriter::drop`, call only `shutdown(Write)` and leave the receive side to the reader. The reader already drains and then drops its handle. Alternatively, have the writer wait on a "drained" flag set by the reader, with the same 200 ms budget.

### 4.2 N16: `window_command` concentrates the remaining window access

`apps/weave-gpui/src/menu_run.rs:489`, `window_command(w: &mut WeaveWindow, command, window, cx)`: complexity 46, 154 lines.

- It contains the session, panel, layout, group and style handlers. In v0.2.5 these were six separate functions, `session`, `panel`, `layout`, `group`, `style` and `load_theme_file`, of complexity 5–13 each.
- The function count fell from 21 to 3, but the *amount* of whole-window code in `menu_run.rs` did not fall in proportion, and the result is one dispatcher with two levels of nested `match`.
- **Fix:** keep `window_command` as a one-level router and give each family its own method on the type that owns its state:
  - `SessionCommand` → `WeaveWindow::run_session` (it really does need the window: file dialogs, title, reload);
  - `PanelCommand` / `LayoutCommand` → `DockHost` plus `Panels`, with narrow borrows like the ones `DockParts` already uses;
  - `StyleCommand` → a `Style` method that returns "save settings: yes/no". Most of the nine style arms only change `w.style` or `w.canvas`, then set the theme or save the settings.

  This would also take most of the code out of the "can reach the whole window" set.

### 4.3 N15: the committed god-class gate cannot fail

`tools/coderadar/spaghetti.py:169-173` keeps a smell when:

```python
"god" in str(s.get("kind", s.get("smell", ""))).lower()
and is_prod_file(str(s.get("file_path", s.get("file", ""))))
```

CodeRadar's `get-smells --format json` rows have the keys `rule_id`, `entity_id`, `severity`, `message`, `entity_name` and `signals`. None of the keys the script reads exist, so the condition is always false.

| Run | CodeRadar `get-smells` | Committed `spaghetti.py` |
|---|---|---|
| `79559e3` | 1 god class: `Document`, **Critical**, "WMC=118 and CBO=5" | "Per-file god-class smells (prod): 0" |

The same script's cycle check works: on the pre-Plan-17 snapshot it finds both of the old cycles (`weave-silk` kinds ↔ runtime, and Python definition ↔ structure).

**Fix:** filter on `s["rule_id"] == "god-class"` and take the file from `s["entity_id"].split("::")[0]`. Add a self-test that runs the filter on one recorded smell row, so a format change fails loudly instead of reading as 0.

**`Document` itself:** its total complexity (118) did not change. The finding flipped because the measured coupling (CBO) reached 5 after the `Op::wire` / `Op::cut` helpers were added. This is a CodeRadar threshold effect rather than new tangling, but `Document` (65 methods across 2 files) was already the largest core type after `Engine`, and it is the next split candidate. Its history/undo half and its edit-operation half are separable.

### 4.4 N17: `weave-conform` still passes sets with an out-of-range version

The WL305 check lives only in the wrapper `weave_dev::conform::conform_set`. The standalone binary `crates/weave-provider/src/bin/weave-conform.rs:59` still calls `weave_provider::conform::conform_set` directly, so a set with a stale range passes there. That binary is the "tier 2" command `docs/PYTHON_SDK.md:35,105` and the Python SDK docstring name. Nothing in the code calls it today, so this is Low.

**Fix:** move the check into `weave_provider::conform::conform_set`, which both entry points call, using the host's own version there. The wrapper in `weave-dev` then goes away.

Two nits:
- The version used is `weave-dev`'s own `CARGO_PKG_VERSION`. That is correct while the workspace versions move together, but worth a comment.
- For a major version of 1 or more, `">={major}.{minor}, <{major}.{minor+1}"` is narrower than semver compatibility (`<{major+1}`). Not relevant at 0.x.

## 5. Other new findings

| # | Severity | Where | Finding |
|---|---|---|---|
| N18 | Nit | `apps/weave-gpui/src/dock.rs` `on_canvas_left_down` / `canvas_double_click` | The press pushes `Focus` and `CommitHeldEdits`, but when a double-click is taken it returns a **new, empty** `CanvasEffects`, and those two are lost. Today the first click of the double-click has already done both, so nothing visible breaks. It is a trap for the next handler that returns early. Make `canvas_double_click` take `&mut CanvasEffects` instead of building its own. |
| N19 | Nit | the same handlers | Effects now run **after** the gesture (`pointer_down`, clone, disconnect), not before it as in v0.2.5. A held edit is therefore committed after the press has changed the selection or the graph. No test shows a difference. The doc on `CanvasEffect::CommitHeldEdits` should say that the order changed on purpose, or the handler should apply the commit first. |
| N20 | Low | Silk `silk-nodes/src/kinds/agent.rs::RunJob.deliver_detached` | `RunJob` is new and owns its data, so it is not a carrier. But `deliver_detached` has complexity 15 and 106 lines, and CodeRadar flags `RunJob` as a new High brain method. Split the stream/tally handling from the finish/ledger write. |
| N21 | Low | Weave GPUI `menu_run.rs::context_menu`, `field_command` (7 parameters each), `field_target` (6); Silk `RunJob.open`, `spawn_run`, `save_turns`, `wait_health_ready`, `bring_up` (6 each) | New long parameter lists, the usual cost of narrow borrows. In the menu handlers, the parts that always travel together (`canvas`, `panels`, `status`, `menus`) can become a `MenuParts<'a>`, like `DockParts<'a>`. |
| N22 | Process | both repos | Both heads are unpushed and keep the released version numbers. A `v0.2.5` built from `dev_rustify` is now a different program from the `v0.2.5` tag. Bump before any artefact leaves the machine, and push so CI runs (Weave CI is still blocked by billing; see report 18 §8). |

## 6. CodeRadar before and after

### 6.1 Smells

| Rule / severity | Weave v0.2.5 → `79559e3` | Silk v0.5.5 → `d5ba075` |
|---|---|---|
| god-class | 0 → **1 Critical** (`Document`) | 0 → 0 |
| brain-method Critical / High | 1 / 18 → 1 / 18 (`Scheduler` out; `WeaveWindow` in at High, WMC 83 in `lib.rs`) | 0 / 7 → 0 / **6** (`BinaryDiscovery` out, `RunJob` in, `AgentKernel` out) |
| high-cyclomatic-complexity Critical / High | 35 / 192 → 35 / 195 | 5 / 107 → 5 / 106 |
| long-method High / Medium | 53 / 251 → 53 / 255 | 21 / 170 → 21 / 169 |
| deep-nesting High / Medium | 35 / 161 → 35 / 163 | 6 / 68 → 6 / 67 |
| long-parameter-list High / Medium / Info | 38 / 69 / 122 → 39 / **66** / 128 | 8 / 24 / 47 → 8 / **28** / 50 |
| excessive-returns High / Medium | 11 / 20 → 11 / 20 | 6 / 11 → 6 / 10 |

These are small moves overall. The structural changes show up in the type sums and coupling measures (§7), not in these per-function counts.

### 6.2 Hotspot functions

| Function | v0.2.5: complexity / lines / params | `79559e3` | Verdict |
|---|---|---|---|
| `weave-control server::attach` | 22 / 171 / 8 | `Connection::attach` 3 / 38, `ConnectionWriter::spawn` 9 / 49, `ConnectionReader::spawn` 13 / 79 | Real split |
| `subway block_h_edges` + `block_v_edges` | 3 / 12 each | `block_edges` 5 / 18 / 5 | Clone removed |
| `menu_run` `session` / `panel` / `layout` / `group` / `style` (5–13 each) | separate, each taking the window | **`window_command` 46 / 154 / 4** | Merged (N16) |
| `menu_run::step` | 15 / 44 / 4 | 14 / 68 / 4 | Unchanged |
| `dock.rs CanvasRenderer::surface` | 4 / 114 / 2 | gone (moved into the renderer's parts) | Split |
| `DockHost::arrange_dock` | 13 / 75 / 6 | 13 / 75 / 6 | Unchanged |
| `WeaveWindow::apply_canvas_effects` | — | 15 / 40 / 3 | New, the effect applier |
| `weave_dev::weave_version_range` | — | 1 / 5 | New (N13) |

### 6.3 Clones

| Repo | v0.2.5 / v0.5.5 | After | Notes |
|---|---|---|---|
| Weave | 7 | **5** | Gone: `subway.rs` h/v and `document.rs:814/845`. Left: three intentional C template ↔ C example copies, `pulse.rs:42` ↔ `weave-core node.rs:56`, `edit_buffer.rs:313/336/480`. |
| Silk | 2 | 2 | Test-only (`cfg(test)` loaders, `fake-mcp-server`). |

## 7. Spaghetti analysis

### 7.1 How much GPUI code can reach the whole window

| Snapshot | Functions | Window methods | Take the window | Carrier methods | Their total complexity | Their lines | Share of GPUI complexity | Share of GPUI lines |
|---|---|---|---|---|---|---|---|---|
| `5f0d980` (before Plan 17) | 314 | 314 | 0 | 0 | 1,061 | 7,399 | **67 %** | **79 %** |
| `6cb92fe` (v0.2.5) | 224 | 75 | 69 | 80 | 685 | 4,505 | **37 %** | **45 %** |
| `79559e3` | **86** | 78 | 8 | 0 | 279 | 1,616 | **15 %** | **16 %** |

Per file at `79559e3`:

| File | Window methods | Take the window |
|---|---|---|
| `lib.rs` | 28 | 0 |
| `file.rs` | 20 | 0 |
| `edit_buffer.rs` | 17 | 0 |
| `app_shell.rs` | 7 | 0 |
| `title.rs` | 5 | 0 |
| `dock.rs` | 1 | 1 |
| `menu_run.rs` | 0 | 3 |
| `canvas_pane.rs` | 0 | 2 |
| `menu.rs` | 0 | 2 |

Largest coupled functions: `window_command` (complexity 46), `apply_canvas_effects` (15), `menu_run::step` (14), `minimap_command` (14) and `send_input` (10). The rest are small.

**Caveat:** neither count includes GPUI listener closures (`cx.listener(|this, ..|)`), which always receive the whole window. There are about 45 of them (`dock.rs` 12 plus 13 entity updates, `canvas_pane.rs` 8, `lib.rs` 5 plus 4), and the number is the same in both snapshots, so the comparison is fair. Most closure bodies are now one-line hand-offs to a controller.

### 7.2 Largest types, summed across files

**Weave:**

| Type | v0.2.5: methods / total complexity / lines | `79559e3` | Note |
|---|---|---|---|
| `Engine` | 131 / 140 / 387 | 131 / 140 / 401 | facade, unchanged |
| `WeaveWindow` | 75 / 190 / 1,140 (5 files) | **78 / 210 / 1,288** (6 files) | grew: the effect appliers |
| `CanvasView<C>` | 69 / 155 / 797 | 69 / 155 / 797 | |
| `Document` | 65 / 185 / 937 | 65 / 185 / 927 | now flagged a Critical god class (§4.3) |
| `CanvasRenderer` | 60 / 186 / 1,880 (carrier) | 56 / 174 / 1,728 (narrow) | |
| `DockHost` | 55 / 130 / 749 | 50 / 121 / 820 | |
| `Scheduler` | 43 / **196** / 896 | **15 / 21 / 116** | split |
| `Evaluator` / `Effects` / `GraphRunner` | — | 21 / 86, 17 / 72, 4 / 17 | new, each owns its state |
| `InspectorPanel` | 38 / 151 / 1,066 | 38 / 151 / 1,066 | |

**Silk:**

| Type | v0.5.5 | `d5ba075` |
|---|---|---|
| `AgentKernel` | 48 / 134 / 686 | **38 / 77 / 374** |
| `SidecarSupervisor` | 38 / 110 / 580 | **20 / 53 / 291** |
| `SlotTable` | — | 17 / 39 / 159 |
| `RunJob` | — | 5 / 24 / 219 (brain method, N20) |
| `AgentLoop` | 25 / 71 / 436 | 26 / 72 / 431 |
| `ModelCaller` | 15 / 51 (carrier) | 16 / 52 (seven narrow borrows) |
| `SilkRuntime` | 27 / 90 / 637 | 27 / 90 / 637 (the largest Silk type by complexity) |

### 7.3 Hubs and cycles

- **Weave hubs:** unchanged since v0.2.5 (`call_with`, `Reduction.compute`, `emit_project`, `analyze`, `Document.apply`, `drive_graph`, `RangeND.build`).
- **Silk hubs:** one, `web.rs::extract_document`.
- **Cycles:** no file-level call cycles and no file pairs calling each other both ways in either repo. This was confirmed both by `cr_spaghetti.py` and by the committed `spaghetti.py`, whose cycle check does work.

## 8. Plan 17 gates

| Gate | v0.2.5 / v0.5.5 | Now |
|---|---|---|
| Functions that can reach the whole window ≤ 75 (the measure report 18 proposed) | 224 | **86**: not met, but 11 over and falling, and only 15 % of GPUI complexity |
| `WeaveWindow` ≤ 75 methods | 75 (met on paper) | **78: not met** |
| `Engine` ≤ 65 methods | 131 | 131: not met (AM-19 option a) |
| No god classes | 0 per file | **1 Critical (`Document`): not met**; the committed gate wrongly reports 0 |
| No brain methods in `engine/` | `Scheduler` | **Met** |
| `OnnxSidecarManager` ≤ 18 / supervisor split | met | **Met**; the supervisor is now 20 methods |
| No file-level call cycles | met | **Met** (both repos) |
| Clones: Silk ≤ 3, Weave only intentional | Silk met; Weave 7 | Silk met; Weave **5**, 2 not intentional |
| AM-31: commit the scripts | not done | **Done**, with a defective god-class filter (N15) |
| R4: tags only on green CI | Silk met; Weave blocked | **No CI at all**: unpushed (N22) |

## 9. Tests run on the snapshots

All runs were on the scratch snapshots, each with its own temporary target directory (deleted afterwards).

| Run | Result |
|---|---|
| Weave: `weave-control`, `weave-core`, `weave-view`, `weave-dev` | **472 passed, 0 failed** |
| Weave: `weave-gpui --test shell` (includes the N11 test) | **83 passed, 0 failed** |
| Weave: the rest of the workspace (`weave-provider`, `weave-host`, `weave-plugin`, `weave-silk`, `weave-lint*`, `weave-numpy`, `weave-array`, `weave-stdlib`, the plugins, `sdk/rust`, and the GPUI suites `app_shell`, `remote`, `silk_shell`, `silk_app_shell`, `theme`, plus `shell` again) | **357 passed, 0 failed**, 4 ignored (75 test binaries) |
| Silk: `silk-okf`, `silk-tools`, `silk-sandbox`, `silk-core`, `silk-models`, `silk-nodes` | **1,176 passed, 0 failed**, 15 ignored (43 test binaries) |
| Silk: the rest of the workspace (`silk-acp`, `silk-cli`, `silk-gpui`, `silk-ledger`, `silk-mcp`, `silk-onnx-serve`, `silk-runtime`, `silk-wire`, `xtask`) | **393 passed, 1 failed**, 15 ignored (41 test binaries) |

**Totals:**
- **Weave: 912 passed, 0 failed** (the whole workspace).
- **Silk: 1,569 passed, 1 failed** (the whole workspace).

**The one Silk failure is a timing flake, not a regression:**
- **Test:** `silk-runtime tests/onnx.rs::a_host_that_dies_on_its_way_up_fails_fast`.
- **Error:** "a crash must not wait for the bound: 5.29 s", against a limit of 5 s.
- **Reruns:** the test alone passed 5 out of 5 times (about 2.3 s each), and the whole `onnx` suite passed 3 out of 3 times (16 of 16). The suite needs the `silk-onnx-serve` binary built first, so `cargo test -p silk-runtime` on its own reports 8 false failures.
- **Why it is not this diff:** the diff does not touch the test, and `wait_health` checks for an exited host the same way v0.5.5 did. Under the load of a full workspace run, each `/health` attempt against the dead port takes about 2 s on Windows (a refused loopback connection is retried), so the exit can be noticed one attempt late.
- **Fix:** either check `try_wait` again after a failed `/health` attempt, before sleeping, or give the test more headroom than one Windows connection retry.

Other results:
- The two `compile_m7` load-back tests (N13) pass now; they failed in report 18.
- `tcp_enforces_per_line_max_bytes_and_invalid_utf8` (N14) passed in both full runs, the setting where it failed once in report 18. This does not rule out the race in §4.1, which needs the writer to finish before the drain.
- These are local Windows runs only. There is still no CI run on Linux or macOS (N22).

## 10. Suggested order

1. **Fix the gate before trusting it (N15).** Read `rule_id` / `entity_id`, add a self-test, and re-run it. It will report `Document`.
2. **Close the N14 race:** `SocketWriter::drop` should only shut the write side.
3. **Split `window_command` by command family (N16).** Style and panel/layout handlers move to the types that own their state. This brings window-reaching functions to about 75 and `WeaveWindow` back under its limit, and removes the second most complex function in Weave.
4. **Move the WL305 check into `weave_provider::conform` (N17)**, so `weave-conform` and `weave-dev conform` agree.
5. **Release properly (N22):**
   - bump Silk to 0.5.6 and Weave to 0.2.6;
   - push, and get CI green (Weave billing);
   - tag;
   - repin Weave to the new Silk tag so the Silk fixes ship.
6. **Next structural targets:**
   - `Document` (history vs edit operations);
   - `RunJob::deliver_detached` (N20);
   - `MenuParts<'a>` for the 6–7-parameter menu handlers (N21);
   - the two remaining clones.
7. **Nits:**
   - N18 (an early return drops effects) and N19 (document the effect order);
   - the timing headroom of `a_host_that_dies_on_its_way_up_fails_fast` (§9).

## Appendix: scratch artefacts

All under `C:\Users\Main\AppData\Local\Temp\claude\05071bd3347af081\c9ff900b-3fdf-461a-99f8-ed686a0e0fa5\scratchpad\r7\`:

- **Snapshots:**
  - `weave\` — Weave `79559e3`
  - `silk\` — Silk `d5ba075`
- **Diffs against report 18's refs:** `weave.diff`, `silk.diff`
- **CodeRadar output, in `cr\`:**
  - `smells-*.json`, `clones-*.json`, `fns-*.json`
  - summaries: `*-smells.txt`, `spag-*.txt`
- **Script:** `win_weight.py` (window coupling weighted by complexity and lines)
- **Test logs:** `weave-test.log`, `weave-test2.log`, `silk-test.log`, `silk-test2.log`

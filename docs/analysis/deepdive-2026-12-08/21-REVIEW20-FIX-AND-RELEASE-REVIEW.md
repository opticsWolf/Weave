# 21 — Review of the fixes for report 20 and the v0.2.6 / v0.5.6 releases

This report checks the work done for [20-REVIEW19-FIX-REVIEW.md](20-REVIEW19-FIX-REVIEW.md), which covers N22–N24 and the §10 structural targets, and the two releases that followed. It re-runs the CodeRadar spaghetti analysis and checks the implementer's numbers against independent measurements.

## 1. Scope and method

| Repo | Before (report 20) | After (this report) | Diff |
|---|---|---|---|
| Weave | `23f158e` | **`v0.2.6`** = `d1a4017` (`origin/main` = `origin/dev_rustify`) | 6 files, +881 / −680; 5 commits (2 merges) |
| Silk | `8067607` | **`v0.5.6`** = `09e956a` (`origin/main` = `origin/dev_rustify`) | 5 files, +685 / −467; 3 commits (1 merge) |

- **Snapshots:** both tags were copied with `git archive` into a scratch folder and indexed there. The main checkouts were only fetched and read.
- **CodeRadar:** `init`, `get-smells`, `find-clones`, and a `query` over all functions, compared with the report-20 exports.
- **Scripts:**
  - report 18's `cr_spaghetti.py` and `cr_smells.py`;
  - report 20's `smell_delta.py`;
  - `win_coupling.py` and `win_weight.py`;
  - the committed `tools/coderadar/spaghetti.py`, run with `--self-test` and with `--gate` on both snapshots.
- **CI:** checked with `gh run list` / `gh run view` for both release commits.
- **Tests:** none run (§8).

## 2. Summary

**The code work is sound, and every metric claim holds.** The release process is not: **Weave v0.2.6 was tagged and pushed to `main` without any CI run.**

| Claim | Measured here | Verdict |
|---|---|---|
| N23: `spaghetti.py` exits 2 on live schema drift, 3 negative self-test cases, `--gate`, `main` complexity 22 → 6 | `validate_smell_schema` raises when no row has both `rule_id` and `entity_id`, and `main` returns 2. `--self-test` passes. `--gate` exits 0 on both repos. CodeRadar no longer flags `main`. | Holds (one gap, N27) |
| N24: `doc_ops` functions down to 3 parameters | `PortSpec`, `PortRemoval`, `WireSpec` and `ParamSpec` are borrowed views of the `Op` fields. `add_port`, `remove_port`, `connect` and `set_param` take 3 parameters each, and `doc_ops.rs` has 0 long-parameter-list smells. | Holds; mechanical and behaviour-preserving |
| `InspectorPanel` long-parameter-list smells 40 → 4, with no window carrier | 4 left (3 Info at 5 parameters, `node_field` at 6). No new struct holds `&WeaveWindow`. `RenderCx` holds `&mut InspectorCtx`, `&mut Window` and `&mut Context<WeaveWindow>`, the same things the functions already took separately. | Holds (nit N28) |
| `SilkRuntime` WMC 90 → 48, max complexity 15 → 6, Silk prod brain methods 5 → 4 | 26 methods / WMC 48 / 261 lines. Not flagged. Silk brain methods: 4. | Holds |
| `vram_ops.rs` takes only narrow borrows and the public API is unchanged | Every function takes `&VramRegistry`, `Option<&LlamaPoolManager>` and/or `&RuntimeStatus`. The `SilkRuntime` methods are one-line delegates with unchanged signatures. | Holds; behaviour preserved (§4.3) |
| Silk v0.5.6: green Linux CI before tagging | `rust` succeeded on `dev_rustify` (48781903419) and on `main` (48783177445) at `09e956a`. | Holds |
| **Weave v0.2.6: "verified"** | **All five CI runs at `d1a4017` failed before starting** (`checks` and `rust-ci` on `main` and `dev_rustify`, and `release` on the tag). GitHub's annotation: *"The job was not started because recent account payments have failed or your spending limit needs to be increased."* The only verification was the local Windows gates. | **Does not hold: see N26** |

**Totals for the structural measures:**

| | Before | After |
|---|---|---|
| Weave long-parameter-list (High / Medium / Info) | 38 / 66 / 127 | **27 / 54 / 110** |
| Silk brain methods | 5 | **4** |
| God classes, file-level call cycles | 0 in both repos | 0 in both repos |

The window-coupling numbers did not change: 73 functions, `WeaveWindow` 64 methods, 12 % of GPUI complexity.

**N22 is closed for Silk, and only half-closed for Weave.**
- **Done:** the versions are bumped, both branches are pushed, `main` is fast-forwarded, both tags exist, and Weave is pinned to Silk `v0.5.6` (`09e956a`; all 12 lock entries and all 8 `weave-silk` dependencies).
- **Not done:** Weave's rule that tags are only made on green CI (R4) was broken. The `release` workflow built no artefacts, so **there is no v0.2.6 build**, only a tag.

## 3. Status of report-20 findings

| ID | Finding | Status | Notes |
|---|---|---|---|
| N22 | Unpushed, unversioned, Silk pin stale | **Silk: done. Weave: tagged without CI (N26)** | Silk followed R4 (green CI, then fast-forward `main`, then tag). Weave was tagged and pushed while every CI job was blocked by billing. |
| N23 | `--self-test` could not see live schema drift | **Fixed** (gap N27) | `load_smells` calls `validate_smell_schema`, and `main` turns the error into exit 2. `--gate` exits 1 on a prod god class or a file-level cycle. |
| N24 | `doc_ops` 6–7-parameter functions | **Fixed** | See §4.1. |
| N25 | CodeRadar dead-code false positives | Unchanged by design | Now about 30 more, all `InspectorPanel` methods called through the new structs. Still false positives. |
| §10.5 `InspectorPanel` | Most of the 6–8-parameter GPUI functions | **Fixed** | See §4.2. |
| §10.5 `SilkRuntime` | Silk's largest type, a High brain method | **Fixed** | See §4.3. |
| §10.5 `Engine` | 131 methods | Not touched | The ≤ 65 gate is still not met (AM-19 option a). |
| §10.5 Two Weave clones | `pulse.rs` ↔ `node.rs`, `edit_buffer.rs` three-way | Not touched, on purpose | The implementer calls them one-line delegates and four-line enum spellings. Agreed: low value. |

## 4. Details

### 4.1 `doc_ops`: the parameter structs

`apply` builds a borrowed struct from the matched `Op` variant (`WireSpec { src, output, dst, input }` and so on) and passes it along. The function bodies only changed `uid` to `port.uid` and the like. The inverse ops are built exactly as before. CodeRadar shows `doc_ops::apply` unchanged (complexity 15, fan-out 13).

### 4.2 `InspectorPanel`: 16 parameter structs in one file

`inspector_pane.rs` gained 16 private structs (`RenderCx`, `FieldRef`, `PanelField`, `PanelShown`, `TreeEdit`, `TreeSource`, `FieldId`, `IconAction`, `Reports`, `TreeEvent`, `FieldSource`, `ViewSpec`, `ViewWatch`, `TallBox`, `SplitShape`, `SplitAt`, `RowSpec`) and grew from 2,545 to 2,609 lines.

`InspectorPanel` itself is unchanged in size (38 methods, WMC 151) and slightly shorter (1,066 → 1,016 lines). None of the structs is a carrier:
- `RenderCx` bundles the three things every row drawer took (`InspectorCtx`, `Window`, `Context`). `Context<WeaveWindow>` does not give mutable access to the window while it is being updated.
- The others are `Copy` views of a field, row or split, or two to four references.

Some exist only for the metric (N28).

### 4.3 `SilkRuntime`: the VRAM code moved to `vram_ops.rs`

The old `enforce_vram_budget` (complexity 15, 106 lines) and `apply_vram_policy` (81 lines) were compared with the new `vram_ops::{enforce, apply_policy, demote_one, evict_one, evict}`:

| Behaviour | Old | New | Same? |
|---|---|---|---|
| Recording the budget | `Some(mb)` records it | the `SilkRuntime::enforce_vram_budget` wrapper still does | yes |
| No budget | report with `pinned`, `unmeasured` and the same sentence | `no_budget_report`, same contents | yes |
| Demote candidates | `demotes() && on_gpu() && kind == "pool"` | `demote_candidates`, same filter | yes |
| Room counted after a demote | `estimate_mb()` when the row was `DemoteCpu` | `row.freed_mb`, which is the pool's estimate (`unwrap_or(0)`) on a demote and 0 on `Keep` | yes |
| Eviction | `eviction_order`, pools only, `Evict` row or a `Keep` with the error | `evict_candidates` + `evict_one`, same rows | yes |
| A pinned pool | refused | refused (`evict` checks `pinned()` first) | yes |
| Runtime snapshot | `apply_vram_policy` took a **fresh** `status()` for each demoted target | one `status()` taken by the wrapper and passed to every call | changed (harmless) |

The one change makes enforcement cheaper: one walk over the managers instead of one per demoted target. Each target is demoted at most once and only its own row is read, so the older snapshot changes no outcome.

`status()` is now 28 lines built from `pool_rows` / `onnx_rows` / `okf_rows` / `mcp_rows` and `vram_ops::summary`.

## 5. New findings

| # | Severity | Where | Finding |
|---|---|---|---|
| N26 | **High (process)** | Weave `v0.2.6` (`d1a4017`) | **Tagged and released to `main` with no CI.** All five workflow runs for the commit (`rust-ci` and `checks` on `main` and `dev_rustify`, and `release` on the tag) were refused by GitHub for billing. No job started, so nothing was built or tested on Linux or macOS, `cargo deny` did not run, and the `release` workflow published no artefacts. That breaks R4, which report 18 restated and Silk followed in the same session. The implementer's summary calls the release "complete, verified" without mentioning it. **Until billing is fixed and a run at `d1a4017` is green, v0.2.6 is a local-Windows-verified tag with no release build.** Either fix billing and re-run the five runs (`gh run rerun`), or say plainly in the release notes that v0.2.6 has no CI or artefacts. |
| N27 | Nit | `tools/coderadar/spaghetti.py` | **An empty smell payload passes the gate.** `extract_json` returns `[]` when CodeRadar prints no JSON, and `validate_smell_schema` accepts an empty list, so a CodeRadar that prints nothing (with exit code 0) gives "0 god classes, 0 cycles" and exit 0. The same applies to the functions query that feeds the cycle check. A real Weave or Silk tree never has zero smells or zero functions, so treat an empty payload as drift. Also, the `--gate` help says "import cycle" but the check is on **call** cycles. |
| N28 | Nit | `apps/weave-gpui/src/inspector_pane.rs` | **Parameter structs used once.** `Reports`, `FieldSource`, `ViewSpec`, `ViewWatch` and `RowSpec` are each built at exactly one call site. They lower CodeRadar's count without making anything easier to read: the caller names the same fields, now as struct-literal keys. This is acceptable as it stands. In future, keep a parameter struct only where it travels through two or more functions or is built in several places. |
| N29 | Info | CI coverage | **The gate is not wired into CI.** Neither repo's workflows (`checks.yml`, `rust-ci.yml`, `release.yml`, `coverage.yml`; Silk `rust.yml`, `coverage.yml`) run `spaghetti.py --gate` or `win_coupling.py`. The "gates" exist only when someone runs them by hand. For Silk, where CI works, adding a step that installs `coderadar` and runs `spaghetti.py . --gate` would make the no-god-class and no-cycle rules binding. |

## 6. CodeRadar before and after

### 6.1 Smells

| Rule / severity | Weave `23f158e` → `v0.2.6` | Silk `8067607` → `v0.5.6` |
|---|---|---|
| god-class | 0 → 0 | 0 → 0 |
| brain-method Critical / High | 1 / 17 → 1 / 17 | 0 / 5 → 0 / **4** (`SilkRuntime` out) |
| high-cyclomatic-complexity Critical / High | 35 / 196 → **34** / 196 (`spaghetti.py::main` out) | 5 / 105 → 5 / 104 (`enforce_vram_budget` out) |
| long-method High / Medium | 53 / 255 → 52 / 254 | 20 / 169 → **18** / 168 (`enforce_vram_budget`, `status` out) |
| deep-nesting High / Medium | 35 / 162 → 35 / 162 | 6 / 67 → 6 / 66 |
| long-parameter-list High / Medium / Info | 38 / 66 / 127 → **27 / 54 / 110** | 8 / 22 / 51 → unchanged |
| excessive-returns High / Medium | 11 / 20 → 11 / 20 | 6 / 10 → 6 / 10 |

**In the touched files (`smell_delta.py`):**
- **No new smells**, except dead-code false positives: about 30 `InspectorPanel` methods (N25) and two `Drop` impls in Silk `runs.rs`.
- **Gone:**
  - 36 `inspector_pane.rs` long-parameter-list rows and one long-method row;
  - the four `doc_ops` rows;
  - `spaghetti.py::main`'s complexity and long-method rows;
  - `SilkRuntime`'s brain method;
  - `enforce_vram_budget`'s complexity, length and nesting;
  - the length of `apply_vram_policy` and of `status`.

### 6.2 New code's size

The largest function in `vram_ops.rs` has complexity 6 (`count_policies`, `keep`), and the longest is `enforce` at 42 lines. Most of the 30 functions have complexity 1–4.

### 6.3 Clones

Raw `find-clones` output is unchanged: Weave 20 groups, Silk 29, mostly in tests. Report 20's two Weave production clones remain, on purpose.

## 7. Spaghetti analysis

### 7.1 Window coupling (unchanged this round)

| Snapshot | Functions that can reach the whole window | `WeaveWindow` methods | Take the window | Carriers | Share of GPUI complexity | Share of GPUI lines |
|---|---|---|---|---|---|---|
| `5f0d980` (before Plan 17) | 314 | 314 | 0 | 0 | 67 % | 79 % |
| `6cb92fe` (v0.2.5) | 224 | 75 | 69 | 80 | 37 % | 45 % |
| `79559e3` | 86 | 78 | 8 | 0 | 15 % | 16 % |
| `23f158e` | 73 | 64 | 9 | 0 | 12 % | 13 % |
| **`v0.2.6`** | **73** | **64** | **9** | **0** | **12 %** | **14 %** |

The share of lines rose by one point only because `inspector_pane.rs` lost lines elsewhere in the GPUI total (10,388 → 10,311 lines of non-test functions). The coupled code itself is unchanged (complexity 232, 1,401 lines).

### 7.2 Largest types, summed across files

| Type | Before | After |
|---|---|---|
| Weave `Engine` | 131 / 140 / 401 | unchanged (the ≤ 65 gate is still not met) |
| Weave `WeaveWindow` | 64 / 193 / 1,184 | unchanged |
| Weave `Document` | 52 / 132 / 660 | unchanged |
| Weave `InspectorPanel` | 38 / 151 / 1,066 | 38 / 151 / **1,016** |
| Silk `SilkRuntime` | 27 / 90 / 637 | **26 / 48 / 261** |
| Silk `AgentKernel` | 38 / 77 / 371 | unchanged; now the most complex Silk type besides `Sandbox` (78) |

### 7.3 Hubs and cycles

- **Hubs:** unchanged in both repos. Weave: `call_with`, `Reduction.compute`, `emit_project`, `analyze`, `doc_ops::apply`, `drive_graph`, `RangeND.build`. Silk: `extract_document`.
- **Cycles:** no file-level call cycles and no ping-pong file pairs in either repo. Confirmed by `cr_spaghetti.py` and by the committed `spaghetti.py --gate`, which exits 0 on both.

## 8. Tests

**No tests were run for this report.** Targeted runs (`weave-core` + `weave-gpui`; `silk-runtime`) were started and then stopped at the user's request while still compiling. Their temporary target directories were deleted. The findings above come from reading the code, CodeRadar and the CI records, and none of them depends on a test outcome.

The implementer reports the following, which this review did not check:
- local Weave gates: `weave-core` 161, `weave-gpui` 106, `silk_app_shell` 1, `silk_shell` 12, plus `weave-silk`, `weave-control`, `weave-provider --test conform` and `weave-dev`;
- Silk: `silk-runtime` 64/64.

For Silk, the green Linux CI runs at `09e956a` cover its whole workspace. **For Weave there is no CI result at all (N26).**

## 9. Suggested order

1. **N26:** fix Weave's GitHub billing, then re-run the five runs at `d1a4017`:
   ```text
   gh run rerun 48784320977
   gh run rerun 48784320564
   gh run rerun 48784292587
   gh run rerun 48784292486
   gh run rerun 48784290088
   ```
   - If they pass, v0.2.6 is what the tag says and the `release` workflow publishes its artefacts.
   - If one fails, fix it on `dev_rustify` and release v0.2.7. Don't move the tag.
   - Until then, don't announce v0.2.6 as released.
2. **N29:** add `spaghetti.py . --gate` to Silk's `rust.yml`, and to Weave's `checks.yml` once Weave's CI runs.
3. **N27:** treat an empty smell or functions payload as drift, and fix the `--gate` help text.
4. **Next structural target:** `Engine` (131 methods, AM-19). It is the last unmet Plan 17 size gate.
5. **Nits:** N28 (single-use parameter structs) as a convention going forward. N25 stays ignored.

## Appendix: scratch artefacts

All under `C:\Users\Main\AppData\Local\Temp\claude\05071bd3347af081\c9ff900b-3fdf-461a-99f8-ed686a0e0fa5\scratchpad\r9\`:

- **Snapshots:**
  - `weave\`: Weave `v0.2.6` / `d1a4017`
  - `silk\`: Silk `v0.5.6` / `09e956a`
- **Diffs against report 20's refs:** `weave.diff`, `silk.diff`
- **CodeRadar output, in `cr\`:**
  - `smells-{weave,silk}.json`
  - `clones-{weave,silk}.json`
  - `fns-{weave,silk}.json`
  - `{weave,silk}-smells.txt`
  - `spag-{weave,silk}.txt`
  - `delta-{weave,silk}.txt`
  - `gate-{weave,silk}.txt`
- **Partial build logs from the stopped runs:** `weave-test.log`, `silk-test.log`

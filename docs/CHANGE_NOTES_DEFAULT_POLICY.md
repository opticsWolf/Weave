# Change Notes: Contract-Level `default_policy` (Option C)

**Date:** 2026-07-18
**Scope:** `weave/widgetcore/core.py`, `weave/widgetcore/binding_policy.py`, `weave/panel/mirror_contracts.py`, button widgets, `weave_lint` WVW402, guidelines, rulebook
**Supersedes:** the resolution-order portions of `CHANGE_NOTES_POLICY_RESOLUTION.md` and findings F1–F3 of `docs/archive/RULES_FINDINGS_POLICY_RESOLUTION.md`

---

## Why

The earlier policy-resolution fix (data roles before `action_signal`) over-rotated: `_TRANSIENT_ROLES` (DISPLAY) plus the data roles (INTERNAL, BIDIRECTIONAL, INPUT, OUTPUT) cover **all five** `PortRole` members, and `register_widget` substituted the contract's `default_role` (or OUTPUT) *before* policy resolution. The `action_signal → ACTION` branch was therefore **unreachable** — no widget could ever auto-resolve to `ACTION`. Buttons registered without an explicit `policy=` silently got `DEFAULT`, re-exposing the exact hazard ACTION exists to prevent (label changes treated as graph edits → worker cancellation, feedback storms).

Root cause: `PortRole` was doing two jobs — graph topology (INTERNAL = not a port) *and* binding policy — and `action_signal` was doing two jobs — mirror click-forwarding *and* policy inference. For buttons the correct pair (role INTERNAL + policy ACTION) was unreachable without an explicit `policy=`.

## What Changed

### 1. `MirrorContract.default_policy` (new field)

`weave/panel/mirror_contracts.py`: `default_policy: Optional[BindingPolicy] = None`. The contract author states policy intent directly. `action_signal` no longer influences policy at all — it is purely the mirror click-forwarding hook (§20.4).

Built-in contracts for `QPushButton` and `QToolButton`, plus `SyncButton` and `SyncToolButton` `__mirror__`, now declare `default_policy=ACTION`.

### 2. Resolution order (`weave/widgetcore/core.py`)

`_default_policy_for_role()` replaced by `_resolve_default_policy(caller_role, role, contract)`:

1. **Explicit `policy=`** (handled in `register_widget`) — highest precedence.
2. **Caller-supplied `role=`** — `DISPLAY` → `TRANSIENT`, everything else → `DEFAULT`. An explicit role is a statement of intent; the contract's fallback policy never overrides it. (This preserves the ToolTreeWidget fix: `role=PortRole.INTERNAL` → `DEFAULT`.)
3. **Contract's `default_policy`** — e.g. `ACTION` for buttons registered with neither `role=` nor `policy=`. The contract's `default_role` still supplies topology (INTERNAL → not a graph port) independently.
4. **Fallback** — the contract-defaulted role mapped as in step 2.

The dead `action_signal → ACTION` branch is deleted.

### 3. Stale docs fixed (F1–F3)

`binding_policy.py` module docstring, ACTION preset description, and the ACTION comment now describe the actual order above (they previously documented the pre-fix buggy order).

### 4. Linter WVW402 rewritten

- Old: warned when a button-like widget lacked `action_signal` / `default_role='action'` — advice that **crashed** at runtime (`PortRole` has no ACTION member; `PortRole["ACTION"]` → `ValueError` in `register_widget`).
- New: warns when a widget subclassing a Qt button base lacks `default_policy` in its `__mirror__`. `action_signal` no longer classifies a widget as an action surface for this rule (composites like `ToolTreeWidget` carry it for mirror forwarding), so the heuristic was split into `_is_button_widget` (WVW402) vs `_is_action_widget` (WVW401/403).

### 5. Guidelines & rulebook

- §5.2: new 4-step resolution order + corrected examples (the old "no role → ACTION via action_signal" example was false: QPushButton's `default_role="internal"` made it resolve to DEFAULT).
- §13.1: register `SyncButton` **without** `role=` — the contract supplies INTERNAL + ACTION. Passing `role=` demotes a button to DEFAULT.
- §13.3 template: contract now shows `default_role="internal"` + `default_policy=ACTION`.
- §19 footnote and `WEAVE_LINTER_RULEBOOK.md` (WVW402 sections, resolution order, known limitations) updated to match.

### 6. Library nodes aligned

`countdown_timer.py` and `file_keyword_search.py` dropped `role=PortRole.INTERNAL` on their buttons so the contract's INTERNAL + ACTION applies. (`countdown_timer` previously had DEFAULT-policy SyncButtons whose `set_label("Pause")` rode the eval path.) All other button registrations pass an explicit `role=` and/or `policy=` and are behaviorally unchanged.

## Behavior Changes

| Case | Before | After |
|---|---|---|
| `register_widget("go", QPushButton())` — no role, no policy | `DEFAULT` (label persisted, eval-triggering) | `ACTION` |
| `register_widget("go", btn, role=INTERNAL)` | `DEFAULT` | `DEFAULT` (unchanged) |
| `register_widget("t", tree, role=INTERNAL)` (ToolTreeWidget) | `DEFAULT` | `DEFAULT` (unchanged) |
| Contract `default_role="display"`, no caller role | `TRANSIENT` | `TRANSIENT` (unchanged) |
| Explicit `policy=` | wins | wins (unchanged) |

## Verification

- New regression suite `tests/test_policy_resolution.py` (8 tests) covers all four resolution steps, the ToolTreeWidget case, and the invalid-role error.
- Full test sweep passes (153 tests): silk, widget-interaction, undo-fence, imports, headless, dataflow, bulk-restore, weave_lint, discovery, engine graph/serializer, scheduler, styles, trace-following.
- Widget linter strict: WVW402 fires on no in-repo widgets; no new errors or warnings versus the pre-change baseline.

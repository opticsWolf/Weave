# Linter Change Notes

**Date:** 2026-07-18  
**Scope:** `weave_lint/` — Weave widget and node linter  
**Version:** Updated to reflect policy resolution order fix

---

## Changes Made

### File: `weave_lint/widget/fixers.py`

**Rule WVW402 description updated** (both repos: `Weave_backup_tests/weave` and `weave`)

**Before:**
```python
"WVW402": "ACTION policy is contract-driven: it is forced when __mirror__ "
          "declares action_signal (or you set default_role='action'). A "
          "button whose contract does neither resolves to DEFAULT policy, "
          "and a click can be misread as a value write that cancels a "
          "running worker.",
```

**After:**
```python
"WVW402": "ACTION policy is contract-driven: it is forced when __mirror__ "
          "declares action_signal AND the widget is not registered with a "
          "data role (INTERNAL, BIDIRECTIONAL, INPUT, OUTPUT). Data roles "
          "take precedence over action_signal — they force DEFAULT policy "
          "because these widgets carry graph state. A button whose contract "
          "does neither resolves to DEFAULT policy, and a click can be "
          "misread as a value write that cancels a running worker.",
```

**Rationale:** The old description implied `action_signal` always forces `ACTION`, which is no longer true after the policy resolution fix. Data roles now take precedence. The updated description makes this exception explicit in the linter output itself.

---

### File: `weave_lint/widget/rules.py`

**WVW402 rule docstring updated** (both repos)

**Added comment:**
```python
# ACTION is contract-driven (action_signal) or explicit default_role.
# Note: at runtime, the node's PortRole argument to register_widget()
# can override this — data roles (INTERNAL, BIDIRECTIONAL, INPUT,
# OUTPUT) force DEFAULT regardless of action_signal. The linter
# cannot see the registration; it only checks the contract.
```

**Rationale:** The linter only analyzes the widget's `__mirror__` contract statically — it cannot see the node's `register_widget()` call or the `PortRole` passed there. This comment documents that limitation so rule authors understand why WVW402 may fire on a widget that is actually correct at runtime (because it's registered with a data role).

---

## Known Limitations

### WVW402 Cannot See Registration Role

The linter rule WVW402 checks the widget's `__mirror__` contract in isolation. It **cannot** see:

1. Which node registers the widget
2. What `PortRole` is passed to `register_widget()`
3. What explicit `policy=` argument is used

This means:

- A composite widget with `action_signal` in its contract **and** registered as `PortRole.INTERNAL` will resolve to `DEFAULT` at runtime (correct), but the linter will not flag it because it sees `action_signal` and assumes the widget is an action widget.
- Conversely, a button registered without a data role but with `action_signal` will resolve to `ACTION` at runtime (correct), and the linter will not flag it (also correct).
- A button registered without a data role and **without** `action_signal` **will** be flagged by the linter (correct — it should have `action_signal`).

The linter correctly warns about the **contract** but cannot verify the **registration**. This is a fundamental limitation of static analysis across the node-widget boundary.

**Workaround:** Developers should use the `WEAVE_LINTER_RULEBOOK.md` to understand the full resolution order and manually verify that composite widgets with `action_signal` are registered with a data role when they need `DEFAULT` policy.

---

## Verification

| Check | Result |
|---|---|
| Widget linter on silk | 0 errors, 0 warnings (51 files) |
| Node linter on silk | 0 errors, 5 warnings (pre-existing), 18 info (51 files) |
| Silk tests | 71 passed |
| Syntax check (fixers.py) | Clean (was broken — missing comma after WVW402 edit) |

---

## Files Changed

| File | Change |
|---|---|
| `weave_lint/widget/fixers.py` | WVW402 description updated (both repos) |
| `weave_lint/widget/rules.py` | WVW402 docstring updated with limitation note (both repos) |
| `WEAVE_LINTER_RULEBOOK.md` | **New** — complete rulebook documenting all WVWxxx rules |

---

*End of Linter Change Notes.*

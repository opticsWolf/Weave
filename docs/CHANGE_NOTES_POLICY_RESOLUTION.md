# Change Notes: Policy Resolution Order Fix

**Date:** 2026-07-18  
**Author:** AI Assistant  
**Scope:** Weave_Custom_Node_Implementation_Guidelines - v6.md  
**Severity:** Critical — fixes silent data loss on graph save/load

---

## Summary

The policy resolution order in §5.2 was **incorrectly documented and implemented**. The contract-driven `action_signal` check came **before** the role-based check, which caused composite widgets like `ToolTreeWidget` (registered as `PortRole.INTERNAL` but carrying `action_signal="tool_focused"` for panel mirroring) to resolve to `ACTION` policy instead of `DEFAULT`. This silently broke persistence, restoration, and evaluation triggering for all such widgets.

---

## Changes Made

### §4.1 — Port Roles Table

**Before:**
| `INTERNAL` | **No** | Yes | **Yes** (auto-gathered) | `DEFAULT` or `ACTION` |

**After:**
| `INTERNAL` | **No** | Yes | **Yes** (auto-gathered) | `DEFAULT` |

**Rationale:** INTERNAL widgets now **always** resolve to `DEFAULT` regardless of contract `action_signal`. The old "or ACTION" was misleading — it implied a choice that no longer exists.

---

### §5.2 — Policy Resolution Order

**Before (WRONG):**
1. Explicit `policy=` argument (highest precedence).
2. **Contract-driven:** If the widget's `MirrorContract` declares an `action_signal`, force `ACTION`.
3. **Role-based:** `DISPLAY` → `TRANSIENT`; everything else → `DEFAULT`.

**After (CORRECT):**
1. Explicit `policy=` argument (highest precedence).
2. **Role-based:** `DISPLAY` → `TRANSIENT`.
3. **Data roles** (INTERNAL, BIDIRECTIONAL, INPUT, OUTPUT) → `DEFAULT`.
   These roles explicitly identify the widget as graph state, so the
   contract's `action_signal` (used for panel mirroring) must not override
   the role-based policy.
4. **Contract-driven:** If the widget's `MirrorContract` declares an
   `action_signal` and no explicit data role was given → `ACTION`.
   Buttons and other action widgets must never propagate label changes as
   graph edits — doing so cancels in-flight workers on
   `ThreadedManualNode` and creates feedback storms.
5. **Fallback:** Everything else → `DEFAULT`.

**Rationale:** This fixes the precedence inversion. Data roles now take precedence over `action_signal`, preventing composite widgets from being misclassified as action widgets.

---

### §5.2 — Code Examples

**Before:**
```python
# Auto-resolved to ACTION because QPushButton's MirrorContract has action_signal="clicked"
self._widget_core.register_widget("go", self._btn, role=PortRole.INTERNAL, add_to_layout=False)
```

**After:**
```python
# Auto-resolved to DEFAULT because PortRole.INTERNAL is a data role
# (the contract's action_signal is ignored for data roles)
self._widget_core.register_widget("go", self._btn, role=PortRole.INTERNAL, add_to_layout=False)

# Auto-resolved to ACTION because no data role was given,
# and QPushButton's MirrorContract has action_signal="clicked"
self._widget_core.register_widget("go", self._btn, add_to_layout=False)
```

**Rationale:** The old example was **wrong** — it showed `PortRole.INTERNAL` resolving to `ACTION`, which is exactly the bug. The new examples show both cases clearly.

---

### §19 — Quick Decision Table

**Before:**
| Button, command surface | `ACTION` (via contract `action_signal`) | — |

**After:**
| Button, command surface | `ACTION` (via contract `action_signal` *) | — |

**Added footnote:**
> \* **Exception:** if the widget is registered with a data role (INTERNAL, BIDIRECTIONAL, INPUT, OUTPUT), the role forces `DEFAULT` and the contract's `action_signal` is ignored. This is how composite widgets like `ToolTreeWidget` (which carries `action_signal="tool_focused"` for panel mirroring) get `DEFAULT` policy when registered as `PortRole.INTERNAL` — enabling persistence, restoration, and eval triggering.

**Rationale:** The footnote makes the exception explicit so developers don't assume buttons always get `ACTION`.

---

## Root Cause

`ToolTreeWidget` declares `action_signal="tool_focused"` in its `__mirror__` contract (for panel mirroring — §20.4). When registered as `PortRole.INTERNAL` for the `checked_tools` port, the old resolution order checked `action_signal` **before** the role, forcing `ACTION` policy:

- `persist=False` → never saved to graph state
- `restore=False` → never restored from graph state
- `triggers_eval=False` → never triggers evaluation
- `user_triggers_eval=False` → user checkbox clicks never trigger re-eval

This meant **all checkbox selections were silently lost on graph save/load**, and the node never re-evaluated when the user checked tools.

---

## Impact

| Symptom | Before Fix | After Fix |
|---|---|---|
| Checkbox state on graph save/load | **Lost** (persist=False) | **Preserved** |
| Checkbox clicks trigger re-eval | **No** | **Yes** |
| Role node sees checked tools | **No** (0/17) | **Yes** |
| ToolTreeWidget value sync | **Broken** | **Working** |
| Panel mirror action forwarding | **Broken** | **Working** |

---

## Affected Files

- `Weave_Custom_Node_Implementation_Guidelines - v6.md` (§4.1, §5.2, §19)
- `weave/widgetcore/core.py` (`_default_policy_for_role()`, `_DATA_ROLES`)
- `weave_lint/widget/rules.py` (WVW402 docstring)
- `weave_lint/widget/fixers.py` (WVW402 description)

Both the `weave/` and `Weave_backup_tests/weave/` repos were updated identically.

---

## Verification

- All 71 silk tests pass
- Widget linter: 0 errors, 0 warnings (51 files)
- Node linter: 0 errors, 5 warnings (pre-existing, unrelated), 18 info (51 files)

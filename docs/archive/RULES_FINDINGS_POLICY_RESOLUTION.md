> **Archive — Qt/Python era.** Retired with the PySide6 tree at tag `legacy-qt-v0.1`; kept as the design record of that tree, not as a guide to today's Rust tree (see [`README.md`](README.md)).

# Rules Findings: Policy Resolution Documentation vs. Implementation

**Date:** 2026-07-18  
**Author:** AI Assistant  
**Scope:** All policy resolution documentation and code across both repos  
**Trigger:** Comparison of `binding_policy.py`, `core.py`, guidelines, linter rules, and change notes against the actual `_default_policy_for_role()` implementation

---

## Executive Summary

The policy resolution fix was **correctly implemented** in `core.py` and **correctly documented** in the guidelines (`Weave_Custom_Node_Implementation_Guidelines - v6.md`), but **not all documentation was updated**. The `binding_policy.py` module docstring still describes the **old (buggy) resolution order**, and the CHANGE_NOTES files do not mention this discrepancy.

---

## Findings

### F1 — CRITICAL: `binding_policy.py` Resolution Section Documents Wrong Order

**File:** `weave/widgetcore/binding_policy.py` (lines 31–40)  
**Severity:** Critical — documents the exact bug that was fixed  
**Matches:** `core.py` line 93-99 (actual code) — **MISMATCH**

#### Documented (WRONG):
```
Resolution
----------
``WidgetCore.register_widget`` resolves the binding's policy as:

1. Explicit ``policy=`` argument (highest precedence).
2. Contract-driven — if the widget's :class:`MirrorContract` declares
   an ``action_signal``, the binding is treated as an action button
   and assigned :data:`ACTION` (no eval triggering, no persistence).
   This auto-recognises ``QPushButton`` and any custom widget whose
   "value" is a presentation label rather than dataflow state.
3. Role-based default — ``DISPLAY`` → :data:`TRANSIENT`,
   everything else (including ``INTERNAL``) → :data:`DEFAULT`.

   ``INTERNAL`` widgets are node-local config that *must* persist and
   *must* trigger evaluation when edited (think: a mode-selector
   ``QComboBox`` whose value is read by ``compute()``).  Mapping them
   to :data:`TRANSIENT` would silently drop both behaviours.
```

#### Actual Code (`core.py` lines 93–99):
```python
def _default_policy_for_role(
    role: PortRole,
    contract: Optional["MirrorContract"] = None,
) -> BindingPolicy:
    if role in _TRANSIENT_ROLES:       # Step 1: DISPLAY → TRANSIENT
        return TRANSIENT
    if role in _DATA_ROLES:            # Step 2: Data roles → DEFAULT
        return DEFAULT
    if contract is not None and getattr(contract, "action_signal", None):  # Step 3: action_signal → ACTION
        return ACTION
    return DEFAULT                     # Step 4: Fallback
```

#### Impact:
- Any developer reading `binding_policy.py` will believe `action_signal` is checked **before** data roles, which is the bug that caused `ToolTreeWidget` to resolve to `ACTION` instead of `DEFAULT`.
- This is the **same bug** that existed before the fix — just documented in a different file.

#### Fix Required:
Replace lines 31–40 with the correct order:
```
Resolution
----------
``WidgetCore.register_widget`` resolves the binding's policy as:

1. Explicit ``policy=`` argument (highest precedence).
2. **Role-based:** ``DISPLAY`` → :data:`TRANSIENT`.
3. **Data roles** (INTERNAL, BIDIRECTIONAL, INPUT, OUTPUT) → :data:`DEFAULT`.
   These roles explicitly identify the widget as graph state, so the
   contract's ``action_signal`` (used for panel mirroring) must not
   override the role-based policy.

   ``INTERNAL`` widgets are node-local config that *must* persist and
   *must* trigger evaluation when edited (think: a mode-selector
   ``QComboBox`` whose value is read by ``compute()``).  Mapping them
   to :data:`TRANSIENT` would silently drop both behaviours.
4. **Contract-driven:** If the widget's :class:`MirrorContract` declares
   an ``action_signal`` and no explicit data role was given → :data:`ACTION`.
   Buttons and other action widgets must never propagate label changes as
   graph edits — doing so cancels in-flight workers on
   :class:`ThreadedManualNode` and creates feedback storms.
5. **Fallback:** Everything else → :data:`DEFAULT`.
```

---

### F2 — MODERATE: `binding_policy.py` ACTION Preset Description is Misleading

**File:** `weave/widgetcore/binding_policy.py` (lines 62–69)  
**Severity:** Moderate — omits the data role exception  
**Matches:** `core.py` line 96-98 (actual code) — **PARTIAL MISMATCH**

#### Documented (INCOMPLETE):
```
:data:`ACTION`
    Action-style widget — a button or command surface whose "value"
    is a presentation label (e.g. ``"Start"`` / ``"Pause"``), not
    graph state.  A label change must NEVER propagate as a UI edit:
    on a ``ThreadedManualNode`` that would cancel the in-flight
    worker.  Also non-persistent because labels are recomputed from
    node state on load.  Auto-applied when the widget's
    :class:`MirrorContract` declares an ``action_signal``.
```

#### Issue:
The phrase "Auto-applied when the widget's `MirrorContract` declares an `action_signal`" is **incomplete**. It should say:

> Auto-applied when the widget's `MirrorContract` declares an `action_signal` **and the widget is not registered with a data role** (INTERNAL, BIDIRECTIONAL, INPUT, OUTPUT). Data roles force `DEFAULT` regardless of `action_signal`.

#### Fix Required:
Append the exception clause to the ACTION preset description.

---

### F3 — MINOR: `binding_policy.py` Line 164 Comment is Misleading

**File:** `weave/widgetcore/binding_policy.py` (lines 162–164)  
**Severity:** Minor — same issue as F2, just a comment  
**Matches:** `core.py` line 96-98 — **PARTIAL MISMATCH**

#### Documented (INCOMPLETE):
```python
# Auto-selected by WidgetCore.register_widget when the widget's
# MirrorContract declares an ``action_signal``.
```

#### Fix Required:
Append:
```python
# Note: data roles (INTERNAL, BIDIRECTIONAL, INPUT, OUTPUT) override
# this — they force DEFAULT regardless of action_signal.
```

---

### F4 — MODERATE: Linter Output vs. Rule Code Mismatch

**File:** `weave_lint/widget/fixers.py` (WVW602 definition)  
**Severity:** Moderate — rule code and output message don't align  
**Matches:** Actual linter output — **MISMATCH**

#### Issue:
The linter output showed:
```
WVW602  'ToolTreeWidget' subclasses CompositeValueWidget but never connects an inner signal to self._notify_value_changed
```

But the current rule code defines WVW602 as:
```python
@rule("WVW602", "leftover authoring artifact ([cite:N] / TODO / FIXME)",
      "—", IN, X, X)
def wvw602(fm, r):
```

The message "CompositeValueWidget never connects inner signal" corresponds to **WVW203**, not WVW602. Either:
- The linter output was generated from a different version of the code (before rule codes were reassigned)
- The rule code was changed after the output was generated
- The output is from a different linter run

#### Fix Required:
- Verify the linter output matches the current rule codes
- If WVW602 was repurposed from "missing inner signal" to "authoring artifact", update the **LINTER RULEBOOK.md** to reflect the current definition
- If the output was from an old version, note this in the findings

---

### F5 — CORRECT: `core.py` `_default_policy_for_role` Docstring

**File:** `weave/widgetcore/core.py` (lines 77–92)  
**Severity:** None — correctly documents the actual code

The docstring in `_default_policy_for_role` correctly matches the actual code order:
1. DISPLAY → TRANSIENT
2. Data roles (INTERNAL, BIDIRECTIONAL, INPUT, OUTPUT) → DEFAULT
3. Contract-driven (action_signal) → ACTION
4. Fallback → DEFAULT

No fix needed.

---

### F6 — CORRECT: Guidelines §5.2

**File:** `Weave_Custom_Node_Implementation_Guidelines - v6.md`  
**Severity:** None — correctly documents the actual code

The guidelines correctly document the resolution order matching the actual code in `core.py`. No fix needed.

---

### F7 — CORRECT: CHANGE_NOTES_POLICY_RESOLUTION.md

**File:** `CHANGE_NOTES_POLICY_RESOLUTION.md`  
**Severity:** None — correctly documents what was changed

The change notes accurately describe the policy resolution fix, the root cause, and the impact. No fix needed.

---

### F8 — CORRECT: CHANGE_NOTES_LINTER.md

**File:** `CHANGE_NOTES_LINTER.md`  
**Severity:** None — correctly documents the linter changes

The linter change notes accurately describe the WVW402 fixer and docstring updates. No fix needed.

---

### F9 — CORRECT: Linter Rulebook WVW402 Section

**File:** `WEAVE_LINTER_RULEBOOK.md` (Policy Resolution Order section)  
**Severity:** None — correctly documents the linter's limitations

The rulebook correctly states:
- The linter checks the contract statically
- It cannot see the node's registration role
- The resolution order matches `core.py`

No fix needed.

---

### F10 — MINOR: Linter Rulebook WVW202 Description

**File:** `WEAVE_LINTER_RULEBOOK.md` (WVW202 section)  
**Severity:** Minor — description says "Info" but code says "E" in strict mode

#### Documented:
```
### WVW202 — Datatype mismatch
- **Severity:** Info
- **Trigger:** `datatype=` doesn't match the widget's natural type
```

#### Actual Rule Code:
```python
@rule("WVW202", "CompositeValueWidget subclass does not implement _write()",
      "§12.2", E, E, E)
```

The rulebook says WVW202 is "Datatype mismatch" (Info) but the actual rule is "CompositeValueWidget subclass does not implement _write()" (Error). **These are completely different rules.**

#### Fix Required:
Replace the WVW202 section in the rulebook with the correct description:
```
### WVW202 — CompositeValueWidget subclass does not implement _write()
- **Severity:** Error (all modes)
- **Trigger:** Subclass of CompositeValueWidget without `_write()` method
- **Fix:** Implement `_write(self, value)` method
- **Why:** Without `_write()`, every programmatic value write (restore, upstream push) crashes with NotImplementedError
```

---

## Summary Table

| ID | File | Severity | Status |
|---|---|---|---|
| F1 | `binding_policy.py` Resolution section | **Critical** | Needs fix — documents old buggy order |
| F2 | `binding_policy.py` ACTION preset | **Moderate** | Needs fix — omits data role exception |
| F3 | `binding_policy.py` line 164 comment | **Minor** | Needs fix — same as F2 |
| F4 | Linter output vs. rule code | **Moderate** | Needs investigation — WVW602 mismatch |
| F5 | `core.py` docstring | ✅ | Correct |
| F6 | Guidelines §5.2 | ✅ | Correct |
| F7 | CHANGE_NOTES_POLICY_RESOLUTION.md | ✅ | Correct |
| F8 | CHANGE_NOTES_LINTER.md | ✅ | Correct |
| F9 | Linter Rulebook WVW402 section | ✅ | Correct |
| F10 | Linter Rulebook WVW202 section | **Minor** | Needs fix — wrong description |

---

## Recommended Priority Order

1. **F1** — Fix `binding_policy.py` Resolution section (Critical, 5 minutes)
2. **F2** — Fix `binding_policy.py` ACTION preset (Moderate, 2 minutes)
3. **F3** — Fix `binding_policy.py` line 164 comment (Minor, 1 minute)
4. **F4** — Investigate linter WVW602 mismatch (Moderate, 10 minutes)
5. **F10** — Fix linter rulebook WVW202 section (Minor, 2 minutes)

---

*End of Findings.*

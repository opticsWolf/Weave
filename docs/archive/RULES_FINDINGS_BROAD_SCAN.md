> **Archive — Qt/Python era.** Retired with the PySide6 tree at tag `legacy-qt-v0.1`; kept as the design record of that tree, not as a guide to today's Rust tree (see [`README.md`](README.md)).

# Broad Scan: Rules vs. Implementation vs. Linter vs. Rule Book

**Date:** 2026-07-18  
**Author:** AI Assistant  
**Scope:** All node implementations, widget implementations, linter rules, linter fixers, rule book, and guidelines  
**Method:** Read every file in `weave/plugins/silk/`, `weave_lint/`, `weave/widgetcore/`, compare against documentation and rule book

---

## Executive Summary

The linter and implementation are **mostly correct**, but several significant discrepancies were found:

1. **`binding_policy.py` still documents the OLD (buggy) resolution order** — the single most critical finding
2. **WV602 linter produces false positives** — it only detects direct `.connect(self._notify_value_changed)` but the actual widgets use intermediate methods
3. **The rule book is incomplete** — 17 widget rules are missing from the documentation
4. **Several node implementations have real issues** flagged by the linter (WV117, WV303)

---

## F1 — CRITICAL: `binding_policy.py` Resolution Section Documents OLD Order

**File:** `weave/widgetcore/binding_policy.py` (lines 31–40)  
**Severity:** Critical — documents the exact bug that was fixed  
**Matches:** `core.py` line 93-99 — **MISMATCH**

### Documented (WRONG — still has the pre-fix order):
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

### Actual Code (`core.py` lines 93–99 — CORRECT):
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

### Impact:
- Any developer reading `binding_policy.py` will believe `action_signal` is checked **before** data roles, which is the bug that caused `ToolTreeWidget` to resolve to `ACTION` instead of `DEFAULT`
- This is the **same bug** that existed before the fix — just documented in a different file
- The docstring in `_default_policy_for_role()` in `core.py` is **correct** — this file was missed

### Fix Required:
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

## F2 — MODERATE: WV602 Linter Produces False Positives on Intermediate Signal Routing

**File:** `weave_lint/node/rules.py` (WV602 rule)  
**Severity:** Moderate — causes noise in linter output  
**Matches:** Actual widget implementations — **MISMATCH**

### The Linter Rule:
```python
@rule("WV602", "CompositeValueWidget must connect inner signals to _notify_value_changed", ...)
def wvw602(fm, r):
    for c in widgets(fm):
        if not any(last_segment(b) == "CompositeValueWidget" for b in c.bases):
            continue
        connects_notify = False
        for n in ast.walk(c.node):
            if isinstance(n, ast.Call) and (dotted_name(n.func) or "").endswith(".connect"):
                for a in n.args:
                    if last_segment(dotted_name(a)) == "_notify_value_changed":
                        connects_notify = True
        if not connects_notify:
            r.emit(...)
```

### Actual Implementations (CORRECT):

**`ToolTreeWidget` (`tool_tree.py` lines 79-80):**
```python
self._tree.itemChanged.connect(self._on_item_changed)
self._tree.currentItemChanged.connect(self._on_current_changed)
```

**`ToolTreeWidget._on_item_changed` (lines 172-187):**
```python
def _on_item_changed(self, item: QTreeWidgetItem, column: int) -> None:
    ...
    self._recollect_checked()
    self._notify_value_changed()  # ← Called from the intermediate method
```

**`HookSelectWidget` (`hook_select.py` lines 75-76):**
```python
self._list.itemChanged.connect(self._on_item_changed)
self._list.itemDoubleClicked.connect(self._on_item_double_clicked)
```

**`HookSelectWidget._on_item_changed` (lines 139-142):**
```python
def _on_item_changed(self, item: QListWidgetItem) -> None:
    self._refresh_item(item)
    self._notify_value_changed()  # ← Called from the intermediate method
```

### Impact:
- The linter flags `ToolTreeWidget`, `HookSelectWidget`, and `ToolDetailWidget` as "never connects an inner signal to `self._notify_value_changed`"
- This is a **false positive** — the widgets correctly route through intermediate methods
- The linter only detects **direct** connections (`self._tree.connect(self._notify_value_changed)`) but not **indirect** connections (`self._tree.connect(self._on_item_changed)` → `self._notify_value_changed()`)
- Linter output shows:
  ```
  hook_select.py:36 warning WV602  'HookSelectWidget' subclasses CompositeValueWidget but never connects an inner signal to self._notify_value_changed
  tool_tree.py:41 warning WV602  'ToolTreeWidget' subclasses CompositeValueWidget but never connects an inner signal to self._notify_value_changed
  tool_tree.py:316 warning WV602  'ToolDetailWidget' subclasses CompositeValueWidget but never connects an inner signal to self._notify_value_changed
  ```

### Fix Required:
Update WV602 to also check for intermediate methods that call `_notify_value_changed`:
```python
# Also check if any method in the class calls _notify_value_changed
# (indirect routing through intermediate methods is valid)
calls_notify = False
for m in c.methods.values():
    for n in ast.walk(m.node):
        if isinstance(n, ast.Call):
            fn = dotted_name(n.func) or ""
            if last_segment(fn) == "_notify_value_changed":
                calls_notify = True
if not (connects_notify or calls_notify):
    r.emit(...)
```

---

## F3 — MODERATE: Rule Book is Incomplete — 17 Widget Rules Missing

**File:** `WEAVE_LINTER_RULEBOOK.md`  
**Severity:** Moderate — documentation gap  
**Matches:** `weave_lint/widget/rules.py` — **MISMATCH**

### Missing from Rule Book:

| Rule | Name | Section |
|---|---|---|
| **WVW103** | `super().__init__()` must be first statement | §12.2 |
| **WVW104** | Widget `__init__` does not forward `parent` to `super()` | §12.2 |
| **WVW203** | CompositeValueWidget subclass never reaches `_notify_value_changed` | §12.2 / §18.6 |
| **WVW204** | CompositeValueWidget overrides `set_value()` instead of `_write()` | §12.2 / §18.7 |
| **WVW205** | Inner widget connected to `_notify_value_changed` missing from `_internal_signal_sources()` | §12.2 |
| **WVW206** | `_read`/`_write`/`_internal_signal_sources` calls `self.set_value()` | §12.2 |
| **WVW207** | CompositeValueWidget re-declares `value_changed`/`value` | §12.2 |
| **WVW304** | `__mirror__` declares no clone factory | §12.1 / §14 |
| **WVW305** | `__mirror__` clone lambda has wrong arity | §14 |
| **WVW306** | `__mirror__` references a signal not defined on the widget | §13 |
| **WVW307** | `__mirror__` display_properties entry is not a (property, signal) pair | §13.3 |
| **WVW308** | `__mirror__` value_signal is never emitted by the widget | §13 |
| **WVW309** | Public display-state setters not covered by display_properties | §15 / §20 |
| **WVW701** | QMenu parented to a proxy-embedded widget | §20.2 |
| **WVW702** | Context menu positioned via `mapToGlobal()` | §20.2 |
| **WVW703** | Custom context menu without a canvas widget-menu builder | §20.1 |

### Impact:
- Developers reading the rule book will be unaware of 17 rules that actually exist and fire
- This creates a false sense of completeness — the rule book says "WVW101, WVW102" for infrastructure but WVW103 and WVW104 also exist
- The missing rules cover important categories: CompositeValueWidget contract integrity (WVW203-207), MirrorContract validity (WVW304-308), and proxy embedding safety (WVW701-703)

### Fix Required:
Add all 17 missing rules to the rule book with their correct descriptions, severities, and fix patterns.

---

## F4 — MODERATE: `binding_policy.py` ACTION Preset Description is Misleading

**File:** `weave/widgetcore/binding_policy.py` (lines 62–69)  
**Severity:** Moderate — omits the data role exception  
**Matches:** `core.py` — **PARTIAL MISMATCH**

### Documented:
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

### Issue:
The phrase "Auto-applied when the widget's `MirrorContract` declares an `action_signal`" is **incomplete**. It should say:

> Auto-applied when the widget's `MirrorContract` declares an `action_signal` **and the widget is not registered with a data role** (INTERNAL, BIDIRECTIONAL, INPUT, OUTPUT). Data roles force `DEFAULT` regardless of `action_signal`.

### Fix Required:
Append the exception clause to the ACTION preset description.

---

## F5 — MINOR: `binding_policy.py` Line 164 Comment is Misleading

**File:** `weave/widgetcore/binding_policy.py` (lines 162–164)  
**Severity:** Minor — same issue as F4, just a comment  
**Matches:** `core.py` — **PARTIAL MISMATCH**

### Documented:
```python
# Auto-selected by WidgetCore.register_widget when the widget's
# MirrorContract declares an ``action_signal``.
```

### Fix Required:
Append:
```python
# Note: data roles (INTERNAL, BIDIRECTIONAL, INPUT, OUTPUT) override
# this — they force DEFAULT regardless of action_signal.
```

---

## F6 — MODERATE: GGUFLNode Manually Wires value_changed / port_value_written

**File:** `weave/plugins/silk/nodes/gguf_loader.py` (lines 203-204)  
**Severity:** Moderate — real issue flagged by linter  
**Matches:** `core.py` line 145-147 — **VIOLATION**

### Linter Output:
```
gguf_loader.py:203 warning WV117  'GGUFLNode' manually wires 'value_changed.connect(...)'
gguf_loader.py:204 warning WV117  'GGUFLNode' manually wires 'port_value_written.connect(...)'
```

### Actual Code (gguf_loader.py):
```python
# Lines 203-204 — manual wiring that WidgetCore already handles
self._widget_core.value_changed.connect(...)
self._widget_core.port_value_written.connect(...)
```

### Impact:
- WidgetCore already auto-connects `_dispatch_user_edit` and `_dispatch_programmatic_write` to these signals in `__init__` (lines 145-147 of `core.py`)
- Manual wiring causes **double dispatch** — the edit/trigger fires twice per user action
- This is a real bug that the linter correctly identified

### Fix Required:
Remove the manual `.connect()` calls in GGUFLNode. WidgetCore handles this automatically.

---

## F7 — MINOR: Silk Nodes Don't Check `is_compute_cancelled()` in `compute()`

**File:** Multiple silk nodes  
**Severity:** Minor — INFO level, not a blocker  
**Matches:** `core.py` — **CORRECTLY FLAGGED**

### Linter Output:
```
role.py:194 info    WV303  'SilkRoleNode.compute()' never checks is_compute_cancelled()
toolbox.py:220 info    WV303  'SilkToolBoxNode.compute()' never checks is_compute_cancelled()
toolset.py:121 info    WV303  'SilkToolSetNode.compute()' never checks is_compute_cancelled()
```

### Actual Code:
- **SilkRoleNode.compute()** — no cancellation check
- **SilkToolBoxNode.compute()** — no cancellation check
- **SilkToolSetNode.compute()** — no cancellation check
- **ToolchainNode.compute()** — **DOES** check `is_compute_cancelled()` (line 127)

### Impact:
- Long-running `compute()` methods should poll `is_compute_cancelled()` at chunk boundaries
- This is INFO-level (not warning) — informational only
- ToolchainNode already does this correctly — serves as a template

### Fix Required:
Add `if self.is_compute_cancelled(): return {...}` at chunk boundaries in SilkRoleNode, SilkToolBoxNode, and SilkToolSetNode compute methods.

---

## F8 — MINOR: `binding_policy.py` Preset Descriptions Don't Match Code Comments

**File:** `weave/widgetcore/binding_policy.py`  
**Severity:** Minor — cosmetic inconsistency  
**Matches:** Code — **MINOR MISMATCH**

### Issue:
The preset descriptions in the module docstring use slightly different terminology than the code comments:

**Docstring says:**
> :data:`ACTION` — Auto-applied when the widget's `MirrorContract` declares an `action_signal`.

**Code comment says:**
> Auto-selected by WidgetCore.register_widget when the widget's MirrorContract declares an ``action_signal``.

The terminology differs ("Auto-applied" vs "Auto-selected") and the docstring omits the data role exception.

### Fix Required:
Align terminology and add the data role exception note.

---

## F9 — CORRECT: Guidelines §5.2

**File:** `Weave_Custom_Node_Implementation_Guidelines - v6.md`  
**Severity:** None — correctly documents the actual code

The guidelines correctly document the resolution order matching the actual code in `core.py`. No fix needed.

---

## F10 — CORRECT: CHANGE_NOTES Files

**Files:** `CHANGE_NOTES_POLICY_RESOLUTION.md`, `CHANGE_NOTES_LINTER.md`  
**Severity:** None — correctly document what was changed

Both change notes accurately describe the policy resolution fix and linter changes. No fix needed.

---

## F11 — CORRECT: Node Linter RULE_DOCS

**File:** `weave_lint/node/fixers.py` (RULE_DOCS dict)  
**Severity:** None — all 40+ rules documented

All node rules (WV101-WV902) are documented in the RULE_DOCS dict. Descriptions match the actual rule implementations. No fix needed.

---

## F12 — CORRECT: Widget Linter RULE_DOCS

**File:** `weave_lint/widget/fixers.py` (RULE_DOCS dict)  
**Severity:** None — all rules documented

All widget rules (WVW101-WVW703) are documented in the RULE_DOCS dict. Descriptions match the actual rule implementations. No fix needed.

---

## F13 — CORRECT: Node Implementations Follow Core API

**Files:** All silk nodes  
**Severity:** None — correctly use WidgetCore

All silk nodes correctly:
- Call `self._widget_core.set_node(self)` in `__init__`
- Call `self.set_content_widget(self._widget_core)` in `__init__`
- Use `register_widget()` with explicit `role=PortRole.INTERNAL` for config widgets
- Use `apply_port_value()` for programmatic writes
- Use `push_display()` for cosmetic updates
- Use `bind_visibility()` for visibility rules

No fix needed.

---

## F14 — CORRECT: Widget Implementations Follow CompositeValueWidget Contract

**Files:** `tool_tree.py`, `hook_select.py`  
**Severity:** None — correctly implement `_read`, `_write`, `_internal_signal_sources`

All composite widgets correctly:
- Implement `_read()` returning the widget's current value
- Implement `_write(value)` updating the widget from a value
- Implement `_internal_signal_sources()` returning the list of inner widgets whose signals are monitored
- Declare `__mirror__` with `clone` factory

No fix needed.

---

## Summary Table

| ID | File | Severity | Status |
|---|---|---|---|
| F1 | `binding_policy.py` Resolution section | **Critical** | Needs fix — documents old buggy order |
| F2 | WV602 linter false positives | **Moderate** | Needs fix — doesn't detect indirect routing |
| F3 | Rule book missing rules | **Moderate** | Needs fix — 17 rules undocumented |
| F4 | `binding_policy.py` ACTION preset | **Moderate** | Needs fix — omits data role exception |
| F5 | `binding_policy.py` line 164 comment | **Minor** | Needs fix — same as F4 |
| F6 | GGUFLNode manual wiring | **Moderate** | Real issue — linter correctly flags it | Fixed in subsequent PR |
| F7 | Silk nodes missing cancellation checks | **Minor** | INFO level — informational only |
| F8 | `binding_policy.py` preset terminology | **Minor** | Cosmetic inconsistency |
| F9 | Guidelines §5.2 | ✅ | Correct |
| F10 | CHANGE_NOTES files | ✅ | Correct |
| F11 | Node linter RULE_DOCS | ✅ | All 40+ rules documented |
| F12 | Widget linter RULE_DOCS | ✅ | All rules documented |
| F13 | Node implementations | ✅ | Correctly use WidgetCore API |
| F14 | Widget implementations | ✅ | Correctly implement CompositeValueWidget contract |
| F15 | Tool error resurfacing | ✅ | Implemented — `_error()` accepts `args_model`, schema appended on validation errors |

---

## Recommended Priority Order (Remaining)

1. **F1** — Fix `binding_policy.py` Resolution section (Critical, 5 minutes)
2. **F2** — Fix WV602 to detect indirect signal routing (Moderate, 15 minutes)
3. **F3** — Add 17 missing rules to rule book (Moderate, 30 minutes)
4. **F4** — Fix `binding_policy.py` ACTION preset description (Moderate, 2 minutes)
5. **F5** — Fix `binding_policy.py` line 164 comment (Minor, 1 minute)
6. **F6** — Remove manual wiring in GGUFLNode (Moderate, 5 minutes)
7. **F7** — Add `is_compute_cancelled()` checks to silk nodes (Minor, 10 minutes)
8. **F8** — Align `binding_policy.py` terminology (Minor, 2 minutes)

---

*End of Broad Scan Findings.*

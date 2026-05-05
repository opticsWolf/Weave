# Weave Custom Node Rules (Contract-First Edition V6)

This document is the definitive architectural contract for writing custom nodes in the Weave framework. It preserves the complete V5 specification while integrating V6's declarative UI, segregated write pathways, and proxy routing fixes. Every rule is prescriptive; deviations break graph integrity, undo safety, or mirror synchronization.

> **Changes from V5 to V6.** V6 represents a major shift toward declarative UI and strictly segregated write pathways, resolving critical sync bugs present in V5.
> 
> - **Declarative Visibility (NEW):** You no longer override `on_ui_change` to manually hide/show widgets. Use `self._widget_core.bind_visibility()` to define structural layout rules safely (see §4).
>     
> - **The `push_display` Bypass (FIXED):** `WidgetCore.push_display()` now strictly bypasses the evaluation fence _and_ emits a dedicated `widget_display_pushed` signal. This allows dock mirrors to sync cosmetic status updates instantly without triggering graph evaluations (see §7).
>     
> - **Action Proxy Routing (FIXED):** Action widgets (like Buttons) on dock panels now correctly route their clicks _backward_ from the Mirror to the Source node to trigger native graph execution logic (see §9).
>     
> 
> **Migration cheat-sheet (V5 → V6).**
> 
> - Remove `on_ui_change` overrides that toggle `setVisible()`. Replace them with `bind_visibility` in `__init__`.
>     
> - Replace `apply_port_value("status", msg)` with `push_display("status", msg)` for all cosmetic UI updates.
>     

---

## §1 — Base Class Selection

Pick your base class based on the latency of the underlying operation and the desired execution trigger.

|   |   | **Auto-runs on upstream dirty** | **User-triggered (Manual)** |
|---|---|---|---|
| **< 16 ms** | `ActiveNode` | `ManualNode` |
| **≥ 16 ms** | `ThreadedNode` | `ThreadedManualNode` |

**Golden Rule:** Never manually call `set_state(NodeState.COMPUTING)` or `set_dirty()`. The framework handles state transitions and dirty propagation automatically based on your chosen base class.

---

## §2 — Ports & Type Registration

**Role Semantics:**
- `INPUT/OUTPUT/BIDIRECTIONAL`: Graph ports, persisted, `DEFAULT` policy.
- `DISPLAY`: No graph port, transient, never triggers eval, `TRANSIENT` policy.
- `INTERNAL`: No graph port, persisted, auto-gathered into `compute(inputs)` dict. No `add_input()` call needed.

**Datatypes:** Case-insensitive; use lowercase by convention. Registry strings: `generic`, `dummy`, `number`, `float`, `int`, `bool`, `string`, `collection`, `list`, `tuple`, `set`, `dict`, `json`, `bytes`, `exec`, `ndarray`, `dataframe`, `image`, `qimage`, `qpixmap`, `pilimage`, `color`, `datetime`, `pathbase`, `filepath`, `dirpath`, `enum`, `regex`, `error`.

**Dynamic Removal:** `spin = self._widget_core.unregister_widget(name); self.remove_ports([name], is_output=False)` (cache invalidation is automatic, `remove_ports` is plural and takes a list).

---

## §3 — WidgetCore UI & Contracts

**Init Recipe:** 
`QFormLayout` → `self._widget_core = WidgetCore(layout=form)` → `self._widget_core.set_node(self)` → register widgets → `self.set_content_widget(self._widget_core)` → `patch_proxy()`/`refresh_widget_palettes()`.

**Binding:** `self._widget_core.register_widget("port", widget, role=PortRole.INPUT|OUTPUT|BIDIRECTIONAL|INTERNAL|DISPLAY, datatype="float", default=0.0, add_to_layout=False, policy=...)`

**Contract-First Policy Resolution:** `MirrorContract` owns I/O; `BindingPolicy` owns integration. Resolution order:
1. Explicit `policy=` argument
2. Contract-driven (`ACTION` if `action_signal` declared)
3. Role-based (`TRANSIENT` for `DISPLAY`, `PASSIVE` for complex view-states, `DEFAULT` otherwise)

**Structural Sync:** Override `on_ui_change()` for graph-state structural changes only. For UI visibility, use `bind_visibility()` (see §4). Call `super().on_ui_change()` to trigger graph dirty/eval. Never pass `user_edit=True` to `apply_port_value()`. `setEnabled()` on registered widgets auto-propagates to mirror panels via event filter.

---

## §4 — Declarative UI Visibility (NEW IN V6)

V6 introduces a strictly declarative approach to dynamic UI layouts. You must **never** override `on_ui_change` to call `.setVisible()`.

**R4.1** — Use `self._widget_core.bind_visibility()` in `__init__` to define rules.

**R4.2** — The framework automatically tracks changes, suppresses layout spam, manages mirror panel synchronization, and ensures the node resizes correctly on the canvas.

```python
        # The 'val' port will only be visible when 'mode' is set to "Fill".
        # If 'mode' is "Multiply" or "Add", the 'val' widget (and its form label) are hidden.
        self._widget_core.bind_visibility(
            trigger_port="mode",
            mapping={
                "Fill": ["val"] 
            }
        )
```

*Implementation Note:* `bind_visibility` hooks into `_dispatch_user_edit` and `_dispatch_programmatic_write`. It safely wraps visibility toggles in `suppress_content_notify()` / `resume_content_notify()` to prevent evaluation storms and GUI glitches. The event filter intercepts `.setVisible()` calls and emits `widget_visibility_changed`, ensuring dock mirrors stay in perfect sync without manual networking code.

---

## §5 — Binding Policies (`BindingPolicy`)

Policies dictate how a binding integrates with the framework engine (persistence, evaluation). If omitted, `WidgetCore` auto-resolves it based on the Role and the widget's `MirrorContract`.

- `DEFAULT`: Persists to disk, restores on load, user edits trigger evaluation.
- `TRANSIENT`: Does not persist, does not trigger evaluation. Used for `DISPLAY` roles.
- `PASSIVE`: Persists to disk, restores on load, but **does not trigger evaluation**. Use for complex visual view-states (e.g., graph pan/zoom coordinates) that should be saved but shouldn't recalculate data.
- `ACTION`: Does not persist, does not trigger evaluation, ignores stream previews. Auto-applied to widgets declaring `action_signal` in their `MirrorContract`.

---

## §6 — Threading & Compute (STRICT)

**Worker Thread:** `compute(inputs: Dict[str, Any]) -> Dict[str, Any]` runs off-thread. NEVER access Qt objects or `_widget_core`. Read strictly from `inputs`.

**Input Sources:** Graph connections → `INTERNAL` widgets (auto-gathered on main thread) → widget fallbacks.

**Cancellation:** Check `self.is_compute_cancelled()` at chunk boundaries. Return safe dict on cancel.

**Streaming:** `self.emit_stream("port", value, throttle_ms=N)` from `compute()` for live previews. Override `on_upstream_stream()` to receive/transform. `throttle_ms=0` bypasses default pacing.

**Pulses:** `self.pulse("port", payload)` sends one-shot events. Override `on_pulse(port_name, sender, payload)` to handle triggers (auto-calls `execute()` on Manual nodes).

**Local UI Updates:** For high-frequency worker-to-UI updates, declare a custom `Signal` on the node, connect to a main-thread `@Slot`, and use `push_display()` inside the slot.

**Main Thread Completion:** Override `on_evaluate_finished()`. Call `super()` first, then emit custom signals or update UI using `self._get_cached_value("port")`.

---

## §7 — The 3-Tiered Write System

V6 strictly segregates write pathways to prevent feedback loops, undo corruption, and mirror desyncs.

1. **`apply_port_value("port", value)`**: Graph-state write. Acquires eval fence, updates cache, triggers downstream, fires `on_ui_change` if policy permits. **DO NOT** pass `user_edit=True`.
2. **`push_display("port", value)`**: Cosmetic write. Bypasses fence/cache/downstream. Emits `widget_display_pushed` for instant dock mirror sync. Use for status labels, progress text, derived readouts.
3. **Direct method calls (`btn.set_label()`, `btn.setEnabled()`)**: Update action widgets. Mirrors sync via contract's `value_signal` and `display_properties`. Never route dock button clicks through graph evaluation; V6's `ActionProxyMixin` routes them directly to the source node's `execute()` or bound signals.

**Decision Table:**
| Intent | Writer | Bypasses Fence? | Triggers Eval? | Dock Sync? |
|--------|--------|----------------|----------------|------------|
| Update graph data / config | `apply_port_value()` | No | Yes (if DEFAULT) | Yes (via state sync) |
| Live preview / streaming | `apply_stream()` | Yes | No | Yes (stream-only policy) |
| Cosmetic status / progress | `push_display()` | Yes | No | Yes (`widget_display_pushed`) |
| Action buttons / commands | Direct Qt calls | N/A | No | Yes (ActionProxy routing) |

---

## §8 — State, Undo & Lifecycle

**States:** Read `self.state`. Change via `self.set_state()`. `COMPUTING` is auto-managed.

**Eval Fence:** Use `_increment_eval_fence()` / `_decrement_eval_fence()` in `try/finally` for async work blocking undo closure.

**Undo:** Auto-captures user edits. Programmatic `apply_port_value()` does not. Consecutive edits within 600ms merge automatically. `push_display`, streams, and pulses are not undoable.

**Serialization:** Override `get_state()`/`restore_state()` only for dynamic ports/UI. Rebuild structure first, then restore values silently inside `with self._widget_core.suppress_signals():`.

**Cleanup:** `def cleanup(self): self.cancel_compute(); super().cleanup()` (**MUST be last** to prevent ghost-signal segfaults).

---

## §9 — Generation Checklist [V6 Compliant]

- [ ] Select base class by latency/trigger. Add `@register_node` + all required ClassVars.
- [ ] Init `_widget_core` with `QFormLayout`. Add graph ports via `add_input`/`add_output`.
- [ ] Register widgets with `register_widget()`. Use `INTERNAL` for node-local config. Apply `debounced()` or `ACTION` policies as needed.
- [ ] Mount widget core, patch proxy, refresh palettes, call `on_ui_change()` initially.
- [ ] Declare `bind_visibility()` rules in `__init__` for any conditional UI. **Do not override `on_ui_change` for visibility.**
- [ ] Implement `compute()`: strict thread safety, read `inputs`, check cancellation, return dict.
- [ ] Override `on_evaluate_finished()` for main-thread signal emission.
- [ ] Implement `cleanup()`: cancel threads, clear refs, call `super().cleanup()`.
- [ ] Add `get_state`/`restore_state` if dynamic. Ensure custom/decorative widgets have class-level `__mirror__` contracts.
- [ ] If a request violates thread/undo/policy rules, explain the constraint & provide the V6-compliant alternative.

---

## §10 — Reference Patterns

### 1. STANDARD THREADED NODE (V6)
```python
from typing import Any, ClassVar, Dict, List, Optional
from PySide6.QtCore import Qt, Signal, Slot
from PySide6.QtWidgets import QDoubleSpinBox, QFormLayout, QLabel
from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import debounced

@register_node
class DemoRangeNode(ThreadedNode):
    node_class:        ClassVar[str]                 = "Demo"
    node_subclass:     ClassVar[str]                 = "Generator"
    node_name:         ClassVar[Optional[str]]       = "Demo Range"
    node_description:  ClassVar[Optional[str]]       = "Threaded 1-D range generator."
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Demo Range", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("start", datatype="float")
        self.add_output("array", datatype="ndarray")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._spin_start = QDoubleSpinBox()
        self._spin_start.setRange(-1e9, 1e9)
        self._spin_start.setValue(0.0)
        form.addRow("Start:", self._spin_start)
        self._widget_core.register_widget(
            "start", self._spin_start, role=PortRole.BIDIRECTIONAL,
            datatype="float", default=0.0, add_to_layout=False, policy=debounced(50)
        )

        self._label_status = QLabel("Idle")
        self._label_status.setAlignment(Qt.AlignmentFlag.AlignCenter)
        form.addRow("Status:", self._label_status)
        self._widget_core.register_widget(
            "status", self._label_status, role=PortRole.DISPLAY, datatype="str", add_to_layout=False
        )

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'): self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'): self._widget_core.refresh_widget_palettes()
        self.on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if self.is_compute_cancelled():
            return {"array": []}
        try:
            start = float(inputs.get("start", 0.0))
            result = list(range(int(start), int(start) + 5))
            return {"array": result}
        except Exception:
            return {"array": []}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        # V6: push_display bypasses fence & syncs dock mirrors instantly
        self._widget_core.push_display("status", "Ready")

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()
```

### 2. DECLARATIVE VISIBILITY + ACTION WIDGET (V6)
```python
from typing import Any, ClassVar, Optional
from PySide6.QtWidgets import QComboBox, QDoubleSpinBox, QFormLayout, QPushButton
from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedManualNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import ACTION

@register_node
class ConditionalActionNode(ThreadedManualNode):
    node_class:        ClassVar[str]                 = "Demo"
    node_subclass:     ClassVar[str]                 = "Actions"
    node_name:         ClassVar[Optional[str]]       = "Conditional Action"
    node_description:  ClassVar[Optional[str]]       = "V6 declarative UI & action routing."
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title="CondAction", **kw):
        super().__init__(title=title, **kw)
        self.add_output("result", datatype="string")
        
        form = QFormLayout()
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._mode_combo = QComboBox()
        self._mode_combo.addItems(["Multiply", "Fill"])
        form.addRow("Mode:", self._mode_combo)
        self._widget_core.register_widget("mode", self._mode_combo, role=PortRole.INTERNAL, default="Multiply")

        self._val_spin = QDoubleSpinBox()
        self._val_spin.setRange(0.0, 100.0)
        form.addRow("Value:", self._val_spin)
        self._widget_core.register_widget("val", self._val_spin, role=PortRole.INTERNAL, default=1.0)

        # V6: Declarative visibility. No on_ui_change override needed.
        self._widget_core.bind_visibility(
            trigger_port="mode",
            mapping={"Fill": ["val"]}
        )

        self._btn_run = QPushButton("Execute")
        form.addRow(self._btn_run)
        self._btn_run.clicked.connect(self.execute)
        self._widget_core.register_widget("btn_run", self._btn_run, role=PortRole.INTERNAL, add_to_layout=False, policy=ACTION)

        self.set_content_widget(self._widget_core)
        self._widget_core.patch_proxy()
        self._widget_core.refresh_widget_palettes()
        self.on_ui_change()

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()
```

### 3. CUSTOM COMPOSITE WIDGET (V6)
```python
from typing import Any, List
from PySide6.QtCore import QObject
from PySide6.QtWidgets import QLineEdit, QHBoxLayout
from weave.default_widgets.composite_value_widget import CompositeValueWidget
from weave.panel.mirror_contracts import MirrorContract

class TaggedInput(CompositeValueWidget):
    def __init__(self, parent=None, tag: str = "TAG"):
        super().__init__(parent)
        self._tag = tag
        layout = QHBoxLayout(self)
        self._edit = QLineEdit()
        layout.addWidget(self._edit)
        self._edit.textChanged.connect(self._notify_value_changed)

    def _read(self) -> Any:
        return self._edit.text()

    def _write(self, value: Any) -> None:
        self._edit.setText(str(value) if value is not None else "")

    def _internal_signal_sources(self) -> List[QObject]:
        return [self._edit]

    __mirror__ = MirrorContract(
        clone=lambda src, _b: TaggedInput(tag=src._tag)
    )
```

---

## §11 — Migration Cheat-Sheet (V5 → V6)

| V5 Pattern | V6 Replacement | Rationale |
|------------|----------------|-----------|
| `def on_ui_change(self): self._label.setVisible(val); super().on_ui_change()` | `self._widget_core.bind_visibility("trigger", {"val": ["label"]})` in `__init__` | Eliminates boilerplate, prevents layout storms, auto-syncs dock mirrors |
| `self._widget_core.apply_port_value("status", "Ready")` | `self._widget_core.push_display("status", "Ready")` | Bypasses eval fence & cache, emits `widget_display_pushed` for instant mirror sync |
| Manual `action_signal` routing on dock panels | Rely on `ACTION` policy + `ActionProxyMixin` | V6 automatically routes dock button clicks backward to source `execute()` |
| `self._label.setText("...")` for status | `self._widget_core.push_display("status", "...")` | Direct Qt calls bypass WidgetCore; mirrors won't update if widget lacks change signals |

---

## §12 — Full V6 Implementation Example

```python
from typing import Any, ClassVar, Dict, Optional
import numpy as np
import time

from PySide6.QtCore import Qt, Signal, Slot
from PySide6.QtWidgets import (
    QComboBox, QDoubleSpinBox, QLabel, QPushButton, QFrame
)

from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import ACTION

@register_node("Math/Array")
class NumpyMathNodeV6(ThreadedNode):
    
    status_updated = Signal(str)
    
    node_class:        ClassVar[str] = "Math"
    node_subclass:     ClassVar[str] = "Array"
    node_name:         ClassVar[Optional[str]] = "NumPy Array Math (V6)"
    node_description:  ClassVar[Optional[str]] = "Demonstrates V6 declarative UI, push_display, and action routing."
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, parent=None):
        super().__init__(parent)
        self.set_title("NumPy Array Math (V6)")
        
        # 1. Instantiate Widgets
        self._op_combo = QComboBox()
        self._op_combo.addItems(["Multiply", "Add", "Fill Constant"])
        self._fill_spin = QDoubleSpinBox()
        self._fill_spin.setRange(0.0, 100.0)
        self._fill_spin.setValue(1.0)
        
        self._clear_btn = QPushButton("Clear Arrays")
        self._status_label = QLabel("Ready.")
        self._status_label.setStyleSheet("color: gray; font-style: italic;")

        # 2. Layout + WidgetCore
        layout = QFormLayout()
        layout.setContentsMargins(6, 6, 6, 6)
        layout.setSpacing(4)
        self._widget_core = WidgetCore(layout=layout)
        self._widget_core.set_node(self)

        layout.addRow("Operation:", self._op_combo)
        layout.addRow("Fill Value:", self._fill_spin)
        
        sep = QFrame()
        sep.setFrameShape(QFrame.Shape.HLine)
        layout.addRow(sep) # Auto-cloned decorative widget
        
        layout.addRow(self._clear_btn)
        layout.addRow(self._status_label)

        # 3. Register & Bind
        self._widget_core.register_widget("op", self._op_combo, role=PortRole.INTERNAL, default="Multiply")
        self._widget_core.register_widget("fill_val", self._fill_spin, role=PortRole.INTERNAL, default=1.0)
        self._widget_core.register_widget("status", self._status_label, role=PortRole.DISPLAY, datatype="str", add_to_layout=False)
        
        self._clear_btn.clicked.connect(self.execute)
        self._widget_core.register_widget("clear_btn", self._clear_btn, role=PortRole.INTERNAL, add_to_layout=False, policy=ACTION)
        
        # V6: Declarative visibility for fill value
        self._widget_core.bind_visibility(
            trigger_port="op",
            mapping={"Fill Constant": ["fill_val"]}
        )

        # 4. Mount & Patch
        self.set_content_widget(self._widget_core)
        self._widget_core.patch_proxy()
        self._widget_core.refresh_widget_palettes()
        self.on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if self.is_compute_cancelled():
            return {"output": np.array([])}
        
        op = inputs.get("op", "Multiply")
        fill = float(inputs.get("fill_val", 1.0))
        
        # Simulate heavy work
        time.sleep(0.1)
        
        if op == "Fill Constant":
            result = np.full(10, fill)
        elif op == "Add":
            result = np.arange(10) + fill
        else:
            result = np.arange(10) * fill
            
        return {"output": result}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        # V6: push_display for cosmetic status sync
        self._widget_core.push_display("status", "Computation complete.")
        self.status_updated.emit("Done")

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()
```

---
*This document supersedes all prior V5 rules. Adherence to these contracts guarantees thread safety, undo integrity, and flawless dock mirror synchronization across the Weave ecosystem.*
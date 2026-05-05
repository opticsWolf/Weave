# Weave Custom Node Rules (Contract-First Edition V5)

Condensed reference. Each rule is prescriptive; see the full guide for rationale.

> **Changes from V4.** The framework now distinguishes three widget-write
> pathways (data, stream, display) and resolves binding policy from the
> widget's `MirrorContract` rather than its role alone. Touched
> sections: §5.1 (contract-aware policy resolution note), §6.2 (added
> `ACTION` preset), §6.7 (NEW — action widgets / `SyncButton`), §7.4
> (NEW — direct-call mirror sync for action widgets), §8 (major rewrite
> — three writers, decision table), §8b (NEW — decision table for
> programmatic writes), §11b (NEW — automatic `setEnabled` propagation),
> §16 (pitfall list updated), §17c (NEW — full `SyncButton` action
> node example).
>
> **Migration cheat-sheet (V4 → V5).** If you have V4 nodes that:
> * register `QPushButton` / `SyncButton` widgets and call
>   `apply_port_value("btn_label", "Pause")` to update their text — the
>   framework now auto-applies the `ACTION` policy and you should call
>   the button's own method directly (`btn.set_label("Pause")` or
>   `btn.setText("Pause")`). The mirror picks it up via the contract's
>   `value_signal`.
> * call `WidgetCore.set_port_enabled(...)` to keep mirror panels in
>   sync with disabled buttons — direct `widget.setEnabled(...)` is now
>   sufficient. WidgetCore's event filter listens for
>   `EnabledChange` and emits `port_enabled_changed` automatically.
> * call `apply_port_value("status_label", "Working…")` to update a
>   `QLabel`-based display purely for visual feedback — switch to
>   `push_display("status_label", "Working…")`. It bypasses the eval
>   fence / cache / dispatch but still reaches mirror panels via the
>   widget's own paint signals.

## §1 — Base class

**R1.1** — Pick by latency and trigger:

|   |   |   |
|---|---|---|
|**compute() is…**|**Auto-runs on dirty**|**User-triggered**|
|< 16 ms|`ActiveNode`|`ManualNode`|
|≥ 16 ms|`ThreadedNode`|`ThreadedManualNode`|

**R1.2** — `Manual` variants require the user (or your code) to call `self.execute()`. They also auto-run when an upstream node fires `pulse` into one of their input ports — see §10b.

## §2 — Imports (canonical)

```python
from typing import Any, ClassVar, Dict, List, Optional
from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import QFormLayout

from weave.basenode import (
    NodeState, VerticalSizePolicy, DisabledBehavior,
    ActiveNode, ManualNode,        # if not using a threaded base
)
from weave.threadednodes import ThreadedNode, ThreadedManualNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import (
    BindingPolicy, debounced, TRANSIENT, PASSIVE, STREAM_ONLY, ACTION,
)
```

## §3 — Class declaration

**R3.1** — Decorate every leaf node class with `@register_node`. Never decorate abstract bases.

**R3.2** — Declare these `ClassVar`s explicitly:

```python
@register_node
class MyNode(ThreadedNode):
    node_class:        ClassVar[str]                 = "Category"
    node_subclass:     ClassVar[str]                 = "Subcategory"
    node_name:         ClassVar[Optional[str]]       = "Display Name"
    node_description:  ClassVar[Optional[str]]       = "One-liner."
    node_tags:         ClassVar[Optional[List[str]]] = ["tag1", "tag2"]
    node_icon:         ClassVar[Optional[str]]       = "node"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT
    # FIT for nodes whose UI changes size dynamically; GROW_ONLY (default) otherwise.
```

## §4 — Construction (canonical)

**R4.1** — Always follow this five-step recipe in `__init__`. **Do not** manually wire change signals.

```python
def __init__(self, title: str = "My Node", **kwargs: Any) -> None:
    super().__init__(title=title, **kwargs)

    # 1. Add ports
    self.add_input("x", datatype="float")
    self.add_output("y", datatype="float")

    # 2. Build layout + WidgetCore
    form = QFormLayout()
    form.setContentsMargins(5, 5, 5, 5)
    form.setSpacing(4)
    self._widget_core = WidgetCore(layout=form)
    self._widget_core.set_node(self)

    # 3. Create widgets, place in layout, register with WidgetCore
    self._spin = QDoubleSpinBox()
    form.addRow("X:", self._spin)

    self._widget_core.register_widget(
        "x", self._spin,
        role=PortRole.BIDIRECTIONAL,
        datatype="float",
        default=0.0,
        add_to_layout=False,
    )

    # 4. Mount
    self.set_content_widget(self._widget_core)

    # 5. Patch render proxy & styles
    if hasattr(self._widget_core, 'patch_proxy'):
        self._widget_core.patch_proxy()
    if hasattr(self._widget_core, 'refresh_widget_palettes'):
        self._widget_core.refresh_widget_palettes()
```

**R4.2** — Pass `add_to_layout=False` whenever you placed the widget yourself. The mirror-panel layer relies on the form's row structure to discover labels — placing widgets yourself with explicit `form.addRow("Label:", widget)` or `form.addRow(widget)` (for spanning widgets) is what enables correct layout propagation in dock panels.

## §5 — Ports

**R5.1** — `PortRole` semantics:

|**Role**|**Graph port?**|**Persisted?**|**Reaches compute()?**|**Default policy** |
|---|---|---|---|---|
|`INPUT`|Yes (input)|Yes|Yes (via graph or widget fallback)|`DEFAULT`|
|`OUTPUT`|Yes (output)|Yes|No (it's an output)|`DEFAULT`|
|`BIDIRECTIONAL`|Yes (both)|Yes|Yes (via graph or widget fallback)|`DEFAULT`|
|`DISPLAY`|No|No|No (it's a read-only result)|`TRANSIENT`|
|`INTERNAL`|No|Yes|**Yes** (auto-gathered from widget)|`DEFAULT` *or* `ACTION` (see note)|

**R5.1 (note on INTERNAL).** `INTERNAL` widgets are node-local config — typically a `QComboBox` mode-selector — that must persist across save/load and must reach `compute()`, but should **not** appear as a graph port. The framework auto-gathers their values on the main thread and adds them to the `inputs` dict that `compute()` receives, keyed by the `port_name` you registered. **Do not** call `add_input` for an INTERNAL widget — that would create a graph port. Just `register_widget(name, widget, role=PortRole.INTERNAL, …)` and read `inputs["name"]` inside `compute()`.

**R5.1 (note on contract-driven policy override).** *(NEW in V5)* When a registered widget's `MirrorContract` declares an `action_signal` (e.g. `QPushButton`, `SyncButton`), `WidgetCore` auto-selects the `ACTION` binding policy regardless of the role. This is correct — a button's "value" is a presentation label, not graph state, and must not propagate as a UI edit. See §6.2 / §6.7 for details.

**R5.2** — Datatype names are case-insensitive; **use lowercase** by convention.

**R5.3** — **Registry-Defined Datatypes**: Use these specific strings to match `PortRegistry` identifiers:

- **Primitives**: `generic`, `dummy`, `number`, `float`, `int`, `bool`, `string`
- **Collections**: `collection`, `list`, `tuple`, `set`, `dict`, `json`
- **Binary**: `bytes`
- **Flow Control**: `exec`
- **Scientific**: `ndarray` (Numpy), `dataframe` (Polars)
- **Visuals**: `image` (abstract), `qimage`, `qpixmap`, `pilimage`, `color`
- **System/Logic**: `datetime`, `pathbase`, `filepath`, `dirpath`, `enum`, `regex`, `error`

**R5.4** — Dynamic remove pattern (LIFO order):

```python
spin = self._widget_core.unregister_widget(name)        # severs signals automatically
if spin is not None:
    try:
        self._widget_core.layout().removeRow(spin)
    except Exception:
        pass
self.remove_ports([name], is_output=False)              # plural, takes a list
```

**R5.5** — `remove_ports` is **plural and takes a list**. There is no `remove_port` (singular).

**R5.6** — Cache invalidation on port removal is automatic. Do **not** call `set_dirty("port_removed")` manually.

## §6 — I/O Contracts & Integration Policies

**R6.1** — **Widget classes own their I/O (`MirrorContract`).** Never pass `getter=`, `setter=`, or `change_signal_name=` to `register_widget`.

- Built-in Qt widgets (`QSpinBox`, `QLineEdit`, `QTextEdit`, etc.) are handled automatically by the internal registry.
- For custom widgets, follow §6.5.
- For action widgets (buttons), follow §6.7.
- Only declare an explicit `MirrorContract` if your widget needs custom constructor arguments at clone time, declares an `action_signal`, or wants live `display_properties` mirroring.

**R6.2** — **Nodes own their integration (`BindingPolicy`).** Control how a binding integrates into the node using the `policy=` kwarg in `register_widget`. Defaults are auto-resolved from the resolved `MirrorContract` first, then the role per §5.1.

|**Preset**|**Behavior**|**Typical use**|
|---|---|---|
|`DEFAULT`|Persisted, restored, triggers eval on user edits AND programmatic writes. Accepts streams.|`INPUT`, `OUTPUT`, `BIDIRECTIONAL`, `INTERNAL` (auto)|
|`TRANSIENT`|Computed display. Not saved/restored, never triggers eval. Accepts streams for live previews.|`DISPLAY` (auto)|
|`PASSIVE`|Persisted/restored, but never triggers evaluation when changed.|Manual overrides|
|`STREAM_ONLY`|Equivalent to `TRANSIENT` but semantically explicit for upstream preview receivers.|Custom overrides|
|`ACTION`|Not persisted, never triggers eval, does not accept streams. Auto-applied to widgets whose `MirrorContract` declares an `action_signal`.|Buttons, command surfaces|
|`debounced(ms)`|Like `DEFAULT`, but coalesces user/programmatic edits over `ms` to prevent eval storms.|Rapid text inputs (`QLineEdit`, `QTextEdit`)|

**R6.2 (note on policy resolution order).** *(NEW in V5)* `WidgetCore.register_widget` resolves the policy in this order: **(1)** explicit `policy=` kwarg if given; **(2)** contract-driven — `ACTION` if the widget's `MirrorContract` declares an `action_signal`; **(3)** role-based — `TRANSIENT` for `DISPLAY`, `DEFAULT` for everything else. The contract-driven step is what makes `register_widget("btn", my_button, role=PortRole.INTERNAL)` Just Work without an explicit policy override.

**R6.3** — Use `debounced(300)` for any text input that fires on every keystroke:

```python
self._widget_core.register_widget(
    port_name="text", widget=self._editor, role=PortRole.OUTPUT,
    policy=debounced(300)  # Replaces legacy QTimer logic
)
```

## §6.5 — Custom widgets

**R6.5.1** — Custom widgets **must** expose a USER property for the mirror engine to discover. The supported patterns, in order of preference:

1. **Subclass `CompositeValueWidget`** — inherits a `Property(object, ..., user=True)`, signal blocking, dedup, and the `value_changed` signal. This is the right answer for ~95% of custom widgets.
2. **Declare your own `Property(..., user=True)`** — only if you cannot subclass `CompositeValueWidget` for some reason.
3. **Last resort: declare a full `MirrorContract` with `read_value` / `write_value` / `value_signal`** — only when neither of the above fits.

**R6.5.2** — `CompositeValueWidget` subclass contract — implement exactly three methods:

```python
class MyWidget(CompositeValueWidget):
    def __init__(self, parent=None):
        super().__init__(parent)
        self.line_edit = QLineEdit()
        # ... build inner widgets ...

        # MUST connect every inner-widget change signal to _notify_value_changed.
        # If you skip this, the source widget's edits never propagate to the panel mirror.
        self.line_edit.textChanged.connect(self._notify_value_changed)

    def _read(self) -> Any:
        """Return the widget's current logical value."""
        return self.line_edit.text()

    def _write(self, value: Any) -> None:
        """Push value into inner widgets. Inner signals are auto-blocked."""
        self.line_edit.setText(str(value) if value is not None else "")

    def _internal_signal_sources(self) -> List[QObject]:
        """Inner widgets whose signals to block during programmatic _write()."""
        return [self.line_edit]
```

**R6.5.3** — If your widget takes constructor arguments that must survive cloning into a panel, add a `__mirror__` for **constructor state only**. Value sync is automatic via the inherited USER property — do **not** declare `read_value` / `write_value` / `value_signal`:

```python
class PathPickerWidget(CompositeValueWidget):
    def __init__(self, parent=None, mode="file", filters=None):
        super().__init__(parent)
        self._mode = mode
        self._filters = filters or []
        # ... rest of __init__ ...

    # ... _read, _write, _internal_signal_sources ...

    # Constructor-state cloning ONLY. Value sync is automatic.
    __mirror__ = MirrorContract(
        clone=lambda src, _b: PathPickerWidget(
            mode=src._mode, filters=list(src._filters),
        ),
    )
```

**R6.5.4** — **Pitfalls when writing custom widgets:**

- **Forgot `_notify_value_changed`.** Inner widget signal isn't connected to it → outside world never sees user edits → mirror panels appear dead.
- **Subclass overrides `set_value` directly.** Don't. The base class's `set_value` handles dedup, signal blocking, and emit. Override `_write` instead.
- **Subclass declares its own `value_changed` signal.** Don't. Inherit from `CompositeValueWidget` and use the inherited one.
- **Declared `__mirror__` with explicit `read_value`/`write_value`/`value_signal` while also having a USER property.** The explicit values win — and if any are wrong, sync silently breaks. If you have a USER property, declare `clone` only.
- **Custom widget defined `Property(object, ...)` and overrode `set_value` such that it dedups against an already-updated state.** When the panel mirror calls into the source, the property's setter is invoked — if `set_value` rejects the write because `current == new`, the line edit never updates. Make sure `_read` reflects the _underlying_ state, not a cache that was already advanced by some other path.

## §6.6 — Decorative / structural form widgets

Widgets you place into the node's `QFormLayout` as spanning rows but that have **no port binding** — separators, section headers, custom dividers, hint labels — are reproduced in mirror panels by `MirrorManagerMixin`, which walks the source form row-by-row and clones every spanning widget it finds. This is a separate code path from §6.5 (which covers value-bearing widgets bound to a port).

**R6.6.1** — **Resolution path.** For each unbound spanning widget the manager calls `resolve_mirror_contract(widget)`. If a contract is returned, the manager uses `contract.clone(widget, None)`. If `None` is returned, the manager falls back to a **generic clone**:

|**Source widget**|**Generic fallback (no contract)**|
|---|---|
|`QLabel`|Fresh `QLabel` with text/alignment/word-wrap copied.|
|`QFrame` with `frameShape() ∈ {HLine, VLine}`|Vanilla `QFrame` with frame shape & shadow copied.|
|Anything else|Skipped silently.|

The fallback preserves shape but **loses every custom property** — stylesheets, dynamic Qt properties consulted by `palette_bridge` (`opaque_bg`, etc.), custom paint logic. A custom themed separator that lacks a contract will render correctly in the node body but revert to the default unstyled QFrame in mirror panels. This is the failure mode the procedure below prevents.

**R6.6.2** — **`__mirror__` MUST be a class attribute.** `resolve_mirror_contract` walks `cls.__dict__` and the MRO. A module-level `__mirror__` (i.e. defined at the bottom of the file outside the class body) is invisible to it; the resolver returns `None`, and the manager silently falls back to the generic clone:

```python
class SeparatorLine(QFrame):
    def __init__(self, margin: int = 2, parent=None) -> None:
        super().__init__(parent)
        ...

    # CORRECT — inside the class body. Resolver finds it via cls.__dict__.
    __mirror__ = MirrorContract(
        clone=lambda src, _b: SeparatorLine(margin=src._margin),
    )

# WRONG — module level. Resolver never finds this; mirror panels show
# a vanilla QFrame instead of SeparatorLine.
# __mirror__ = MirrorContract(...)
```

**R6.6.3** — **Capture every constructor argument as `self._foo`.** The clone factory only has access to the source widget instance. Any argument you need to round-trip into the clone must be stored as an attribute in `__init__` — local parameters are gone by the time `clone()` runs:

```python
class SeparatorLine(QFrame):
    def __init__(self, margin: int = 2, parent=None) -> None:
        super().__init__(parent)
        self._margin = margin                   # ← required for the clone lambda
        self.setFrameShape(QFrame.Shape.HLine)
        self.setMinimumHeight((margin * 2) + 2)
        self.setProperty("opaque_bg", True)     # custom theming property

    __mirror__ = MirrorContract(
        clone=lambda src, _b: SeparatorLine(margin=src._margin),
    )
```

Forgetting `self._margin = margin` makes the lambda raise `AttributeError`. The manager catches it, logs a warning, and falls back to the generic clone — visible failure mode is identical to R6.6.2, so check both first.

**R6.6.4** — **Clone-only contract.** Decorative widgets have no port binding and no logical value to mirror. Declare `clone` only — do **not** set `read_value` / `write_value` / `value_signal`. Action-style decorative widgets (clickable banners, toolbar-like rows, etc.) may declare `action_signal` to forward clicks from the mirror back to the source, but most decorative widgets need just `clone`.

**R6.6.5** — **Sanity check.** When a custom decorative widget renders correctly in the node body but reverts to the default style in mirror panels, run this from the Python console or a test:

```python
from weave.panel.mirror_contracts import resolve_mirror_contract

w = MyDecorativeWidget(...)
contract = resolve_mirror_contract(w)
assert contract is not None, \
    "__mirror__ not found — check it's inside the class body, not module-level"

clone = contract.clone(w, None)
assert isinstance(clone, type(w)), \
    "clone factory returned the wrong type"
# Verify any custom properties survived:
assert clone.property("opaque_bg") is True
```

If the first assertion fails, `__mirror__` is misplaced (R6.6.2). If `contract.clone()` raises `AttributeError`, the lambda is reading an attribute that wasn't stored on `self` (R6.6.3).

## §6.7 — Action widgets (buttons, command surfaces) — *NEW in V5*

> An **action widget** is a `QPushButton`, `SyncButton`, or any widget
> whose `MirrorContract` declares an `action_signal` (typically
> `clicked`). Its "value" — the visible label — is a presentation
> string driven by node state, **not** a piece of graph data. Action
> widgets have their own integration story; they are not §6.5 custom
> widgets and they are not §6.6 decorative widgets.

**R6.7.1** — **Use `SyncButton` for any button you want mirrored.** `weave.default_widgets.sync_button.SyncButton` is the framework-supplied action widget and the right default. It declares a `MirrorContract` with `value_signal="label_changed"`, `action_signal="clicked"`, and `display_properties=(("toolTip", "tooltip_changed"), ("icon", "icon_changed"), ("enabled", "enabled_changed"))`. The mirror panel:

- clones the button on the dock panel,
- syncs label changes via `set_label(...)`,
- forwards clicks from the mirror back to the source's `clicked` signal (so node-side `btn.clicked.connect(...)` connections fire from either copy),
- live-syncs tooltip, icon, and enabled state.

It also has a `SEMANTIC_MAP` of common labels (`"Start"`, `"Stop"`, `"Save"`, `"Cancel"`, `"OK"`, `"Pause"`, …) that auto-applies an appropriate icon and color. `SyncButton(initial_text="Pause")` gives you the pause glyph for free.

**R6.7.2** — **Register with `role=PortRole.INTERNAL`.** No explicit policy needed — the contract auto-resolution in §6.2 sees `action_signal` and assigns `ACTION`:

```python
self._btn_run = SyncButton(initial_text="Run")
self._btn_run.clicked.connect(self._on_run)
form.addRow(self._btn_run)
self._widget_core.register_widget(
    "btn_run", self._btn_run,
    role=PortRole.INTERNAL,    # ACTION policy auto-selected; no policy= needed
    add_to_layout=False,
)
```

**R6.7.3** — **Update buttons via their own methods, not `apply_port_value`.** Once the binding is `ACTION`, the framework will not propagate label changes as graph edits — but the canonical, type-safe way to update a button is its own API:

```python
self._btn_run.set_label("Stop")          # SyncButton — also re-tints icon
self._btn_run.setEnabled(False)          # picked up by mirror automatically (§11b)
self._btn_run.setToolTip("Working…")     # picked up via display_properties
```

**Rationale.** Calling `apply_port_value("btn_run", "Stop")` works under V5, but it's overloaded — `apply_port_value` is the *graph-write* path. For an `ACTION` binding it has no graph-state side-effect, but readers of your code have to know that to verify. Direct calls are clearer and reach the mirror panel through the contract's documented channels.

**R6.7.4** — **Custom action widgets.** A bespoke action widget — e.g. a clickable status banner with extra display state — should follow this template:

```python
from PySide6.QtCore import Signal, QEvent
from PySide6.QtWidgets import QPushButton

from weave.panel.mirror_contracts import MirrorContract


class StatusButton(QPushButton):
    label_changed   = Signal(str)
    enabled_changed = Signal(bool)
    icon_changed    = Signal()

    def changeEvent(self, event):
        super().changeEvent(event)
        if event.type() == QEvent.Type.EnabledChange:
            self.enabled_changed.emit(self.isEnabled())

    def set_label(self, text):
        if self.text() != text:
            self.setText(text)
            self.label_changed.emit(text)

    __mirror__ = MirrorContract(
        clone              = lambda src, _b: type(src)(src.text()),
        read_value         = lambda w: w.text(),
        write_value        = lambda w, v: w.set_label(v),
        value_signal       = "label_changed",
        action_signal      = "clicked",
        display_properties = (
            ("enabled", "enabled_changed"),
            ("icon",    "icon_changed"),
        ),
    )
```

The `display_properties` tuples are `(qt_property_name, source_signal_name)` — `qt_property_name` is what the mirror uses to look up `isEnabled` / `setEnabled` (or `text` / `setText`, etc.), and `source_signal_name` is the source-side signal that announces a change.

**R6.7.5** — **Pitfalls with action widgets:**

- **Calling `apply_port_value("btn", "Stop")` while expecting it to trigger `on_ui_change`.** It won't — `ACTION` policy disables both `triggers_eval` and `user_triggers_eval`. This is intentional: button labels are presentation, not state. If your node needs to react to a button click, connect to `btn.clicked`.
- **Calling `apply_port_value("btn", "Stop")` from inside a `compute()` cancel path while a worker is in flight.** Even though `ACTION` policy makes this safe under V5, the cleaner pattern is to update the label from `on_evaluate_finished` / `on_worker_cancelled` callbacks running on the main thread.
- **Forgetting to connect `btn.clicked` to your handler.** The button's own `clicked` signal is what fires regardless of source-or-mirror origin — `wire_action_proxy` in the mirror layer re-emits the mirror's click on the source widget.
- **Declaring a custom action widget without an `action_signal` in its `__mirror__`.** Without `action_signal`, contract-driven policy resolution won't pick `ACTION` and the binding falls back to `DEFAULT` — which in turn means label changes via `apply_port_value` will trigger `on_ui_change`. Either add `action_signal="clicked"` to the contract or pass `policy=ACTION` explicitly at registration.

## §7 — Signals & UI sync

**R7.1** — **Never** manually connect `self._widget_core.value_changed` or `self._widget_core.port_value_written`. `WidgetCore` automatically dispatches policy-driven eval triggers to `self.on_ui_change()`.

**R7.2** — **Override `on_ui_change()` only for structural sync.** If an internal combo box changes which other widgets are visible, override `on_ui_change` so that both user edits and programmatic restores (Undo/Redo, deserialization) re-run the visibility logic:

```python
def on_ui_change(self) -> None:
    # 1. Sync UI visibility based on current values.
    mode = self._widget_core.get_port_value("mode")
    is_arange = (mode == "arange")
    self._label_step.setVisible(is_arange)
    self._spin_step.setVisible(is_arange)
    self._label_num.setVisible(not is_arange)
    self._spin_num.setVisible(not is_arange)

    # 2. Tell WidgetCore to recalculate node bounding box.
    #    The True argument forces an immediate layout pass.
    if hasattr(self._widget_core, 'resume_content_notify'):
        self._widget_core.resume_content_notify(True)

    # 3. Call super to actually trigger graph re-evaluation.
    super().on_ui_change()
```

If the node has no structural sync needs, do not override `on_ui_change` — the base implementation handles eval propagation correctly.

**R7.3** — **Dynamic layout suppression.** Always wrap structural layout changes (adding/removing rows dynamically) in a signal-suppression context. This prevents incomplete structural states from triggering `on_ui_change` eval storms:

```python
with self._widget_core.suppress_signals():
    self._set_dims(new_dims)
```

**R7.4** — **Direct method calls reach mirror panels for action widgets.** *(NEW in V5)* When a widget's `MirrorContract` declares `value_signal` and `display_properties`, the mirror panel listens to those signals on the source widget — **not** on the framework's write path. So calling `btn.set_label("Stop")`, `btn.setEnabled(False)`, or `btn.setToolTip("…")` directly is sufficient; the mirror picks up the change through the contract's declared channels. You do **not** need to route action-widget updates through `apply_port_value` to keep the mirror in sync.

The `enabled` property is special-cased: `WidgetCore.eventFilter` listens for `QEvent.EnabledChange` on every registered widget and emits `port_enabled_changed(port_name, enabled)` automatically. This means direct `setEnabled(...)` works for *any* registered widget, not just action widgets — see §11b.

## §8 — Programmatic widget writes — *substantially revised in V5*

WidgetCore exposes **three** write pathways. Each has different graph side-effects; pick by intent.

|**Method**|**Eval fence**|**Cache**|**Downstream**|**`on_ui_change`?**|**Mirror sync**|**Use when…**|
|---|---|---|---|---|---|---|
|`apply_port_value(name, val)`|acquired|written|propagated|fires (if policy permits)|yes|graph-state write|
|`apply_stream(name, val)`|bypassed|bypassed|bypassed|never|yes (live preview)|preview only (called by framework on upstream stream)|
|`push_display(name, val)`|bypassed|bypassed|bypassed|never|yes (via widget signals)|cosmetic write to your own widget|

### §8.1 — `apply_port_value` (graph-state write)

**R8.1** — Use `apply_port_value()` when you are restoring or driving graph state and want the rest of the graph to react as if the user had edited the widget. Examples: deserialization, undo, "set this input to the value the user just chose in a dialog."

```python
self._widget_core.apply_port_value("threshold", 0.42)
```

**R8.1.1** — `apply_port_value` routes through `MirrorContract.write_value`, manages the C++ type boundary, blocks recursive signals, increments the eval fence, and emits `port_value_written` on the next event-loop tick. The eval-trigger fan-out depends on the binding's policy (see §6.2).

**R8.1.2** — `apply_port_value` accepts a `user_edit: bool = False` keyword argument. **Node code must leave it as `False`.** It is exclusively for panel/mirror infrastructure forwarding a user-initiated edit through the canonical write path. Passing `user_edit=True` from node code will incorrectly tell the undo manager that an internal programmatic write was a user action.

**R8.1.3** — **Do not** use `apply_port_value` on action widgets to update their label (§6.7.3). Even though it is harmless under the `ACTION` policy, direct method calls (`btn.set_label("…")`, `btn.setEnabled(...)`) are the documented path and self-explanatory at the call site.

### §8.2 — `apply_stream` (preview-only)

**R8.2** — `apply_stream(name, val)` writes a value into a registered widget without touching the eval fence, the cache, or downstream propagation. The framework calls it for you in `BaseControlNode.on_upstream_stream` when an upstream node emits a stream frame; you **rarely call it directly**. See §10.

### §8.3 — `push_display` (cosmetic source-side write) — *NEW in V5*

**R8.3** — `push_display(name, val)` is for cosmetic writes the node makes to its own display widgets — status labels, derived progress %, summary readouts. Symmetrical to `apply_stream` (which handles upstream → here previews); `push_display` handles "node updates its own display."

```python
# Inside on_evaluate_finished, on_worker_cancelled, a UI handler, etc.:
self._widget_core.push_display("status", "Working…")
self._widget_core.push_display("progress_text", f"{pct:.1f}%")
```

It bypasses:
- the eval fence (no `_increment_eval_fence`),
- the dataflow cache,
- the policy-driven eval dispatch (no `on_ui_change`),
- downstream propagation.

The widget's own change signal is suppressed during the write, but the resulting Qt property change still reaches mirror panels via the widget's own paint signals — so the mirror stays in sync without any side-effects on dataflow.

**R8.4** — **Updating status labels (`QLabel`).** *(REVISED in V5)* Standard Qt `QLabel`s do not emit a change signal, so `WidgetCore`'s adapter cannot auto-detect their updates. To make a status `QLabel` mirror correctly in dock panels:

1. **Register it.** Track it via `self._widget_core.register_widget("status_name", label, role=PortRole.DISPLAY, add_to_layout=False)`. (This auto-resolves to `TRANSIENT` policy.)
2. **Write via `push_display`.** Update the text by calling `self._widget_core.push_display("status_name", "new text")`. This is the V5 idiom — the V4 recommendation of `apply_port_value` still works but is overkill for a pure display update.

```python
# Cosmetic label update — V5 idiom
self._widget_core.push_display("status", "Ready")

# Avoid for cosmetic updates — incurs fence + cache + dispatch overhead
self._widget_core.apply_port_value("status", "Ready")     # works, but heavy

# Don't — bypasses WidgetCore entirely; mirrors won't update if the
# widget has no change signal.
self._label_status.setText("Ready")
```

## §8b — Decision table: which writer? — *NEW in V5*

> Quick mental model: `apply_port_value` is the *graph-write* path,
> `apply_stream` is the *upstream-preview* path, `push_display` is the
> *cosmetic-write* path. Match writer to intent.

|**Situation**|**Use**|
|---|---|
|Restoring widget state during deserialization / undo|`apply_port_value`|
|"Set this input to a value chosen via a dialog"|`apply_port_value`|
|Forwarding a user edit from a sibling widget into the canonical state widget|`apply_port_value` (`user_edit=True` is for the framework only)|
|Setting an output widget's value from `compute()` results in `on_evaluate_finished`|`apply_port_value` (so downstream listeners see it as graph state)|
|Updating a status `QLabel` to "Working…" / "Ready" / "Done"|`push_display`|
|Updating a derived progress `QLabel` ("47.3%")|`push_display`|
|Updating a button label ("Start" → "Pause")|`btn.set_label(...)` (direct)|
|Disabling a button while a worker runs|`btn.setEnabled(False)` (direct, picked up by event filter — §11b)|
|Receiving a streamed preview frame from upstream|done by framework via `on_upstream_stream` → `apply_stream`|
|Re-emitting a transformed stream from a sync transformer|`emit_stream` (§10.4)|

## §9 — `compute()` contract

**R9.1** — Signature: `def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:`

**R9.2** — Read every input via `inputs[port_name]`. The framework merges, in this order:

1. **Graph input ports** (`add_input` / `add_output`). For each input port, the value comes from the connected upstream trace. If unconnected, an `INPUT` or `BIDIRECTIONAL` widget bound to the same name supplies a fallback.
2. **`INTERNAL` widget bindings.** Anything registered as `PortRole.INTERNAL` is read off the main thread and added under its `port_name`. Upstream graph data wins if both happen to share a name.

`OUTPUT` and `DISPLAY` widgets are intentionally **not** gathered — `OUTPUT` is producer-side state, `DISPLAY` is read-only. **Action widgets** (buttons; binding policy `ACTION`) are also not gathered, because their value is a presentation label rather than graph data.

**R9.3** — **Never** access Qt objects inside `ThreadedNode.compute()`. The worker runs off the main thread and Qt widget access from anywhere else is undefined behaviour. The framework hands you a snapshot in `inputs` for exactly this reason.

The two ways to get a non-graph parameter into `inputs`:

- **Recommended (config widget, no graph port):** register the widget with `role=PortRole.INTERNAL`. The framework gathers it automatically. No `add_input` call. No `_auto_disable` flag. Good for mode-selectors, file pickers, anything that's "node-local config."
- **Legacy / explicit (was needed before V4):** call `add_input("name")` and `register_widget("name", widget, role=PortRole.INPUT, …)`, then either leave the port visible on the node or hide it with `self.inputs[-1]._auto_disable = True`. This still works and is the right choice if you also want the parameter to be overridable via a graph connection.

**R9.4** — **Never** call `set_dirty()` inside `compute()`.

**R9.5** — Return a `dict` keyed by output port name.

**R9.6** — **Main-thread completion hook.** Override `on_evaluate_finished()` to emit custom signals to external UI. Always call `super()` first so the node finishes resolving:

```python
def on_evaluate_finished(self) -> None:
    super().on_evaluate_finished()        # MUST be first
    val = self._get_cached_value("my_port")
    if val is not None:
        self.value_changed.emit(val)
```

## §10 — Streaming previews

> Streaming gives downstream nodes a live look at intermediate results during a long compute. The canonical value still arrives through the normal eval path when `compute()` finishes — streaming is **preview, never truth**.

**R10.1** — Check cancellation at chunk boundaries inside `compute()`:

```python
for i in range(N):
    if self.is_compute_cancelled():
        return {"out": partial}
```

**R10.2** — **Emit a stream.** `emit_stream` lives on `BaseControlNode` — every node has it, not just `ThreadedNode`. Safe to call from any thread; the dispatcher bounces it to the main thread via a queued connection.

Signature: `def emit_stream(self, port_name: str, value: Any, throttle_ms: Optional[int] = None) -> None`

```python
# Inside compute() (worker thread is fine):
accumulated_text += chunk
self.emit_stream("text", accumulated_text)            # default throttle ~50ms (~20fps)
self.emit_stream("text", accumulated_text, 100)       # custom throttle
self.emit_stream("text", accumulated_text, 0)         # no throttle (caller paces)
```

A `ThreadedNode` additionally gates dispatch on `_is_computing`, so frames from a cancelled or already-finished worker never leak.

**R10.3** — **Receive a stream.** Default behaviour: `BaseControlNode.on_upstream_stream` writes the value into the bound widget via `WidgetCore.apply_stream`, honoring `BindingPolicy.accepts_stream`. Override only when you need to transform or aggregate:

```python
def on_upstream_stream(self, port_name: str, value: Any) -> None:
    if port_name == "data":
        preview_text = self._build_display_text(value)
        self._widget_core.apply_stream("display", preview_text)
    else:
        super().on_upstream_stream(port_name, value)
```

**R10.4** — **Sync transformer pattern.** Because `emit_stream` is on every node, you can build a sync stream-in / stream-out node — no worker, no `compute()` needed for the streaming half — by overriding `on_upstream_stream` and calling `self.emit_stream(...)` on an output port. The classic example is an LLM token stream → markdown parser → display chain:

```python
class MarkdownNode(ActiveNode):
    def __init__(self, ...):
        super().__init__(...)
        self._stream_buffer = ""

    def on_upstream_stream(self, port_name: str, value: Any) -> None:
        if port_name != "text":
            super().on_upstream_stream(port_name, value)
            return
        self._stream_buffer += str(value)
        html = self._render_markdown(self._stream_buffer)
        # Tokens are already paced upstream; pass throttle_ms=0 so we
        # don't drop the user's last fragment.
        self.emit_stream("rendered", html, throttle_ms=0)

    def compute(self, inputs):
        # When the upstream worker finishes, this runs over the canonical
        # full text; the streamed previews are replaced everywhere.
        self._stream_buffer = ""
        return {"rendered": self._render_markdown(inputs.get("text", ""))}
```

**R10.5** — **Throttling.** `emit_stream` defaults to `_stream_min_interval_ms = 50` (about 20 fps), tracked per-port. Tune by setting `self._stream_min_interval_ms = N` in `__init__`, or override per-call with `throttle_ms=`. Pass `throttle_ms=0` to bypass throttling for one call (useful when the upstream stream is already paced and you don't want to drop the tail).

**R10.6** — **Local listeners.** A `node_streamed = Signal(str, object)` is emitted on the node alongside downstream dispatch. Body widgets and dock-panel mirrors subscribe to this — you generally don't need to.

**R10.7** — **Cross-thread local UI updates.** *(Pattern callout, V5)* When a `compute()` running on the worker thread needs to update a *local* widget (the node's own progress bar, status label, etc.) at high frequency without going through the graph, declare a `Signal` on the node and connect it to a main-thread `Slot`. This is independent of `emit_stream` (which is for downstream propagation):

```python
class CountdownTimerNode(ThreadedManualNode):
    progress_updated = Signal(float, float)  # (remaining_s, progress_0_to_1)

    def __init__(self, **kw):
        super().__init__(**kw)
        # ... build widgets ...
        self.progress_updated.connect(self._on_live_update)

    def compute(self, inputs):
        while self._timer_state == "RUNNING":
            # ... compute remaining + progress ...
            self.emit_stream("progress", progress)        # downstream
            self.progress_updated.emit(remaining, progress)  # local UI
            time.sleep(0.05)

    @Slot(float, float)
    def _on_live_update(self, remaining, progress):
        self._widget_core.push_display("status", self._format(remaining))
        self._progress_bar.setValue(int(progress * 1000))
```

The cross-thread signal is auto-queued by Qt; you do not need to mark it explicitly. Inside the slot, prefer `push_display` (§8.3) for cosmetic widget updates.

## §10b — Edge-trigger pulses (cross-node "go" signals)

> A pulse is a one-shot event that travels along a graph edge — separate from value flow. Use it when one node needs to _kick off_ another without (or in addition to) sending data.

**R10b.1** — **Emit a pulse.** `pulse` lives on `BaseControlNode` and shares the streaming bouncer, so it's also safe to call from any thread:

```python
def pulse(self, port_name: str, payload: Any = None) -> None
```

```python
# Inside execute() or compute() or anywhere:
self.pulse("done")                             # void trigger
self.pulse("done", payload=True)               # boolean trigger
self.pulse("done", payload={"reason": "ok"})   # arbitrary payload
```

Pulses are **not** throttled — they are discrete events, not preview frames.

**R10b.2** — **Receive a pulse.** Override `on_pulse(port_name, sender, payload)` on the receiving node. Defaults:

|**Receiver class**|**Default on_pulse**|
|---|---|
|`BaseControlNode` / `ActiveNode` / `ThreadedNode`|`self.set_dirty(f"pulse:{port_name}")` — the node will re-evaluate next tick.|
|`ManualNode` / `ThreadedManualNode`|`self.execute()` — runs the manual/threaded compute as if the user clicked the trigger button.|

So a pulse from `Button.outputs["done"]` to `SaveNode.inputs["go"]` (where `SaveNode` is a `ThreadedManualNode`) automatically starts the save worker. No extra wiring code.

**R10b.3** — **Custom logic.** Override `on_pulse` if you only want certain ports to fire execution, or if the payload should drive different behaviour:

```python
def on_pulse(self, port_name: str, sender, payload: Any = None) -> None:
    if port_name == "abort":
        self.cancel_compute()
        return
    if payload is False:
        return
    super().on_pulse(port_name, sender, payload)   # falls through to default
```

**R10b.4** — **Local listener.** A `node_pulsed = Signal(str, object)` is emitted on the node alongside downstream dispatch — same pattern as `node_streamed`.

## §11 — Node state

**R11.1** — Read state via `self.state`.

**R11.2** — Change state programmatically with `self.set_state(NodeState.…)`.

**R11.3** — **Never** call `self.set_state(NodeState.COMPUTING)`. It is reserved for `ThreadedNode`'s internal pulse mechanism.

## §11b — Auto-mirroring of `setEnabled` — *NEW in V5*

`WidgetCore.eventFilter` listens for `QEvent.EnabledChange` on every registered widget and re-emits `port_enabled_changed(port_name, enabled)`. Mirror panels listen to that signal — so direct `widget.setEnabled(...)` calls reach the dock panel without any further node-side plumbing.

**R11b.1** — **Use direct calls.** `self._spin_x.setEnabled(False)`, `self._btn_run.setEnabled(True)`, etc. — they propagate to mirrors automatically.

**R11b.2** — **`set_port_enabled` is now a thin convenience wrapper.** It just calls `binding.widget.setEnabled(...)`. Use it when you have a port name but not a widget reference; otherwise direct calls are equivalent.

**R11b.3** — **Pulse implications.** Toggling enabled state during `on_ui_change` is fine — it doesn't recurse. The `EnabledChange` event filter only emits the framework signal; it does not schedule another `on_ui_change`.

## §12 — Eval fence

**R12.1** — Standard widget writes go through `apply_port_value()` — fence handling is built in. Do not touch the fence yourself for these. `push_display` and `apply_stream` deliberately bypass the fence; do not pair them with manual fence calls.

**R12.2** — If you dispatch your own asynchronous work that should hold up undo macro closure, balance every increment with a decrement using `try` / `finally`:

```python
self._increment_eval_fence()
try:
    self._do_async_thing(on_done=self._decrement_eval_fence)
except Exception:
    self._decrement_eval_fence()
    raise
```

## §13 — Undo capture (mostly automatic)

**R13.1** — The framework auto-captures every user edit as a `WidgetValueCommand` — including edits made from a mirror panel (which travel through `apply_port_value(..., user_edit=True)` internally). **Do not push these manually.**

**R13.2** — Consecutive edits to the same port within 600 ms merge into one undo step automatically.

**R13.3** — Programmatic writes from node code (`apply_port_value` without `user_edit`) emit `port_value_written` and are **not** captured by undo. This is correct: they are state-restoration events, not user actions.

**R13.4** — Streams, pulses, and `push_display` writes are **not** undoable. Streams are previews (not truth); pulses are events (not state); `push_display` is cosmetic.

## §14 — Serialisation (override only for dynamic structure)

**R14.1** — `BaseControlNode.get_state()` already handles position, ports, widget values, and dataflow metadata. Override only if your node has dynamic structure or non-widget custom state.

**R14.2** — When overriding, capture structural metadata needed to rebuild in `get_state()`. In `restore_state()`, rebuild structure BEFORE applying widget values. Always wrap the widget-restoration block in `with self._widget_core.suppress_signals():` to prevent spurious re-evaluations and false undo history generation during load.

```python
def restore_state(self, state: Dict[str, Any]) -> None:
    # 1. Rebuild dynamic structure
    self._rebuild_dynamic_ports(state.get("my_structure_data"))

    # 2. Restore widget values silently
    with self._widget_core.suppress_signals():
        super().restore_state(state)
```

**R14.3** — *(V5 note)* Bindings whose policy has `persist=False` are **not** included in `get_state()` and are skipped on `set_state()`. This applies to all `DISPLAY` bindings (`TRANSIENT` policy), action widgets (`ACTION` policy), and any binding you marked `STREAM_ONLY`. If you have a button whose label encodes important node state, encode that state in a separate persisted member and rebuild the label in `on_ui_change` / `restore_state`.

## §15 — Cleanup

**R15.1** — Always call `super().cleanup()` **last**. Forgetting it causes ghost-signal segfaults.

```python
def cleanup(self) -> None:
    self.cancel_compute()        # ThreadedNode-specific
    self._pending_text = None    # node-specific teardown
    super().cleanup()            # MUST be last
```

## §16 — Pitfall checklist

Items that catch new authors most often, in priority order:

- [ ] **`QComboBox` / config widget edits don't reach `compute()`?** Register it as `PortRole.INTERNAL` (recommended) **or** declare a matching `add_input` with `role=PortRole.INPUT`. Forgetting both means the widget exists, the user can edit it, but nothing reaches the worker. (R5.1, R9.3)
- [ ] **No `add_input` call for an INTERNAL widget.** `INTERNAL` is auto-gathered by name; calling `add_input` would create an extra graph port. (R9.3)
- [ ] **Button is registered but `apply_port_value("btn", "Stop")` doesn't trigger `on_ui_change`?** *(NEW in V5)* That's intentional — buttons auto-resolve to `ACTION` policy via their `MirrorContract`'s `action_signal`. Update buttons via direct method calls (`btn.set_label(...)`, `btn.setEnabled(...)`) and connect to `btn.clicked` for the actual action. (§6.7)
- [ ] **`ThreadedManualNode` worker gets cancelled the moment you start it?** *(NEW in V5)* Almost always: a button update via `apply_port_value` under `DEFAULT` policy fired `on_ui_change` → `set_dirty` → cancelled the worker. Either use `SyncButton` (auto-resolves to `ACTION`), or pass `policy=ACTION` explicitly when registering the button. (§6.7.5)
- [ ] **Status `QLabel` not updating in mirror panel?** *(REVISED in V5)* Register it with `role=PortRole.DISPLAY` and update it via `push_display("status", "…")`. Direct `setText` won't reach the mirror because `QLabel` has no change signal. (R8.4)
- [ ] **Disabled state of a registered widget doesn't propagate to the mirror?** *(NEW in V5)* If your widget is registered with WidgetCore, `setEnabled(...)` propagates automatically via the `EnabledChange` event filter. If it isn't propagating, the widget probably isn't registered at all. (§11b)
- [ ] Custom widget subclasses `CompositeValueWidget` AND connects every inner-widget change signal to `_notify_value_changed`. (§6.5)
- [ ] Custom widget with constructor args declares `__mirror__` with `clone` only — not `read_value` / `write_value` / `value_signal`. (§6.5.3)
- [ ] **Custom action widget's mirror doesn't forward clicks?** Make sure its `__mirror__` declares `action_signal="clicked"` (or whatever your widget emits). Without it, the mirror clones but click forwarding is dead. (§6.7.4)
- [ ] **Decorative form widgets (separators, dividers, custom labels) declare `__mirror__` as a class attribute (not module-level) and store every `__init__` arg on `self` so the clone lambda can read it back. Otherwise mirror panels silently fall back to a vanilla `QFrame` / `QLabel`.** (§6.6)
- [ ] No Qt access inside `ThreadedNode.compute()`. (R9.3)
- [ ] **Pick the right writer** *(NEW in V5)*: `apply_port_value` for graph state, `push_display` for cosmetic display updates, direct method calls for action widgets. Never `widget.setValue()` directly on a registered data widget. (§8b)
- [ ] Node code never passes `user_edit=True` to `apply_port_value`. (R8.1.2)
- [ ] `with self._widget_core.suppress_signals():` used when dynamically adding/removing rows or batch restoring state. (R7.3, R14.2)
- [ ] `debounced(ms)` instead of QTimers for rapid inputs. (R6.3)
- [ ] `emit_stream` for previews from `compute()`; `on_upstream_stream` to receive. Sync transformers also welcome — no worker required. (§10)
- [ ] **High-frequency local UI updates from `compute()`** *(NEW in V5)*: declare a custom `Signal` on the node and connect to a main-thread `Slot`. Inside the slot, use `push_display` for label/text updates. (§10.7)
- [ ] `pulse` / `on_pulse` for cross-node "go" signals. Pulsing into a `ManualNode` / `ThreadedManualNode` auto-fires its `execute()`. (§10b)
- [ ] No manual `NodeState.COMPUTING`. (R11.3)
- [ ] Every `_increment_eval_fence` paired with `_decrement_eval_fence` in `try`/`finally`. (R12.2)
- [ ] `super().cleanup()` always last. (R15.1)

## §17 — Minimal reference node (Contract-First)

```python
import numpy as np
from typing import Any, ClassVar, Dict, List, Optional
from PySide6.QtCore import Signal
from PySide6.QtWidgets import QComboBox, QDoubleSpinBox, QFormLayout, QSpinBox, QLabel

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import debounced


@register_node
class DemoRangeNode(ThreadedNode):
    array_changed = Signal(object)

    node_class:        ClassVar[str]                 = "Demo"
    node_subclass:     ClassVar[str]                 = "Generator"
    node_name:         ClassVar[Optional[str]]       = "Demo Range"
    node_description:  ClassVar[Optional[str]]       = "Threaded 1-D range generator."
    node_tags:         ClassVar[Optional[List[str]]] = ["demo", "range", "numpy"]
    node_icon:         ClassVar[Optional[str]]       = "range"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Demo Range", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Graph ports — these are user-overridable from upstream.
        self.add_input("start", datatype="float")
        self.add_input("stop",  datatype="float")
        self.add_input("step",  datatype="float")
        self.add_output("array", datatype="ndarray")

        # 2. Layout + WidgetCore
        form = QFormLayout(); form.setContentsMargins(5, 5, 5, 5); form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. INTERNAL: mode selector (no graph port — auto-gathered from
        #    the widget into compute()'s inputs dict under "mode").
        self._combo_mode = QComboBox()
        for label, val in (("Arange", "arange"), ("Linspace", "linspace")):
            self._combo_mode.addItem(label, userData=val)
        form.addRow("Mode:", self._combo_mode)
        self._widget_core.register_widget(
            "mode", self._combo_mode,
            role=PortRole.INTERNAL,        # ← NOT a graph port; no add_input needed
            datatype="str", default="arange", add_to_layout=False,
        )

        # 4. BIDIRECTIONAL: numeric parameters
        self._spin_start = QDoubleSpinBox(); self._spin_start.setRange(-1e9, 1e9)
        form.addRow("Start:", self._spin_start)
        self._widget_core.register_widget(
            "start", self._spin_start, role=PortRole.BIDIRECTIONAL,
            datatype="float", default=0.0, add_to_layout=False,
        )

        self._spin_stop = QDoubleSpinBox(); self._spin_stop.setRange(-1e9, 1e9); self._spin_stop.setValue(10.0)
        form.addRow("Stop:", self._spin_stop)
        self._widget_core.register_widget(
            "stop", self._spin_stop, role=PortRole.BIDIRECTIONAL,
            datatype="float", default=10.0, add_to_layout=False,
        )

        # debounced policy on a spinbox prevents firing 100x while sliding
        self._spin_step = QDoubleSpinBox(); self._spin_step.setRange(1e-9, 1e9); self._spin_step.setValue(1.0)
        self._label_step = QLabel("Step:")
        form.addRow(self._label_step, self._spin_step)
        self._widget_core.register_widget(
            "step", self._spin_step, role=PortRole.BIDIRECTIONAL,
            datatype="float", default=1.0, add_to_layout=False,
            policy=debounced(50),
        )

        # "num" is INTERNAL — only relevant when mode == "linspace", no point
        # exposing it as a graph input.
        self._spin_num = QSpinBox(); self._spin_num.setRange(2, 1_000_000); self._spin_num.setValue(50)
        self._label_num = QLabel("Num:")
        form.addRow(self._label_num, self._spin_num)
        self._widget_core.register_widget(
            "num", self._spin_num, role=PortRole.INTERNAL,
            datatype="int", default=50, add_to_layout=False,
        )

        # 5. Mount & patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        # Initial UI sync
        self.on_ui_change()

    def on_ui_change(self) -> None:
        """Structural sync: show the right config widget for the current mode."""
        mode = self._widget_core.get_port_value("mode")
        is_arange = (mode == "arange")

        self._label_step.setVisible(is_arange)
        self._spin_step.setVisible(is_arange)
        self._label_num.setVisible(not is_arange)
        self._spin_num.setVisible(not is_arange)

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

        super().on_ui_change()  # tells graph to mark dirty & evaluate

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if self.is_compute_cancelled():
            return {"array": np.empty(0)}

        # "mode" and "num" arrive in inputs because they are INTERNAL widgets,
        # auto-gathered on the main thread before the worker starts.
        mode  = inputs.get("mode", "arange")
        start = float(inputs.get("start", 0.0))
        stop  = float(inputs.get("stop", 10.0))

        if mode == "arange":
            step = float(inputs.get("step", 1.0)) or 1.0
            arr = np.arange(start, stop, step)
        else:
            num = max(2, int(inputs.get("num", 50)))
            arr = np.linspace(start, stop, num)

        return {"array": arr}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        result = self._get_cached_value("array")
        if result is not None:
            self.array_changed.emit(result)

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()
```

## §17b — Streaming pipeline reference (LLM → markdown → display)

A complete sync-transformer chain that demonstrates `emit_stream`, `on_upstream_stream`, and `pulse` in one place. Source nodes:

```python
class LLMNode(ThreadedNode):
    """Producer: streams tokens from a worker."""
    node_class = "AI"; node_name = "LLM"

    def __init__(self, title="LLM", **kw):
        super().__init__(title=title, **kw)
        self._stream_min_interval_ms = 30   # ~33 fps cap
        self.add_input("prompt", datatype="string")
        self.add_output("text", datatype="string")

    def compute(self, inputs):
        chunks = []
        for tok in self._iter_llm(inputs.get("prompt", "")):
            if self.is_compute_cancelled(): break
            chunks.append(tok)
            self.emit_stream("text", tok)   # one token per emit
        return {"text": "".join(chunks)}

    def _iter_llm(self, prompt): ...        # your client


class MarkdownNode(ActiveNode):
    """Sync transformer: token stream in, html stream out. No worker."""
    node_class = "Format"; node_name = "Markdown"

    def __init__(self, title="Markdown", **kw):
        super().__init__(title=title, **kw)
        self._stream_buffer = ""
        self.add_input("text", datatype="string")
        self.add_output("rendered", datatype="string")

    def on_upstream_stream(self, port_name, value):
        if port_name != "text":
            super().on_upstream_stream(port_name, value); return
        self._stream_buffer += str(value)
        self.emit_stream("rendered", self._render(self._stream_buffer), throttle_ms=0)

    def compute(self, inputs):                   # canonical pass at the end
        self._stream_buffer = ""
        return {"rendered": self._render(inputs.get("text", ""))}

    @staticmethod
    def _render(text): ...                       # your renderer


class DisplayNode(ActiveNode):
    """Default on_upstream_stream is enough — writes value into the bound
    display widget via WidgetCore.apply_stream."""
    node_class = "Display"; node_name = "Markdown Viewer"

    def __init__(self, title="MD Viewer", **kw):
        super().__init__(title=title, **kw)
        self.add_input("rendered", datatype="string")
        # ... register a QTextEdit on "rendered" with role=PortRole.DISPLAY ...

    def compute(self, inputs):
        return {"out": inputs.get("rendered", "")}
```

Pulse-trigger chain:

```python
class GenerateButton(ManualNode):
    def __init__(self, title="Generate", **kw):
        super().__init__(title=title, **kw)
        self.add_output("done", datatype="bool")

    def execute(self):
        super().execute()
        self.pulse("done", payload=True)         # wake downstream

    def compute(self, inputs):
        return {"done": True}


class SaveNode(ThreadedManualNode):
    """Inherits ManualNode-style on_pulse → execute() automatically."""
    def __init__(self, title="Save", **kw):
        super().__init__(title=title, **kw)
        self.add_input("payload", datatype="generic")
        self.add_input("go", datatype="bool")    # this is the pulse target
        self.add_output("saved_path", datatype="filepath")

    def compute(self, inputs):
        path = "/tmp/out.txt"
        with open(path, "w") as f:
            f.write(str(inputs.get("payload")))
        return {"saved_path": path}
```

Wiring: connect `LLMNode.text → MarkdownNode.text → DisplayNode.rendered` for the streaming pipeline; connect `GenerateButton.done → SaveNode.go` for the pulse trigger. No extra glue code — the framework handles both.

## §17c — Reference action node: countdown timer with mirrored buttons — *NEW in V5*

A complete `ThreadedManualNode` that demonstrates every action-widget rule in one place: `SyncButton` registration, `ACTION`-policy auto-resolution, direct `set_label` / `setEnabled` calls, `push_display` for the status label, cross-thread `Signal` for live UI updates, and `emit_stream` for downstream previews.

```python
import time
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Qt, Signal, Slot
from PySide6.QtWidgets import (
    QDoubleSpinBox, QFormLayout, QFrame, QProgressBar, QLabel,
)

from weave.threadednodes import ThreadedManualNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.basenode import VerticalSizePolicy
from weave.widgetcore.binding_policy import debounced
from weave.default_widgets.sync_button import SyncButton


@register_node
class CountdownTimerNode(ThreadedManualNode):
    """Manual threaded countdown timer with mirrored Start/Pause/Stop buttons."""

    # Cross-thread signal for high-frequency local UI updates from
    # the worker (§10.7). Independent of emit_stream.
    progress_updated = Signal(float, float)

    node_class:        ClassVar[str]                 = "Demo"
    node_subclass:     ClassVar[str]                 = "Utility"
    node_name:         ClassVar[Optional[str]]       = "Countdown Timer"
    node_description:  ClassVar[Optional[str]]       = "Smooth timer with pause/resume."
    node_tags:         ClassVar[Optional[List[str]]] = ["timer", "countdown", "manual"]
    node_icon:         ClassVar[Optional[str]]       = "timer"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Countdown Timer", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self._timer_state: str = "IDLE"   # IDLE | RUNNING | PAUSED

        # 1. Graph ports
        self.add_input("duration", datatype="float")
        self.add_output("remaining", datatype="float")
        self.add_output("progress",  datatype="float")
        self.add_output("finished",  datatype="bool")

        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Duration input — DEFAULT policy (data-bound), debounced.
        self._spin_duration = QDoubleSpinBox()
        self._spin_duration.setRange(0.1, 3600.0)
        self._spin_duration.setValue(10.0)
        self._spin_duration.setSuffix(" s")
        form.addRow("Duration:", self._spin_duration)
        self._widget_core.register_widget(
            "duration", self._spin_duration,
            role=PortRole.BIDIRECTIONAL, datatype="float",
            default=10.0, add_to_layout=False,
            policy=debounced(300),
        )

        form.addRow(QFrame(frameShape=QFrame.Shape.HLine,
                           frameShadow=QFrame.Shadow.Sunken))

        # 4. Status label — DISPLAY role → TRANSIENT policy. Updated
        #    via push_display so cosmetic changes don't hit the eval
        #    pipeline.
        self._label_status = QLabel("Idle")
        self._label_status.setAlignment(Qt.AlignmentFlag.AlignCenter)
        form.addRow("Status:", self._label_status)
        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, datatype="str",
            add_to_layout=False,
        )

        # 5. Progress bar — pure local widget (not registered here for
        #    brevity; declare a MirrorContract on a subclass if you
        #    want it in the dock panel).
        self._progress_bar = QProgressBar()
        self._progress_bar.setRange(0, 1000)
        self._progress_bar.setTextVisible(False)
        self._progress_bar.setFixedHeight(8)
        form.addRow(self._progress_bar)

        form.addRow(QFrame(frameShape=QFrame.Shape.HLine,
                           frameShadow=QFrame.Shadow.Sunken))

        # 6. Buttons — SyncButton declares action_signal in its
        #    MirrorContract, so registering with role=INTERNAL
        #    auto-resolves to ACTION policy. No policy= override
        #    needed; label changes never trigger on_ui_change so the
        #    worker is never accidentally cancelled.
        self._btn_start_pause = SyncButton(initial_text="Start")
        self._btn_start_pause.clicked.connect(self._on_start_pause)
        form.addRow(self._btn_start_pause)
        self._widget_core.register_widget(
            "btn_start_pause", self._btn_start_pause,
            role=PortRole.INTERNAL, add_to_layout=False,
        )

        self._btn_stop = SyncButton(initial_text="Stop")
        self._btn_stop.setEnabled(False)
        self._btn_stop.clicked.connect(self._on_stop)
        form.addRow(self._btn_stop)
        self._widget_core.register_widget(
            "btn_stop", self._btn_stop,
            role=PortRole.INTERNAL, add_to_layout=False,
        )

        # 7. Mount + patch + cross-thread wiring
        self.set_content_widget(self._widget_core)
        self.progress_updated.connect(self._on_live_update)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        self.on_ui_change()

    # ─── UI sync ──────────────────────────────────────────────────

    def on_ui_change(self) -> None:
        """Reflect 'duration' in the status label when IDLE."""
        if self._timer_state == "IDLE":
            val = self._widget_core.get_port_value("duration")
            if val is not None:
                self._set_status(self._format_time(float(val)))
        super().on_ui_change()

    def _on_start_pause(self) -> None:
        if self._timer_state == "IDLE":
            self._timer_state = "RUNNING"
            self._update_buttons()
            self.execute()
        elif self._timer_state == "RUNNING":
            self._timer_state = "PAUSED"
            self._update_buttons()
        elif self._timer_state == "PAUSED":
            self._timer_state = "RUNNING"
            self._update_buttons()

    def _on_stop(self) -> None:
        if self._timer_state in ("RUNNING", "PAUSED"):
            self._timer_state = "IDLE"
            self._update_buttons()

    def _update_buttons(self) -> None:
        """Direct method calls reach the mirror panel via the
        SyncButton MirrorContract (§7.4)."""
        if self._timer_state == "IDLE":
            self._btn_start_pause.set_label("Start")
            self._btn_stop.setEnabled(False)
            self._spin_duration.setEnabled(True)
            self._progress_bar.setValue(0)
            self.on_ui_change()
        elif self._timer_state == "RUNNING":
            self._btn_start_pause.set_label("Pause")
            self._btn_stop.setEnabled(True)
            self._spin_duration.setEnabled(False)
        elif self._timer_state == "PAUSED":
            # "Play" hits the SEMANTIC_MAP — gets the play icon free.
            self._btn_start_pause.set_label("Play")
            self._btn_stop.setEnabled(True)
            self._spin_duration.setEnabled(False)
            self._set_status("Paused")

    # ─── Helpers ──────────────────────────────────────────────────

    @staticmethod
    def _format_time(seconds: float) -> str:
        mins, secs = divmod(seconds, 60)
        return f"{int(mins):02d}:{secs:05.2f} left"

    def _set_status(self, text: str) -> None:
        # push_display: cosmetic write, no fence / cache / eval (§8.3)
        self._widget_core.push_display("status", text)

    @Slot(float, float)
    def _on_live_update(self, remaining: float, progress: float) -> None:
        if self._timer_state == "RUNNING":
            self._set_status(self._format_time(remaining))
            self._progress_bar.setValue(int(progress * 1000))

    # ─── compute (worker thread) ──────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        duration = float(inputs.get("duration", 10.0))
        elapsed = 0.0
        last = time.perf_counter()

        while True:
            if self.is_compute_cancelled():
                return {}
            if self._timer_state == "IDLE":
                self.progress_updated.emit(duration, 0.0)
                return {"remaining": duration, "progress": 0.0, "finished": False}

            now = time.perf_counter(); delta = now - last; last = now

            if self._timer_state == "RUNNING":
                elapsed += delta
                remaining = max(0.0, duration - elapsed)
                progress  = min(1.0, elapsed / duration) if duration > 0 else 1.0

                self.emit_stream("remaining", remaining, throttle_ms=0)
                self.emit_stream("progress",  progress,  throttle_ms=0)
                self.progress_updated.emit(remaining, progress)

                if elapsed >= duration:
                    return {"remaining": 0.0, "progress": 1.0, "finished": True}

            time.sleep(0.05)

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        if self._timer_state == "RUNNING" and self._get_cached_value("finished"):
            self._timer_state = "IDLE"
            self._set_status("Finished ✓")
            self._progress_bar.setValue(1000)
            self._update_buttons()

    def cleanup(self) -> None:
        self.cancel_compute()
        try:
            self.progress_updated.disconnect(self._on_live_update)
        except RuntimeError:
            pass
        super().cleanup()
```

Things to notice:

1. **`SyncButton` + `role=INTERNAL` is enough.** No explicit `policy=ACTION` — the framework sees `action_signal="clicked"` in the contract and picks `ACTION` automatically.
2. **No `apply_port_value` for buttons.** Direct `set_label` / `setEnabled` calls reach the mirror panel via the `MirrorContract`'s `value_signal` and `display_properties` channels.
3. **Status label uses `push_display`.** Cosmetic writes don't perturb the eval pipeline.
4. **Cross-thread `progress_updated` for local UI.** `emit_stream` handles the downstream, the custom signal handles the local widget refresh.
5. **`compute()` reads `self._timer_state` directly.** This is safe because `_timer_state` is a plain Python string mutated only on the main thread; the worker reads it cooperatively. For shared mutable state, use `threading.Event` or a queue instead.

## §18 — Minimal reference custom widget

A complete `CompositeValueWidget` subclass with constructor state. Demonstrates every requirement from §6.5 in one place.

```python
from typing import Any, List, Optional
from PySide6.QtCore import QObject
from PySide6.QtWidgets import QHBoxLayout, QLineEdit, QPushButton, QWidget

from weave.default_widgets.composite_value_widget import CompositeValueWidget
from weave.panel.mirror_contracts import MirrorContract


class TaggedTextWidget(CompositeValueWidget):
    """A text input with a fixed tag prefix; logical value is the user-typed text."""

    def __init__(self, parent: Optional[QWidget] = None, tag: str = "tag") -> None:
        super().__init__(parent)
        self._tag = tag

        layout = QHBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(4)

        self._tag_label = QPushButton(f"[{tag}]")
        self._tag_label.setEnabled(False)
        self._line_edit = QLineEdit()

        layout.addWidget(self._tag_label)
        layout.addWidget(self._line_edit)

        # REQUIRED: connect inner-widget change signal to _notify_value_changed.
        self._line_edit.textChanged.connect(self._notify_value_changed)

    # --- CompositeValueWidget contract ---

    def _read(self) -> str:
        return self._line_edit.text()

    def _write(self, value: Any) -> None:
        self._line_edit.setText(str(value) if value is not None else "")

    def _internal_signal_sources(self) -> List[QObject]:
        return [self._line_edit]

    # --- Constructor-state cloning ONLY. Value sync is automatic. ---
    __mirror__ = MirrorContract(
        clone=lambda src, _b: TaggedTextWidget(tag=src._tag),
    )
```

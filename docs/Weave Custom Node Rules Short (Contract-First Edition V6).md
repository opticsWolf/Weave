# Weave Custom Node Rules Short (Contract-First Edition V6)

This document is the definitive architectural contract for writing custom nodes in the Weave framework.

> **Changes from V5 to V6.** V6 represents a major shift toward declarative UI and strictly segregated write pathways, resolving critical sync bugs present in V5.
> 
> - **Declarative Visibility (NEW):** You no longer override `on_ui_change` to manually hide/show widgets. Use `self._widget_core.bind_visibility()` to define structural layout rules safely (see §6).
>     
> - **The `push_display` Bypass (FIXED):** `WidgetCore.push_display()` now strictly bypasses the evaluation fence _and_ emits a dedicated `widget_display_pushed` signal. This allows dock mirrors to sync cosmetic status updates instantly without triggering graph evaluations (see §8).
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

## §1 — Base class selection

Pick your base class based on the latency of the underlying operation and the desired execution trigger.

|   |   |   |
|---|---|---|
||**Auto-runs on upstream dirty**|**User-triggered (Manual)**|
|**< 16 ms**|`ActiveNode`|`ManualNode`|
|**≥ 16 ms**|`ThreadedNode`|`ThreadedManualNode`|

- **Threaded nodes** run `compute()` in a `QThreadPool` worker. They must _never_ touch Qt GUI elements or `self._widget_core` directly from inside `compute()`.
    
- **Manual nodes** require the user to explicitly call `self.execute()`. They will also auto-execute if an upstream node fires a `pulse` edge-trigger into one of their input ports (see §13).
    

## §2 — Imports (canonical)

```
from typing import Any, Dict, Optional
import numpy as np

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import (
    QComboBox, QDoubleSpinBox, QFormLayout, 
    QLabel, QLineEdit, QPushButton, QFrame
)

from weave.node.base import VerticalSizePolicy
from weave.node.threaded import ThreadedNode
from weave.registry import register_node
from weave.widgetcore import PortRole, TRANSIENT, PASSIVE, ACTION
# Shared widgets come from the toolkit, e.g.:
#   from weave.widgets.sync_button import SyncButton
#   from weave.widgets.composite_value import CompositeValueWidget
```

## §2.5 — Plugin Architecture (where the node lives)

Registration is a pure import side effect — `@register_node` runs when the
module is imported and populates `NODE_REGISTRY`. **There is no plugin base
class.** What decides whether your node is ever found is *where the file lives*.
(Full guide: `WRITING_A_PLUGIN.md`.)

**R2.5.1 — Put the file in a discovered location.** A node module must be
either a flat top-level module of a suite package **or** live under a `nodes/`
subpackage. These are the only places discovery (`import_node_tree`) scans.

**R2.5.2 — Suite layout.** Built-ins live in `weave/library/`, bundled opt-in
suites in `weave/plugins/<suite>/`, third-party ones in your own package. All
use the same shape:

```
my_suite/
  __init__.py     # IMPORT_FAILURES = import_node_tree(__name__)
  nodes/          # @register_node classes           — DISCOVERED
    my_node.py
  widgets/        # this suite's PRIVATE widgets      — NOT discovered
  functions/      # Qt-free compute/algorithm helpers — NOT discovered
```

**R2.5.3 — Only `nodes/` is scanned.** `widgets/` and `functions/` load
transitively via the node modules that import them (`from ..widgets.x import X`),
so unused UI never loads. A `@register_node` class placed under `widgets/` or
`functions/` **silently never registers** — the linter flags this as **WV902**.

**R2.5.4 — Shared vs private widgets.** A widget used by 2+ suites belongs in
the framework toolkit `weave.widgets` (import `from weave.widgets.<name>`). A
widget used by only one suite lives in that suite's private `widgets/`.

**R2.5.5 — Small suites stay flat.** One or two node modules can skip the
subfolders (`my_suite/my_node.py`); reach for `nodes/ widgets/ functions/` once
a suite grows past ~3 modules or gains a non-trivial private widget.

**R2.5.6 — One-time setup at import.** Custom port-type registration and
similar one-time setup run at the top of a `nodes/` module or in the suite
`__init__` — never inside a node's `__init__`.

**R2.5.7 — User extension = import a package.** There is no in-tree
`custom_nodes`/`custom_widgets` folder. Author a normal package and
`import` it at startup; that import registers its nodes.

## §3 — Initialization (`__init__`)

**R3.1** — Always call `super().__init__(parent)` first.

**R3.2** — Set the node's visual title via `self.set_title()`.

**R3.3** — Instantiate your Qt widgets as standard instance variables.

```
@register_node("Math/Array")
class NumpyMathNode(ThreadedNode):
    def __init__(self, parent=None):
        super().__init__(parent)
        self.set_title("Array Math")
        
        self._mode_combo = QComboBox()
        self._mode_combo.addItems(["Multiply", "Add", "Fill"])
        self._val_spin = QDoubleSpinBox()
```

## §4 — Form Layouts & Decorative Widgets

Weave uses a `QFormLayout` inside `WidgetCore` by default. The Mirror Engine heavily relies on this layout to intelligently construct dock panels.

**R4.1** — Use `addRow("Label:", widget)` for standard inputs. The Mirror Engine will automatically extract the string `"Label:"` and clone it onto the dock panel without you needing to create a `QLabel` manually.

**R4.2** — Use `addRow(widget)` (spanning rows) for full-width elements like Buttons, text areas, or decorative separators.

**R4.3** — Unregistered decorative widgets (like `QFrame.HLine` or section `QLabel`s) placed in the layout are automatically detected and structurally cloned by the Mirror Engine.

```
        # Standard labeled fields
        layout = self._widget_core.layout()
        layout.addRow("Mode:", self._mode_combo)
        layout.addRow("Value:", self._val_spin)
        
        # Decorative element (cloned automatically, no registration needed)
        sep = QFrame()
        sep.setFrameShape(QFrame.Shape.HLine)
        layout.addRow(sep)
        
        # Spanning field
        self._run_btn = QPushButton("Execute Now")
        layout.addRow(self._run_btn)
```

## §5 — Port Binding & Roles

Every interactive widget must be registered with `WidgetCore` to participate in dataflow, serialization, and mirroring.

**R5.1** — `register_widget(port_name, widget, role, default, policy)`

**R5.2** — **Port Roles** define the semantic intent of the data:

- `PortRole.INPUT` (Default): Receives data from the graph.
    
- `PortRole.OUTPUT`: Pushes data to the graph.
    
- `PortRole.INTERNAL`: Node-local configuration (e.g., a "Mode" dropdown). Persists to disk, triggers eval on change, but exposes no pins on the canvas.
    
- `PortRole.DISPLAY`: Read-only visual feedback (e.g., a status label). Auto-resolves to the `TRANSIENT` policy.
    

```
        self._widget_core.register_widget("mode", self._mode_combo, role=PortRole.INTERNAL, default="Multiply")
        self._widget_core.register_widget("val", self._val_spin, default=1.0)
```

**R5.3** — **View-like widgets need an `InteractionPolicy`.** Standard widgets
(spinbox/text/slider/combo/button/item-view) already have one. Register a
policy only for a widget that drives its *own* mouse gestures — a
`pyqtgraph.PlotWidget`, `QGraphicsView`, pan/zoom surface — otherwise its
ignored press bubbles up and drags the node instead of panning. Register the
gesture-owning class (the ancestor walk finds it from the leaf):

```
from weave.widgetcore.interaction_contracts import (
    ContractRegistry, WidgetInteractionContract, InteractionPolicy)

class MyViewContract(WidgetInteractionContract):
    def __init__(self):
        super().__init__(InteractionPolicy(
            native_buttons={Qt.MouseButton.LeftButton, Qt.MouseButton.MiddleButton},
            suppresses_node_drag=True))     # keep RMB OUT -> weave's widget menu

ContractRegistry.register(MyCustomView, MyViewContract())
```

By default leave `RightButton` **out** (it routes to your custom widget context
menu). If the widget needs an RMB *drag* gesture (e.g. pyqtgraph right-drag
zoom), claim RMB too, disable the library menu
(`plot.getPlotItem().setMenuEnabled(False)`), raise the weave menu yourself from
a click-only signal (`plot.scene().sigMouseClicked`), and set
`handles_own_context_menu = True` on the widget so weave's scene menu skips it.
Full detail: guidelines §12.3.

## §6 — Declarative UI Visibility (NEW IN V6)

V6 introduces a strictly declarative approach to dynamic UI layouts. You must never override `on_ui_change` to call `.setVisible()`.

**R6.1** — Use `self._widget_core.bind_visibility()` in `__init__` to define rules.

**R6.2** — The framework automatically tracks changes, suppresses layout spam, manages mirror panel synchronization, and ensures the node resizes correctly on the canvas.

```
        # The 'val' port will only be visible when 'mode' is set to "Fill".
        # If 'mode' is "Multiply" or "Add", the 'val' widget (and its form label) are hidden.
        self._widget_core.bind_visibility(
            trigger_port="mode",
            mapping={
                "Fill": ["val"] 
            }
        )
```

## §7 — Binding Policies (`BindingPolicy`)

Policies dictate how a binding integrates with the framework engine (persistence, evaluation). If omitted, `WidgetCore` auto-resolves it based on the Role and the widget's `MirrorContract`.

- `DEFAULT`: Persists to disk, restores on load, user edits trigger evaluation.
    
- `TRANSIENT`: Does not persist, does not trigger evaluation.
    
- `PASSIVE`: Persists to disk, restores on load, but **does not trigger evaluation**. Use this for complex visual view-states (like graph pan/zoom coordinates) that should be saved but shouldn't recalculate data.
    
- `ACTION`: Does not persist, does not trigger evaluation, ignores stream previews. Auto-applied to Action widgets.
    

## §8 — The 3-Tiered Write System (FIXED IN V6)

Nodes must strictly separate how they write data to their widgets based on intent.

|   |   |   |   |
|---|---|---|---|
|**Method**|**Bypasses Eval Fence?**|**Syncs Mirror Panel?**|**Primary Use Case**|
|`apply_port_value`|**No** (Updates Graph)|Yes|Programmatic data changes, Undo/Redo history.|
|`push_display`|**Yes** (Safe Bypass)|Yes|Status labels, progress updates, readouts.|
|`apply_stream`|**Yes** (Safe Bypass)|Yes|Upstream live-previews during drag operations.|

**R8.1** — **Status Updates (Cosmetic):** Never use `apply_port_value` for a status label. It pollutes the undo history and triggers graph loops. Always use `push_display()`.

```
self._widget_core.push_display("status", f"Processing {len(data)} items...")
```

## §9 — Action Widgets & Buttons (FIXED IN V6)

Buttons present a unique challenge: their "value" is a presentation label ("Start" vs "Cancel"), but clicking them is an event, not a data change.

**R9.1** — Buttons (`QPushButton`) are automatically assigned the `ACTION` policy by their `MirrorContract`. Their label changes do not trigger graph loops.

**R9.2** — Wire your button's execution logic natively in the Node's `__init__`. The V6 `MirrorManagerMixin` automatically establishes an **Action Proxy**, routing clicks on the dock panel's mirror button _backward_ to trigger your source widget's connected slots.

```
        self._start_btn = QPushButton("Start Simulation")
        self._widget_core.layout().addRow(self._start_btn)
        self._widget_core.register_widget("start_btn", self._start_btn)

        # Connect natively. Dock panel clicks will auto-proxy here!
        self._start_btn.clicked.connect(self.execute) 
```

**R9.3** — Update action widget properties (enabled, text, tooltips) directly via native Qt methods. `WidgetCore` intercepts `QEvent.EnabledChange` and standard property events to automatically sync the mirror.

```
        self._start_btn.setText("Cancel")
        self._start_btn.setEnabled(False)
```

## §10 — Execution (`compute`)

**R10.1** — Define `compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]`.

**R10.2** — Do **not** read directly from `self._widget_core` inside `compute()`. Always use the `inputs` dictionary.

**R10.3** — `ThreadedNode` implementations MUST check `self.is_compute_cancelled()` inside heavy loops and return empty/safe defaults if `True`.

```
    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        arr = inputs.get("array_in")
        
        for i in range(100):
            if self.is_compute_cancelled():
                return {"out": None}
            # ... heavy work ...
            
        return {"out": processed_array}
```

## §11 — Completion & Main-Thread Callbacks (`on_evaluate_finished`)

**R11.1** — On `ThreadedNode`, cross-thread UI updates must use standard Qt Signals emitted from `compute` and connected to Slots on the Node.

**R11.2** — `on_evaluate_finished(self)` runs on the main thread after `compute` completes. **You must call `super().on_evaluate_finished()` first.** Retrieve results using `self._get_cached_value("port_name")`.

```
    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished() # REQUIRED
        
        result = self._get_cached_value("out")
        if result is not None:
            self._widget_core.push_display("status", "Done.")
```

## §12 — Streaming Previews (`emit_stream` / `on_node_streamed`)

Streaming allows nodes to push low-latency visual previews (e.g., during a slider drag) downstream without triggering heavy re-evaluations.

**R12.1** — Nodes generating streams call `self.emit_stream("out_port", preview_value)`.

**R12.2** — Downstream nodes override `on_node_streamed(self, port_name, value)` to handle the preview. `WidgetCore.apply_stream()` is automatically called for widgets that have `policy.accepts_stream = True`.

## §13 — Edge Triggering (`pulse`)

**R13.1** — To trigger a downstream `ManualNode` execution purely via graph connection (without passing data), emit a `pulse` object.

**R13.2** — Upstream: `return {"out": self.pulse}`

**R13.3** — Downstream (Optional): Override `on_pulse(self, port_name)` if you need custom logic before the auto-triggered execution occurs.

## §14 — Cleanup & Teardown

**R14.1** — Override `cleanup(self) -> None` to cancel threaded workers, disconnect custom signals, and free heavy memory buffers.

**R14.2** — Always call `super().cleanup()` at the end of the method.

```
    def cleanup(self) -> None:
        self.cancel_compute()
        self._heavy_buffer = None
        super().cleanup()
```

## §15 — Mirror Contracts (The Synchronization Layer)

The framework uses `MirrorContract` definitions to handle widget synchronization without manual signal wiring.

- **Scalars (`QSpinBox`, `QLineEdit`)**: Synchronized via `value_signal`.
    
- **Action Proxy (`QPushButton`)**: Proxies clicks backward from dock to source.
    
- **Complex Views (`QTableView`, `QTreeView`)**: Uses `shared_model=True` to pass the `QAbstractItemModel` pointer directly to the mirror. This achieves zero-copy, instant synchronization without flooding the event loop with cell-edit signals.

**R15.1 — Display state outside the value MUST be declared via `display_properties`.** A composite widget whose content is fed by public setters (`set_catalog(...)`, `set_available(...)`, `set_inherited(...)`) carries state the value sync never transports — the panel mirror shows checks on an empty view. Declare each such state as `(reader_prop, notify_signal)`; the engine resolves reader `catalog()` / writer `setCatalog()` (bare name + camelCase `set…` alias) and re-pushes on every signal emission. *(Lint: WVW309.)*

**R15.2 — Widget-to-widget interaction must round-trip through the source.** Node-level wiring (e.g. `tree.tool_focused → detail.show_tool`) only exists between *source* widgets. For a mirror to drive it, declare `action_signal` + `action_invoker` on the interactive widget's contract: the mirror's signal invokes a re-focus method on the source, the source emits, the node wiring runs, and the dependent widget's own display sync carries the result back into the panel.

**R15.3 — Mirrors must be order-independent.** Value and display state are pushed independently at wiring time; a widget must render correctly whichever arrives first (e.g. keep the checked-name set in memory and re-apply it on every catalog rebuild).

**R15.4 — Display-state writers on mirrors run under `blockSignals`.** Emitting your notify signal inside the setter is safe (the engine blocks the mirror during the push), but never rely on that emission for mirror-side logic.

## §15.5 — Context Menus in Embedded Widgets (NEW)

Widgets on the canvas live inside a `QGraphicsProxyWidget`. Two Qt behaviors break naive context menus there:

**R15.5.1 — Context menus MUST be parentless.** `QMenu(self)` hands the popup to the proxy, which repositions it through the scene transform — the menu drifts away from the cursor proportionally to canvas zoom (correct only at 100%). Always `menu = QMenu()`. *(Lint: WVW701.)*

**R15.5.2 — Open popups at `QCursor.pos()`, never at `widget.mapToGlobal(pos)`.** `mapToGlobal` does not traverse the view transform for embedded widgets; the physical cursor position is transform-immune. *(Lint: WVW702.)*

**R15.5.3 — Register a canvas builder for every composite that owns its right-click.** The canvas resolves the *registered binding widget* at the click position and calls its `widget_menus` builder; an unregistered composite yields `build_for(...) → None` and **no menu at all** (node menu included). Pattern: share one `_create_menu()` between the local `customContextMenuRequested` handler and the registered builder. *(Lint: WVW703.)*

**R15.5.4 — A builder returning `None` deliberately suppresses ALL menus.** Use this for read-only/informational views (overview trees, detail panes): register the widget as a (no-push) DISPLAY binding so the canvas can resolve it, and return `None` from its builder.

**R15.5.5 — Checkbox lists get the standard bulk menu.** Select All / Deselect All / Invert, with the shared icon stems `select-all`, `deselect`, `arrows-shuffle` via `widget_menus._icon()` (which falls back to `weave/resources/widget_icons` — the full Tabler set, stroke-width 1.5).

## §16 — Pitfalls & Anti-Patterns

1. **Never override `on_ui_change` for structural visibility.** Use `bind_visibility`.
    
2. **Never read `WidgetCore` in `compute()`.** You will cause race conditions and crashes.
    
3. **Never call `blockSignals(True)` manually on a registered widget.** It completely blinds the Mirror Panel. If you must bypass widget logic, use `WidgetCore.suppress_signals()`, or rely on `push_display()`.
    
4. **Never omit `super().on_evaluate_finished()`.** Downstream nodes will starve and the graph will stall.
    
5. **Never emit signals from `compute()` directly to `WidgetCore`.** Always emit a custom node signal and connect it to a slot that calls `WidgetCore`.

6. **Never parent a `QMenu` to an embedded widget, and never position popups via `mapToGlobal()`.** Both break under canvas zoom (§15.5; lint WVW701/WVW702).

7. **Never feed a mirror-relevant view through public setters without `display_properties`.** The panel clone will render empty (§15; lint WVW309).

8. **Never reference an icon stem that has no SVG.** `node_icon` stems must exist in `weave/resources/node_icons/` (or your `node_icon_path`) — a missing file means *no* icon, not the default (lint WV105). Resource paths built from `__file__` must be re-checked whenever a module moves between package levels (`parent` vs `parent.parent`).

9. **Never `_notify_value_changed()` unconditionally from a method that runs on every evaluation** (e.g. a `set_catalog` refresh in `on_evaluate_finished`) — it re-dirties the node each cycle. Notify only when the logical value actually changed; use a separate display-state signal for mirrors.
    

## §17 — Full V6 Implementation Example

```
from typing import Any, Dict
import numpy as np
import time

from PySide6.QtCore import Qt, Signal, Slot
from PySide6.QtWidgets import (
    QComboBox, QDoubleSpinBox, QLabel, QPushButton, QFrame
)

from weave.node.threaded import ThreadedNode
from weave.registry import register_node
from weave.widgetcore import PortRole

@register_node("Math/Array")
class NumpyMathNodeV6(ThreadedNode):
    
    status_updated = Signal(str)
    
    def __init__(self, parent=None):
        super().__init__(parent)
        self.set_title("NumPy Array Math (V6)")
        
        # 1. Instantiate Widgets
        self._op_combo = QComboBox()
        self._op_combo.addItems(["Multiply", "Add", "Fill Constant"])
        self._fill_spin = QDoubleSpinBox()
        
        self._clear_btn = QPushButton("Clear Arrays")
        self._status_label = QLabel("Ready.")
        self._status_label.setStyleSheet("color: gray; font-style: italic;")

        # 2. Add to Layout
        layout = self._widget_core.layout()
        layout.addRow("Operation:", self._op_combo)
        layout.addRow("Fill Value:", self._fill_spin)
        
        sep = QFrame()
        sep.setFrameShape(QFrame.Shape.HLine)
        layout.addRow(sep) # Auto-cloned decorative widget
        
        layout.addRow(self._clear_btn)
        layout.addRow(self._status_label)

        # 3. Register Widgets
        self._widget_core.register_widget("op", self._op_combo, role=PortRole.INTERNAL, default="Multiply")
        self._widget_core.register_widget("fill_val", self._fill_spin, default=1.0)
        self._widget_core.register_widget("clear_btn", self._clear_btn) # ACTION auto-resolved
        self._widget_core.register_widget("status", self._status_label, role=PortRole.DISPLAY)

        # 4. Declarative UI: Bind dynamic visibility
        self._widget_core.bind_visibility(
            trigger_port="op",
            mapping={"Fill Constant": ["fill_val"]}
        )

        # 5. Connect UI Signals
        self._clear_btn.clicked.connect(self._on_clear_clicked)
        self.status_updated.connect(self._on_status_updated)

    def _on_clear_clicked(self) -> None:
        self._set_cached_value("result", np.array([]))
        self._widget_core.push_display("status", "Buffers Cleared.")
        self.output_ready.emit()

    @Slot(str)
    def _on_status_updated(self, msg: str) -> None:
        self._widget_core.push_display("status", msg)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        arr = inputs.get("array_in", np.array([1, 2, 3]))
        op = inputs.get("op", "Multiply")
        fill_val = inputs.get("fill_val", 1.0)
        
        self.status_updated.emit("Computing...")
        
        for _ in range(5):
            if self.is_compute_cancelled():
                return {"result": np.array([])}
            time.sleep(0.1) 
            
        if op == "Multiply": result = arr * 2
        elif op == "Add": result = arr + 10
        elif op == "Fill Constant": result = np.full_like(arr, fill_val, dtype=float)
        else: result = arr
            
        return {"result": result}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished() 
        result = self._get_cached_value("result")
        msg = f"Done: {result.size} elements." if result is not None else "Done."
        self._widget_core.push_display("status", msg)

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()
```
> **V6 compatibility reference.** The V6 node-authoring guide of the retired PySide6 tree (tag `legacy-qt-v0.1`), kept in place because Rust comments, the linter rulebook and the change notes cite its section numbers. A node for today's Rust Weave starts at [`PYTHON_SDK.md`](PYTHON_SDK.md) (`weave_node`) or `weave-dev scaffold`.

# Weave Custom Node Implementation Guidelines -v6

*Synthesized from framework source (`node/base`, `node/threaded`, `widgetcore`, `panel/mirror_contracts`, `widgetcore/binding_policy`, `node/port_registry`) and V5/V6 specifications. This document supersedes all prior versions.*

---

## Table of Contents

1. [Base Class Selection](#1--base-class-selection)
2. [Class Declaration & Registration](#2--class-declaration--registration)
   - [2.1 Plugin & Library Architecture — where your node lives](#21--plugin--library-architecture--where-your-node-lives)
3. [Construction Canonical Recipe](#3--construction-canonical-recipe)
4. [Ports, Roles & Datatypes](#4--ports-roles--datatypes)
5. [Binding Policies & Contract Resolution](#5--binding-policies--contract-resolution)
6. [The Three Write Pathways](#6--the-three-write-pathways-critical)
7. [Declarative UI & Visibility](#7--declarative-ui--visibility-v6)
8. [Threading & Compute Contract](#8--threading--compute-contract)
9. [Streaming & Pulses](#9--streaming--pulses)
10. [State, Eval Fence & Undo](#10--state-eval-fence--undo)
11. [Serialization & Lifecycle](#11--serialization--lifecycle)
12. [Custom Widgets & MirrorContracts](#12--custom-widgets--mirrorcontracts)
    - [12.3 Interaction Policies — Native Mouse for View-Like Widgets](#123-interaction-policies--native-mouse-for-view-like-widgets)
13. [Action Widgets & Buttons](#13--action-widgets--buttons)
14. [Decorative & Structural Widgets](#14--decorative--structural-widgets)
15. [Dynamic Structure & Port Management](#15--dynamic-structure--port-management)
16. [Port Registry & Custom Data Types](#16--port-registry--custom-data-types)
17. [Complete V6 Reference Implementation](#17--complete-v6-reference-implementation)
18. [Pitfall Checklist](#18--pitfall-checklist)
19. [Quick Decision Tables](#19--quick-decision-tables)
20. [Composite Widgets: Context Menus & Panel Mirroring](#20--composite-widgets-context-menus--panel-mirroring-new)
21. [Your Node Inside a Group](#21--your-node-inside-a-group)

---

## §1 — Base Class Selection

Choose exactly one base class. The framework manages `NodeState.COMPUTING` automatically; **never** set it manually.

| Latency | Trigger | Base Class |
|---|---|---|
| **< 16 ms** | Auto-eval on dirty | `ActiveNode` |
| **< 16 ms** | Manual / Pulse | `ManualNode` |
| **>= 16 ms** | Auto-eval on dirty | `ThreadedNode` |
| **>= 16 ms** | Manual / Pulse | `ThreadedManualNode` |

- **`ActiveNode`** / **`ThreadedNode`**: Call `self.set_dirty()` or edit a registered widget to trigger evaluation.
- **`ManualNode`** / **`ThreadedManualNode`**: Call `self.execute()` to trigger. Upstream `pulse()` auto-calls `execute()` (see [§9](#9--streaming--pulses)).
- **Threaded variants**: `compute()` runs on a `QThreadPool` worker. All Qt access is forbidden inside `compute()`.

---

## §2 — Class Declaration & Registration

Every concrete node must be decorated with `@register_node`. Declare **all** `ClassVar` metadata.

```python
from typing import Any, ClassVar, Dict, List, Optional
from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import QFormLayout

from weave.node.base import (
    NodeState, VerticalSizePolicy, DisabledBehavior,
    ActiveNode, ManualNode,
)
from weave.node.threaded import ThreadedNode, ThreadedManualNode
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import (
    BindingPolicy, debounced, TRANSIENT, PASSIVE, STREAM_ONLY, ACTION,
)

@register_node
class MyNode(ThreadedNode):
    node_class:           ClassVar[str]                 = "Category"
    node_subclass:        ClassVar[str]                 = "Subcategory"
    node_name:            ClassVar[Optional[str]]       = "Display Name"
    node_description:     ClassVar[Optional[str]]       = "One-liner description."
    node_tags:            ClassVar[Optional[List[str]]] = ["tag1", "tag2"]
    node_icon:            ClassVar[Optional[str]]       = "node"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT
    # FIT = shrinks when content removed; GROW_ONLY (default) = only expands
```

### 2.1 — Plugin & Library Architecture — where your node lives

Registration is a pure import side effect: importing a module runs its
`@register_node` decorators, which populate the global `NODE_REGISTRY`. There
is **no plugin base class or manifest**. What matters is *where the file lives*,
because that decides whether discovery ever imports it. (Full reference:
`WRITING_A_PLUGIN.md`; rationale: `PLUGIN_STRUCTURE_PLAN.md`.)

**Three homes for a node:**

| Home | When | Loaded |
|---|---|---|
| `weave/library/` | Built-in, ships always-on | Auto (importing `weave.library`) |
| `weave/plugins/<suite>/` | Bundled but opt-in (e.g. `numpy`, `llm`) | On `import weave.plugins.<suite>` |
| your own package | Third-party / app-specific | On you importing it at startup |

All three use the identical layout — a **suite** is a package with up to three
**role** subfolders:

```
my_suite/
  __init__.py        # IMPORT_FAILURES = import_node_tree(__name__)
  nodes/             # @register_node classes            — DISCOVERED
    __init__.py      #   (empty; the central scan does the work)
    my_node.py
  widgets/           # this suite's PRIVATE widgets       — not discovered
    my_view.py
  functions/         # Qt-free compute/algorithm helpers  — not discovered
    solver.py
```

**Rules that follow from this:**

- **Only `nodes/` (and flat top-level modules) are discovered.** Discovery
  exists solely to fire `@register_node`, which only node modules have.
  `import_node_tree` recurses into any `nodes/` package and imports flat
  modules; it deliberately skips `widgets/` and `functions/`.
- **Widgets and functions load transitively** — the node module imports them
  (`from ..widgets.my_view import MyView`). Unused UI never loads.
- **A node with a private widget must sit under `nodes/`** (not the suite
  root), with the widget under the sibling `widgets/`. Putting a
  `@register_node` class under `widgets/`/`functions/` means it is never
  scanned and silently fails to register — the linter flags this as **WV902**.
- **Shared widgets** (used by more than one suite — `SyncButton`,
  `SeparatorLine`, `CompositeValueWidget`, `PathPicker`, the markdown pair)
  live in the framework toolkit **`weave.widgets`**, not in a suite's private
  `widgets/`. Import those from `weave.widgets.<name>` (see §12–§14).
- **Keep the node thin; put the algorithm in `functions/`** so it is unit-
  testable without a `QApplication` (mirrors the Qt-free engine).
- **Small suites stay flat** — a one- or two-node suite can skip the
  subfolders and be `my_suite/my_node.py`; flat modules are discovered too.
  Reach for the `nodes/ widgets/ functions/` split once a suite grows past
  ~3 modules or gains a non-trivial private widget.

**Registering a custom data type** (§16) or other one-time setup belongs at the
top of a `nodes/` module or in the suite's `__init__.py` — i.e. it runs when
the suite is imported, before any node instance is constructed. Do **not** do
it inside a node's `__init__`.

---

## §3 — Construction Canonical Recipe

Follow this **exact** 5-step order in `__init__`. Do **not** manually wire `value_changed` or `port_value_written`.

```python
def __init__(self, title: str = "My Node", **kwargs: Any) -> None:
    super().__init__(title=title, **kwargs)

    # 1. Add graph ports
    self.add_input("x", datatype="float")
    self.add_output("y", datatype="float")

    # 2. Build layout + WidgetCore
    form = QFormLayout()
    form.setContentsMargins(5, 5, 5, 5)
    form.setSpacing(4)
    self._widget_core = WidgetCore(layout=form)
    self._widget_core.set_node(self)   # CRITICAL: back-reference

    # 3. Create widgets, add to layout, register with WidgetCore
    self._spin = QDoubleSpinBox()
    form.addRow("X:", self._spin)
    self._widget_core.register_widget(
        "x", self._spin,
        role=PortRole.BIDIRECTIONAL,
        datatype="float",
        default=0.0,
        add_to_layout=False,   # because you already added it to the form
    )

    # 4. Mount WidgetCore into the node body
    self.set_content_widget(self._widget_core)

    # 5. Patch proxy & theme
    if hasattr(self._widget_core, 'patch_proxy'):
        self._widget_core.patch_proxy()
    if hasattr(self._widget_core, 'refresh_widget_palettes'):
        self._widget_core.refresh_widget_palettes()

    # Initial structural sync if needed
    self.on_ui_change()
```

**Why `add_to_layout=False`?** When you place the widget yourself via `form.addRow(...)`, the mirror manager uses the form's row structure to discover labels. Passing `add_to_layout=False` prevents double-insertion while preserving label propagation to dock panels.

---

## §4 — Ports, Roles & Datatypes

### 4.1 Port Roles

| Role | Graph Port? | Persisted? | Reaches `compute()`? | Typical Policy |
|---|---|---|---|---|
| `INPUT` | Yes (input) | Yes | Yes (graph -> widget fallback) | `DEFAULT` |
| `OUTPUT` | Yes (output) | Yes | No (producer-side) | `DEFAULT` |
| `BIDIRECTIONAL` | Yes (both) | Yes | Yes (graph -> widget fallback) | `DEFAULT` |
| `DISPLAY` | **No** | **No** | No | `TRANSIENT` |
| `INTERNAL` | **No** | Yes | **Yes** (auto-gathered) | `DEFAULT` |

**`INTERNAL` widgets** are node-local config (e.g., a `QComboBox` mode selector). They **do not** create graph ports, but their values are automatically gathered into the `inputs` dict passed to `compute()`. **Do not** call `add_input()` for an `INTERNAL` widget.

**`DISPLAY` widgets** are read-only outputs (e.g., status `QLabel`s). They are excluded from `compute()` inputs and skipped by serialization.

### 4.2 Datatypes

Use lowercase strings. Common registry identifiers:
- **Primitives**: `generic`, `number`, `float`, `int`, `bool`, `string`
- **Collections**: `collection`, `list`, `tuple`, `set`, `dict`, `json`
- **Scientific**: `ndarray`, `dataframe`
- **Visuals**: `image`, `qimage`, `qpixmap`, `pilimage`, `color`
- **System**: `datetime`, `filepath`, `dirpath`, `enum`, `regex`, `exec`

### 4.3 Title and Port Labels Elide

A node is born wide enough to show its title and its port labels in
full.  Its minimum width is set by their **shortest elisions** instead,
so the user can drag it narrower.  The shortest elision is the first
`title_min_chars` / `label_min_chars` characters and "…" (theme keys,
6 by default).  A squeezed node elides both.

- **Title.**  The title elides to the room the header leaves it.  A
  title wider than `title_max_width` (300 px) is born elided at that cap.
  Its minimum is measured from the full title, so repeated drags never
  wear it away.  The full title is in the tooltip.  A rename grows a
  node that has not been squeezed.
- **Port labels.**  Each wrapped line is elided on its own, so a label
  never changes height.  The input and output sides share the width
  beside the middle gap in proportion to their full widths, and neither
  side goes below its shortest elision.  An elided label shows its full
  text as a tooltip.  Keep the first words of a port name telling:
  they are what stays.  Two ports on one side that share their first
  `label_min_chars` characters read the same when squeezed; the linter
  flags them (WV207).

---

## §5 — Binding Policies & Contract Resolution

`BindingPolicy` controls how a widget integrates with the node engine (persistence, evaluation, debouncing). It is **orthogonal** to `MirrorContract`, which controls widget I/O semantics.

### 5.1 Policy Presets

| Preset | Persist | Restore | Triggers Eval | User Triggers Eval | Accepts Stream | Use For |
|---|---|---|---|---|---|---|
| `DEFAULT` | Yes | Yes | Yes | Yes | Yes | Data widgets (inputs, outputs, internal config) |
| `TRANSIENT` | No | No | No | No | Yes | `DISPLAY` widgets, computed readouts |
| `PASSIVE` | Yes | Yes | No | No | Yes | Saved view state that shouldn't recalculate |
| `STREAM_ONLY` | No | No | No | No | Yes | Stream-only receivers |
| `ACTION` | No | No | No | No | No | Buttons, command surfaces |
| `debounced(ms)` | Yes | Yes | Yes | Yes | Yes | Rapid typers (`QLineEdit`, `QTextEdit`) |

### 5.2 Policy Resolution Order

When `register_widget()` is called, the policy is resolved as:

1. **Explicit** `policy=` argument (highest precedence).
2. **Caller-supplied role**: if you pass `role=`, it wins —
   `DISPLAY` -> `TRANSIENT`, everything else (INTERNAL, BIDIRECTIONAL,
   INPUT, OUTPUT) -> `DEFAULT`. An explicit role identifies the widget as
   graph state (or a display surface), so the contract's fallback policy
   never overrides it.
3. **Contract-driven**: if no role was passed and the widget's
   `MirrorContract` declares a `default_policy`, that policy applies.
   The built-in `QPushButton` / `QToolButton` contracts (and `SyncButton`)
   declare `default_policy=ACTION`: buttons and other action widgets must
   never propagate label changes as graph edits — doing so cancels
   in-flight workers on `ThreadedManualNode` and creates feedback storms.
   Note that `action_signal` plays **no part** in policy resolution — it
   only describes how dock mirrors forward clicks back to the source (§20).
4. **Fallback**: the contract-defaulted role is mapped as in step 2
   (`DISPLAY` -> `TRANSIENT`, everything else -> `DEFAULT`).

```python
# Explicit override
self._widget_core.register_widget("text", self._editor, policy=debounced(300))

# Auto-resolved to DEFAULT because PortRole.INTERNAL is a caller-supplied
# data role (the contract's default_policy is ignored when a role is given)
self._widget_core.register_widget("go", self._btn, role=PortRole.INTERNAL, add_to_layout=False)

# Auto-resolved to ACTION because no role was given and QPushButton's
# MirrorContract declares default_policy=ACTION (its default_role="internal"
# still keeps the binding off the graph-port surface)
self._widget_core.register_widget("go", self._btn, add_to_layout=False)

# Want INTERNAL topology *and* ACTION policy explicitly? Pass both:
self._widget_core.register_widget("go", self._btn, role=PortRole.INTERNAL,
                                  policy=ACTION, add_to_layout=False)
```

---

## §6 — The Three Write Pathways (Critical)

V6 strictly segregates writes. Using the wrong path causes feedback loops, worker cancellation, or mirror desync.

| Intent | Method | Bypasses Fence? | Triggers Eval? | Mirror Sync? | Use When... |
|---|---|---|---|---|---|
| **Graph state update** | `apply_port_value(name, val)` | No | Yes (if policy permits) | Yes | Restoring state, driving graph data |
| **Cosmetic / status** | `push_display(name, val)` | Yes | No | Yes (via `widget_display_pushed`) | Status labels, progress text |
| **Upstream preview** | `apply_stream(name, val)` | Yes | No | Yes (stream policy) | Receiving `emit_stream` previews |

### 6.1 `apply_port_value` — Graph State

```python
self._widget_core.apply_port_value("threshold", 0.42)
```

- Acquires eval fence, updates cache, may trigger downstream evaluation.
- **Never** pass `user_edit=True` from node code. That flag is reserved for the framework/mirror infrastructure to distinguish user actions from programmatic writes for undo purposes.

### 6.2 `push_display` — Cosmetic Writes

```python
self._widget_core.push_display("status", "Ready")
```

- Bypasses fence, cache, and downstream propagation.
- Emits `widget_display_pushed` so dock mirrors update instantly.
- **Use this for all `QLabel` status updates.** Direct `label.setText()` bypasses WidgetCore and mirrors won't sync because `QLabel` has no change signal.

### 6.3 `apply_stream` — Preview-Only

Called automatically by `BaseControlNode.on_upstream_stream`. You rarely call this directly.

---

## §7 — Declarative UI & Visibility (V6)

**Never** override `on_ui_change()` to call `setVisible()` on widgets. Instead, declare visibility rules in `__init__` using `bind_visibility()`.

```python
self._widget_core.bind_visibility(
    trigger_port="mode",
    mapping={
        "Fill": ["val"],           # show "val" only when mode == "Fill"
        "Advanced": ["val", "tolerance"],
    }
)
```

**What it does:**
- Hooks into `_dispatch_user_edit` and `_dispatch_programmatic_write`.
- Safely wraps toggles in `suppress_content_notify()` / `resume_content_notify()` to prevent layout storms.
- The event filter intercepts `Show`/`Hide` events and emits `widget_visibility_changed`, keeping dock mirrors synchronized automatically.
- Hides the widget's `QFormLayout` label row alongside the widget itself (raw `setVisible()` calls leave the label behind — another reason to route visibility through `bind_visibility`).

**Automatic node resizing:** after a visibility change the framework re-fits the node (`notify_content_changed()` → `auto_resize()`), honoring `vertical_size_policy` — a `FIT` node shrinks to reclaim the hidden widgets' space; `GROW_ONLY` keeps its height. This is guaranteed on **every** pathway:
- direct user edits (checkbox click),
- programmatic writes (`apply_port_value`, presets, `restore_state` / graph load) — the re-fit is deferred one event-loop tick so it reads the settled size hint,
- changes made while the node is minimized or mid-animation — the notification is queued and replayed when the node finishes expanding.

Do **not** call `auto_resize()`, `notify_content_changed()`, or any geometry API manually after `bind_visibility` changes — the framework owns this. Regression coverage: `tests/test_visibility_resize.py`.

**When to override `on_ui_change()`:** Only for structural changes that `bind_visibility` cannot express (e.g., dynamically adding/removing rows). Always call `super().on_ui_change()` at the end to trigger graph dirty/eval.

```python
def on_ui_change(self) -> None:
    # Only if you have complex structural logic not covered by bind_visibility
    # ...
    super().on_ui_change()
```

---

## §8 — Threading & Compute Contract

### 8.1 Signature & Rules

```python
def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
```

- **Thread safety**: Runs on a worker thread. **Never** touch Qt objects, `_widget_core`, or any GUI state.
- **Input sources**: The framework gathers values in this priority:
  1. Connected upstream graph ports (`request_data`).
  2. Unconnected `INPUT`/`BIDIRECTIONAL` widget fallbacks.
  3. `INTERNAL` widgets (auto-gathered by name).
- **Return**: A `dict` keyed by output port name. Scalar returns are only allowed for single-output nodes.

### 8.2 Cooperative Cancellation

Check `self.is_compute_cancelled()` at chunk boundaries:

```python
for chunk in large_dataset:
    if self.is_compute_cancelled():
        return {"result": partial_data}
    # ... process ...
```

### 8.3 Main-Thread Completion

Override `on_evaluate_finished()` for UI updates after the worker completes. Always call `super()` first.

```python
def on_evaluate_finished(self) -> None:
    super().on_evaluate_finished()
    result = self._get_cached_value("array")
    if result is not None:
        self.array_changed.emit(result)
    self._widget_core.push_display("status", "Done")  # cosmetic update
```

---

## §9 — Streaming & Pulses

### 9.1 Streaming Previews

Emit live previews from `compute()` (safe from any thread):

```python
self.emit_stream("text", accumulated_text, throttle_ms=50)
```

- Default throttle is `~50 ms` (20 fps). Set `throttle_ms=0` to bypass.
- `ThreadedNode` gates dispatch on `_is_computing`; cancelled workers cannot leak frames.

**Receive/transform** by overriding `on_upstream_stream`:

```python
def on_upstream_stream(self, port_name: str, value: Any) -> None:
    if port_name == "tokens":
        self._buffer += str(value)
        self.emit_stream("rendered", self._render(self._buffer), throttle_ms=0)
    else:
        super().on_upstream_stream(port_name, value)
```

### 9.2 Pulses (Edge-Triggered Events)

One-shot signals across graph edges:

```python
# Emit
self.pulse("done", payload=True)

# Receive
def on_pulse(self, port_name: str, sender: BaseControlNode, payload: Any = None) -> None:
    if port_name == "abort":
        self.cancel_compute()
        return
    super().on_pulse(port_name, sender, payload)  # ManualNode auto-calls execute()
```

Give pulse ports `datatype="exec"`. An exec wire carries the pulse and
nothing else: dirtying its source never marks the node at the other end
dirty, and that node never waits for its source at the readiness
barrier. So a node wired from another's `done` into its `run` keeps
running when the upstream finishes or is edited; only a pulse reaches
it. A pulse port with a data type would carry the dirty mark, and a
running `ThreadedNode` that turns dirty cancels its run.

---

## §10 — State, Eval Fence & Undo

### 10.1 Node State

- Read: `self.state`
- Change: `self.set_state(NodeState.NORMAL | DISABLED | PASSTHROUGH)`
- **Never** call `self.set_state(NodeState.COMPUTING)`. It is reserved for `ThreadedNode` internals.
- **`NodeState.ERROR` is derived — never set it manually.** The framework enters it automatically when `compute()` raises (red overlay; `last_error` holds `(exception, traceback)`), and leaves it on the next successful evaluation or when the user clicks the state slider (which clears ERROR to NORMAL instead of cycling). ERROR is never persisted to save files or undo snapshots, and a failed run does **not** auto-retry — recompute is triggered by the next input/widget/state change.

### 10.1.1 State Change While a Worker Is Running (Recovery Contract)

Switching a running `ThreadedNode` to `DISABLED` or `PASSTHROUGH` follows a defined recovery path:

1. **The worker is cancelled** (cooperatively — a `compute()` that never polls `is_compute_cancelled()` runs to completion anyway).
2. **Its result is discarded.** Whether the worker exits via the cancel path or runs to completion, a result produced under the old state never lands in the output cache.
3. **Output semantics switch immediately:** `DISABLED` serves values per `DisabledBehavior` (the last-valid snapshot is taken at the transition); `PASSTHROUGH` clears the output cache and forwards inputs synchronously.
4. **Returning to `NORMAL` marks the node dirty** → a full, fresh `compute()` runs; a successful run clears `last_error`.

**Internal state (`self.*`) is the node author's responsibility.** The framework never touches instance attributes — whatever your `compute()` mutated before cancellation stays exactly as it was, including half-finished mutations. If your compute mutates `self`, either (a) mutate only at the very end (after the last cancel poll), (b) make the mutation idempotent so the fresh re-run repairs it, or (c) keep worker results in locals and commit them on the main thread in `on_evaluate_finished()`.

### 10.2 Eval Fence

Use only if you dispatch custom async work that must block undo macro closure:

```python
self._increment_eval_fence()
try:
    await self._async_task()
finally:
    self._decrement_eval_fence()
```

### 10.3 Undo

- User edits are auto-captured as `WidgetValueCommand`.
- Consecutive edits within 600 ms merge automatically.
- Programmatic `apply_port_value()` (without `user_edit=True`) is **not** undoable.
- `push_display`, streams, and pulses are **not** undoable.

---

## §11 — Serialization & Lifecycle

### 11.0 What Is (and Is Not) Persisted

`BaseControlNode.get_state()` saves **position, ports, widget values (via WidgetCore bindings), and dataflow metadata** — nothing else.

**Plain instance attributes on `self` are NOT serialized.** This is by design: the engine never touches your internal state (accumulators, loaded models, expensive intermediate results survive every dirty/evaluate cycle) — but that state is equally invisible to save/load. A collector node that accumulates data on `self` starts empty after a restart unless you explicitly round-trip that state through a `get_state()` / `restore_state()` override (see §11.1) or bind it to a persisted widget role.

### 11.1 Override Only for Dynamic Structure or Internal State

`BaseControlNode.get_state()` already handles position, ports, widget values, and dataflow metadata. Override only if your node builds ports dynamically — or needs internal state (per §11.0) to survive restarts.

```python
def get_state(self) -> Dict[str, Any]:
    state = super().get_state()
    state["my_dynamic_meta"] = self._dims
    return state

def restore_state(self, state: Dict[str, Any]) -> None:
    # 1. Rebuild structure first
    self._rebuild_structure(state.get("my_dynamic_meta", {}))

    # 2. Restore values silently (prevents eval storms & false undo history)
    with self._widget_core.suppress_signals():
        super().restore_state(state)
```

### 11.2 Cleanup

Always call `super().cleanup()` **last** to prevent ghost-signal segfaults.

```python
def cleanup(self) -> None:
    self.cancel_compute()      # ThreadedNode only
    # ... node-specific teardown ...
    super().cleanup()          # MUST be last
```

---

## §12 — Custom Widgets & MirrorContracts

Widgets declare their own I/O semantics via `MirrorContract`. Nodes declare integration via `BindingPolicy`.

### 12.1 Resolution Order

`resolve_mirror_contract(widget)` searches:
1. `cls.__dict__["__mirror__"]` (class attribute, not module-level)
2. Custom registry (`register_mirror_contract`)
3. Built-in types (`QSpinBox`, `QLineEdit`, etc.)
4. Auto-synthesis from Qt `USER` property

### 12.2 CompositeValueWidget (Recommended)

Subclass for ~95% of custom value-bearing widgets:

```python
from weave.widgets.composite_value import CompositeValueWidget
from weave.panel.mirror_contracts import MirrorContract

class TaggedInput(CompositeValueWidget):
    def __init__(self, parent=None, tag: str = "TAG"):
        super().__init__(parent)
        self._tag = tag
        layout = QHBoxLayout(self)
        self._edit = QLineEdit()
        layout.addWidget(self._edit)

        # REQUIRED: connect inner signal to _notify_value_changed
        self._edit.textChanged.connect(self._notify_value_changed)

    def _read(self) -> Any:
        return self._edit.text()

    def _write(self, value: Any) -> None:
        self._edit.setText(str(value) if value is not None else "")

    def _internal_signal_sources(self) -> List[QObject]:
        return [self._edit]

    # Constructor-state cloning only. Value sync is automatic via USER property.
    __mirror__ = MirrorContract(
        clone=lambda src, _b: TaggedInput(tag=src._tag)
    )
```

**Pitfalls:**
- Forgetting to connect inner signals to `_notify_value_changed` -> mirror appears dead.
- Overriding `set_value` instead of `_write` -> breaks dedup and signal blocking.
- Declaring `__mirror__` module-level instead of inside the class -> resolver never finds it.

### 12.3 Interaction Policies — Native Mouse for View-Like Widgets

Most embedded widgets need nothing here — spinboxes, text edits, sliders,
combos, buttons, and item views already have interaction contracts, so
clicking/typing/dragging them "just works" while the surrounding canvas keeps
node-drag, rubber-band, and shortcuts.

You must register an **`InteractionPolicy`** only when your widget is itself a
*view / scroll-area* that drives its own mouse gestures — e.g. a
`pyqtgraph.PlotWidget`, a `QGraphicsView`, a map/canvas widget, a custom
zoom/pan surface. Such widgets typically **leave the mouse press `ignore()`d**
(they pan from *move* events). Inside a node that ignored press bubbles up to
the movable `Node`, which grabs the mouse and drags the node instead of
letting your widget pan. The interaction contract is what tells weave "this
button is mine".

**How resolution works.** On a press, the canvas walks from the leaf widget
under the cursor up to the proxy root and takes the first type with a
registered policy (`PolicyRegistry.resolve_policy_at`). The leaf is usually
*not* your widget — a `PlotWidget`'s leaf is its scroll-area viewport (a plain
`QWidget`) — so register the policy against the **class that owns the
gesture**, and the ancestor walk finds it.

**Register once, at import** (module level, next to your widget):

```python
from PySide6.QtCore import Qt
from weave.widgetcore.interaction_contracts import (
    ContractRegistry, WidgetInteractionContract, InteractionPolicy,
)

class MyViewContract(WidgetInteractionContract):
    def __init__(self):
        super().__init__(InteractionPolicy(
            # Buttons the widget owns natively. Anything listed here is claimed
            # by the proxy when the widget ignores the press, so Qt forwards the
            # following moves into the widget (pan/drag/select).
            native_buttons={Qt.MouseButton.LeftButton, Qt.MouseButton.MiddleButton},
            captures_keyboard=False,     # True only if the widget needs arrow/typing keys
            needs_focus=False,           # True to grab scene focus on click
            suppresses_node_drag=True,   # lock node mobility during the gesture
        ))

ContractRegistry.register(MyCustomView, MyViewContract())
```

`ContractRegistry` matches by MRO, so registering a base class (e.g.
`pyqtgraph.PlotWidget`) covers subclasses. A node-local override is also
available via the `interaction_policy=` argument to
`WidgetCore.register_widget`.

**The right-mouse-button rule (important).** RMB is special because weave
routes it to its scene-level widget context-menu pipeline
(`Canvas.contextMenuEvent` → `get_binding_at` → `build_widget_menu`), which is
how your custom per-widget menus (registered via
`weave.widgetcore.menus.register`) appear. There are two patterns:

- **Simple (menu only):** leave RMB **out** of `native_buttons`. A right-click
  shows the weave menu; the widget never sees RMB gestures. Correct for most
  widgets.
- **Gesture + menu (advanced):** a widget that needs an RMB *drag* gesture
  (e.g. pyqtgraph's right-drag zoom) **and** the weave menu on an RMB *click*.
  Put `RightButton` in `native_buttons` (so the drag reaches the widget), then:
  1. disable the library's own menu (`plot.getPlotItem().setMenuEnabled(False)`);
  2. raise the weave menu yourself from a signal the library fires **only on a
     click, not a drag** — pyqtgraph emits `plot.scene().sigMouseClicked` for
     exactly that. Build the menu with the same `build_for(widget, binding,
     canvas)` weave uses, so custom menus still work;
  3. set `handles_own_context_menu = True` on the widget class, so weave's
     scene-level `contextMenuEvent` skips it (otherwise the OS context-menu
     event fires a *second* menu — and would fire it on a zoom drag too).

  `PyQtPlotNode` / `ThemeAwarePlotWidget` implement this: LMB pan, MMB pan,
  wheel + RMB-drag zoom, RMB-click → weave menu, no menu during a zoom.

**Rubber-band zoom box.** pyqtgraph's `RectMode` makes a left-drag draw a
zoom rectangle, but it *replaces* left-drag pan. To keep both, subclass
`pg.ViewBox` and switch to `RectMode` only for the duration of a modified drag
(e.g. Ctrl+LeftButton), restoring the persistent mode after — see
`ZoomBoxViewBox` in `weave/widgets/theme_plot.py`. Pass it via
`PlotWidget(viewBox=ZoomBoxViewBox())`. Result: plain LMB pans, **Ctrl+LMB
draws a zoom box**, RMB scales, wheel zooms — all at once.

**Pitfalls:**
- Registering the policy against the leaf/viewport class instead of the
  gesture-owning widget class -> the ancestor walk still finds nothing.
- `suppresses_node_drag=False` on a view widget -> the node can drift while
  you pan (should almost always be `True`).
- Putting RMB in `native_buttons` -> your custom widget context menu (and the
  generic copy/paste-value menu) stops appearing over the widget.
- Forgetting `setMenuEnabled(False)` on pyqtgraph -> pg's own menu shows
  instead of weave's.

---

## §13 — Action Widgets & Buttons

Action widgets (buttons) use `ACTION` policy. Their "value" is a presentation label, not graph state.

### 13.1 Using SyncButton (Recommended)

```python
from weave.widgets.sync_button import SyncButton

self._btn = SyncButton(initial_text="Run")
self._btn.clicked.connect(self.execute)
# No role=, no policy=: the contract supplies both — role INTERNAL
# (not a graph port) and policy ACTION (no persist, no eval).
self._widget_core.register_widget("btn", self._btn, add_to_layout=False)
```

- Auto-resolves to `ACTION` policy via the contract's `default_policy=ACTION`.
  **Do not pass `role=`** — a caller-supplied role overrides the contract's
  policy and would demote the button to `DEFAULT` (§5.2).
- Mirrors sync label, icon, tooltip, and enabled state automatically.
- Clicks on the dock mirror forward back to the source.
- **Collapsing label (on by default).**  Squeezed below its labelled
  width, a labelled icon button shows its icon alone instead of making
  a pane scroll sideways, and names itself in a tooltip; the label
  returns with the room.  Buttons side by side in one horizontal box
  layout decide **as a row**: when the row's labelled width does not fit,
  they all drop their labels together and give the freed room to the
  rest of the row.  A **node** is born wide enough for its labels; its
  minimum is the icons, so the user can drag it narrower, and a node
  squeezed that way keeps its width through later content changes.  A
  button without an icon never collapses.  Switch it per button
  (`SyncButton(..., collapsible=False)`, `set_collapsible(False)`), per
  class (`SyncButton.COLLAPSE_LABEL = False`) or for every collapsing
  button (`LabelCollapse.COLLAPSE_LABEL = False`,
  `weave.widgets.label_collapse`).  `SyncToolButton` does the same.
  Only the painting and the size change: `text()` and the mirrored value
  stay the label.  A labelled button with no icon has nothing to
  collapse to; the linter flags it (WV605).  Other wide widgets in the pane (a long checkbox or
  status text) still set its minimum width, so keep those short.

### 13.2 Updating Action Widgets

Use direct method calls, **never** `apply_port_value`:

```python
self._btn.set_label("Pause")      # SyncButton API
self._btn.setEnabled(False)       # Auto-propagates to mirror via event filter
self._btn.setToolTip("Working...")  # Syncs via display_properties
```

### 13.3 Custom Action Widget Template

```python
class StatusButton(QPushButton):
    label_changed = Signal(str)
    enabled_changed = Signal(bool)

    def set_label(self, text):
        if self.text() != text:
            self.setText(text)
            self.label_changed.emit(text)

    def changeEvent(self, event):
        super().changeEvent(event)
        if event.type() == QEvent.Type.EnabledChange:
            self.enabled_changed.emit(self.isEnabled())

    __mirror__ = MirrorContract(
        clone=lambda src, _b: type(src)(src.text()),
        read_value=lambda w: w.text(),
        write_value=lambda w, v: w.set_label(v),
        value_signal="label_changed",
        action_signal="clicked",          # mirror click-forwarding only
        display_properties=(("enabled", "enabled_changed"),),
        default_role="internal",          # topology: not a graph port
        default_policy=ACTION,            # policy: no persist, no eval
    )
```

---

## §14 — Decorative & Structural Widgets

Separators, headers, and custom dividers placed in the form layout (spanning rows with no port binding) are cloned into mirror panels via `MirrorManagerMixin`.

**Requirements:**
1. `__mirror__` must be a **class attribute** (inside the class body).
2. Store every constructor arg on `self` so the clone lambda can read it.
3. Declare `clone` only — no `read_value` / `write_value` / `value_signal`.

A separator has no look of its own: an `HLine` / `VLine` frame is
drawn by Lace's style, and the node body's transparency filter leaves
line frames alone, so a plain `QFrame(frameShape=QFrame.Shape.HLine)`
shows the same line as `SeparatorLine`.

```python
class SeparatorLine(QFrame):
    def __init__(self, margin: int = 2, parent=None):
        super().__init__(parent)
        self._margin = margin          # REQUIRED for clone lambda
        self.setFrameShape(QFrame.Shape.HLine)
        self.setProperty("opaque_bg", True)

    __mirror__ = MirrorContract(
        clone=lambda src, _b: SeparatorLine(margin=src._margin),
    )
```

**Sanity check if mirrors render incorrectly:**

```python
from weave.panel.mirror_contracts import resolve_mirror_contract
contract = resolve_mirror_contract(my_widget)
assert contract is not None, "__mirror__ missing or module-level"
clone = contract.clone(my_widget, None)
assert isinstance(clone, type(my_widget)), "clone returned wrong type"
```

### 14.1 Splitters inside composite widgets

A splitter in a node's form is dropped by the mirror walk; inside a
composite widget it travels with the widget.  Use `WeaveSplitter`
(`weave.widgets.weave_splitter`) -- its grip is Lace's, drawn by the
style like any Lace splitter -- and
`restack=True` for a side-by-side splitter whose panes should stack when
cramped -- a narrow dock or a narrow node alike:

```python
detail = WeaveSplitter(Qt.Orientation.Horizontal, restack=True)  # or restack=480 (px)
detail.restacked.connect(...)        # True on stacking, False on returning
```

A node sits at its content's minimum size, so a restacking splitter in a
node starts stacked and the node grows taller; widen the node and it
returns.  For a *vertical* splitter that is rarely wanted -- it would
start side by side, the node wider and shorter.  `bounded_only=True`
(opt-in) restacks only where the space is set from outside, inside a
scroll area's viewport such as a dock pane, and keeps the preferred
orientation where the host grows to fit, such as a node body:

```python
outer = WeaveSplitter(Qt.Orientation.Vertical, restack=True,
                      bounded_only=True)   # beside, in a short wide pane
```

Every restacking splitter measures what its scroll area's viewport shows
of it, and never turns its panes side by side where their minimum widths
do not fit across it.

`saveState()` / `restoreState()` keep the pane sizes, not a restack: a
state saved while stacked restores into the preferred orientation, and
the space the splitter has now decides again.  The linter flags a plain
`QSplitter` (WV606) and a vertical restacking splitter without
`bounded_only` (WV607).

---

## §15 — Dynamic Structure & Port Management

Remove widgets and ports safely:

```python
# 1. Unregister widget (severs signals, stops timers)
widget = self._widget_core.unregister_widget(name)

# 2. Remove from layout
if widget is not None:
    try:
        self._widget_core.layout().removeRow(widget)
    except Exception:
        pass

# 3. Remove graph ports (plural, takes a list)
self.remove_ports([name], is_output=False)
```

Cache invalidation is automatic. Do **not** manually call `set_dirty("port_removed")`.

Open panels and undo follow on their own:

- **Panels** re-sync after `widget_registered` / `widget_unregistered`, once per event-loop turn, and place each mirror where the node's layout has it — captions, headings, separators, splitters, group boxes and nested layouts included. Insert a new row at its final position *before* registering it.
- If you add, remove or move rows **without** (un)registering a widget (a separator, a heading, a reorder), call `self._widget_core.notify_structure_changed()` afterwards.
- **Undo** records a widget's value when it is registered, so its first edit is undoable. Restore a remembered value *before* `register_widget`, not after, or the recorded value is the default.

See `docs/CHANGE_NOTES_LATE_WIDGETS_AND_TABLES.md`.

---

## §16 — Port Registry & Custom Data Types

The `PortRegistry` is the central authority for port type definitions, color resolution, type casting, and connection validation. Built-in types occupy IDs `0-199`; custom types use `200+`.

### 16.1 Built-in Type Reference

| Category | Type | ID | Color Index | Python Type |
|---|---|---|---|---|
| **Generic** | Generic | 0 | 9 | `object` |
| | Dummy | 1 | 8 | `None` |
| **Numeric** | Number | 10 | 7 | `object` |
| | Float | 11 | 166 | `float` |
| | Int | 12 | 125 | `int` |
| **Bool** | Bool | 20 | 24 | `bool` |
| **String** | String | 30 | 59 | `str` |
| **Collections** | Collection | 40 | 221 | `object` |
| | List | 41 | 207 | `list` |
| | Tuple | 42 | 204 | `tuple` |
| | Set | 43 | 186 | `set` |
| | Dict | 50 | 139 | `dict` |
| | JSON | 51 | 140 | `str` |
| **Binary** | Bytes | 60 | 185 | `bytes` |
| **Flow** | Exec | 70 | 17 | `NoneType` |
| **Scientific** | NdArray | 80 | 135 | `np.ndarray` |
| | DataFrame | 81 | 36 | `pl.DataFrame` |
| **Image** | Image | 100 | 223 | `object` |
| | QImage | 101 | 222 | `QImage` |
| | QPixmap | 102 | 217 | `QPixmap` |
| | PILImage | 103 | 240 | `PIL.Image` |
| **Utilities** | DateTime | 110 | 58 | `datetime` |
| | Color | 115 | 237 | `QColor` |
| | PathBase | 120 | 62 | `Path` |
| | FilePath | 121 | 63 | `Path` |
| | DirPath | 122 | 65 | `Path` |
| | Enum | 130 | 64 | `Enum` |
| | Regex | 140 | 35 | `re.Pattern` |
| | Error | 145 | 23 | `Exception` |

### 16.2 Registering Custom Types

Use `PortRegistry.register()` from anywhere in your node code or plugin initialization. The method is **idempotent** on `name` — re-imports and reloads are safe.

```python
from weave.node.port_registry import PortRegistry

# Basic custom type
vector3_type = PortRegistry.register(
    name="Vector3",
    color_index=256,           # Optional: auto-assigned if omitted (256+ wrapped mod 256)
    type_id=200,               # Optional: auto-assigned if omitted (starts at 200)
    python_type=tuple,         # Optional: runtime Python type hint
    base_type_id=-1,           # Optional: parent type for upcasting (see 16.4)
    default=(0.0, 0.0, 0.0),   # Optional: default value or zero-arg factory
    validator=lambda v: isinstance(v, (tuple, list)) and len(v) == 3,
    formatter=lambda v: f"Vec3({v[0]:.2f}, {v[1]:.2f}, {v[2]:.2f})",
    casts_to={
        "List": list,           # Cast to List (by name)
        30: str,                # Cast to String (by ID)
        41: list,               # Cast to List (by ID)
    }
)
```

**Auto-assignment behavior:**
- Omit `type_id` -> auto-assigned from `200+` counter.
- Omit `color_index` -> auto-assigned from `256+` counter, wrapped `mod 256` into valid palette range.
- Explicit `color_index` out of range -> silently wrapped via modulo.

**Idempotency:** If the name (case-insensitive) is already registered, the existing `PortType` is returned and all other arguments are ignored. This prevents `ValueError` on re-imports, plugin reloads, and hot module replacement.

### 16.3 Using Custom Types in Nodes

Once registered, use the custom type in `add_input()`, `add_output()`, and `register_widget()` exactly like built-ins:

```python
@register_node
class VectorTransformNode(ThreadedNode):
    node_class: ClassVar[str] = "Math"
    node_subclass: ClassVar[str] = "Vector"

    def __init__(self, title="Vector Transform", **kw):
        super().__init__(title=title, **kw)

        # Use custom type by name
        self.add_input("vec", datatype="vector3")
        self.add_output("scaled", datatype="vector3")

        # Or use the returned PortType object
        self.add_output("as_list", datatype="list")

        # Widget registration with custom type
        self._widget_core.register_widget(
            "vec", self._vec_widget,
            role=PortRole.BIDIRECTIONAL,
            datatype="vector3",      # case-insensitive match
            default=(1.0, 0.0, 0.0),
        )
```

### 16.4 Type Inheritance & Upcasting

Define parent-child relationships via `base_type_id` to allow implicit connections without explicit casts:

```python
# Register a numeric hierarchy
PortRegistry.register("Scalar", type_id=200, color_index=150, python_type=float)
PortRegistry.register("Complex", type_id=201, color_index=151, python_type=complex, base_type_id=200)

# Now Complex can connect to Scalar ports (upcasting)
# Scalar CANNOT connect to Complex ports (no downcast)
```

The `PortType.can_connect_from()` method and `PortRegistry.get_converter()` both honor `base_type_id`:

```python
scalar = PortRegistry.get("Scalar")
complex_t = PortRegistry.get("Complex")

# Complex -> Scalar: valid (upcast)
ok, converter = PortRegistry.get_converter(complex_t, scalar)  # ok = True

# Scalar -> Complex: invalid (no downcast unless explicit cast registered)
ok, converter = PortRegistry.get_converter(scalar, complex_t)  # ok = False
```

### 16.5 Explicit Casts

Register outbound converters from your type to others using `casts_to`:

```python
PortRegistry.register(
    name="Vector3",
    type_id=200,
    casts_to={
        "List": list,           # by name (case-insensitive)
        41: list,               # by target type_id
        "NdArray": lambda v: np.array(v),  # guarded if numpy unavailable
    }
)
```

**Reverse casts** (other types -> your custom type) must be registered manually on the `_cast_registry`:

```python
# Allow List -> Vector3 conversion
PortRegistry._cast_registry[(41, 200)] = lambda lst: tuple(lst[:3])
# Allow String -> Vector3 (parse "1,2,3")
PortRegistry._cast_registry[(30, 200)] = lambda s: tuple(map(float, s.split(',')))
```

### 16.6 Persistence Across Sessions

Custom types (`type_id >= 200`) are tracked in memory during runtime. Call persistence methods to survive restarts:

```python
# On application startup (before any node creation)
PortRegistry.load_persistence("my_app_ports.json")

# Register your plugin's custom types (safe to call multiple times)
PortRegistry.register("MyCustomType", ...)

# On application shutdown (or after batch registrations)
PortRegistry.save_persistence("my_app_ports.json")
```

**What persists:** Only `type_id` and `color_index` mappings per type name. The full `PortType` metadata (validator, formatter, casts) must be re-registered at runtime.

**Failure modes handled:**
- Missing file -> starts fresh with default counters.
- Corrupted JSON -> logs warning, resets to clean state.
- Permission denied -> logs error, continues without persistence.

### 16.7 Color Resolution

Colors are resolved at render-time from the active theme's `trace_color_palette`:

```python
from weave.node.port_registry import PortRegistry

port_type = PortRegistry.get("Float")
color = PortRegistry.resolve_color(port_type.color_index)
# Returns QColor(0, 127, 255, 255) for index 166 (current theme)
```

If the StyleManager is unavailable or the index is out of range, falls back to neutral gray `QColor(128, 128, 128, 255)`.

### 16.8 Validation & Formatting

```python
port_type = PortRegistry.get("FilePath")

# Validate a value
is_valid = port_type.validator(Path("/tmp/test.txt"))  # True if file exists

# Format for UI display
label = port_type.formatter(Path("/tmp/test.txt"))  # "File(test.txt)"
```

### 16.9 Complete Custom Type Example

```python
from dataclasses import dataclass
from typing import Any, ClassVar, Dict, Optional
import numpy as np

from weave.node.port_registry import PortRegistry
from weave.node.threaded import ThreadedNode
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole

# 1. Register custom type (run at import time: a nodes/ module top-level or
#    the suite __init__ — see §2.1 — never inside a node's __init__)
PortRegistry.register(
    name="Quaternion",
    type_id=250,                    # explicit ID in custom range
    color_index=300,                # wraps to 300 % 256 = 44
    python_type=tuple,
    base_type_id=200,               # inherits from hypothetical "Vector" type
    default=(0.0, 0.0, 0.0, 1.0),   # identity quaternion
    validator=lambda q: isinstance(q, (tuple, list)) and len(q) == 4,
    formatter=lambda q: f"Q({q[0]:.3f}, {q[1]:.3f}, {q[2]:.3f}, {q[3]:.3f})",
    casts_to={
        "NdArray": lambda q: np.array(q),    # Quaternion -> NdArray
        30: lambda q: f"({', '.join(f'{x:.3f}' for x in q)})",  # -> String
    }
)

# Register reverse cast: NdArray -> Quaternion
PortRegistry._cast_registry[(80, 250)] = lambda arr: tuple(arr[:4])

# 2. Use in a node
@register_node
class RotationNode(ThreadedNode):
    node_class: ClassVar[str] = "Math"
    node_subclass: ClassVar[str] = "3D"

    def __init__(self, title="Rotation", **kw):
        super().__init__(title=title, **kw)

        self.add_input("rotation", datatype="quaternion")
        self.add_input("point", datatype="vector3")      # another custom type
        self.add_output("rotated", datatype="vector3")

        # ... build widgets, register with datatype="quaternion" ...

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        q = inputs.get("rotation", (0.0, 0.0, 0.0, 1.0))
        p = inputs.get("point", (0.0, 0.0, 0.0))

        # ... quaternion math ...
        result = self._rotate_point(q, p)

        return {"rotated": result}
```

### 16.10 Pitfalls

| # | Symptom | Cause / Fix |
|---|---|---|
| 1 | `ValueError: type_id 200 already registered` | Another type claimed the ID. Use auto-assignment (`type_id=None`) or check `_by_id` first. |
| 2 | Custom type color clashes with built-in | Colors wrap mod 256 by design; duplicate usage is permitted. Use explicit `color_index` for distinctiveness. |
| 3 | `datatype="mytype"` not found in node | Type not registered before node class is imported. Register at suite import time (nodes/ module top-level or suite `__init__`; see §2.1), not inside a node's `__init__`. |
| 4 | Cast not working (e.g., `List` -> `MyType`) | Reverse cast missing from `_cast_registry`. Register explicitly: `_cast_registry[(source_id, target_id)] = fn`. |
| 5 | Persistence file corrupted | `load_persistence()` handles this gracefully (logs + reset). Call `save_persistence()` atomically on clean shutdown. |
| 6 | `can_connect_from()` returns False unexpectedly | Check `base_type_id` hierarchy. Child can connect to parent, not vice versa. |
| 7 | Formatter/validator not called | These are on `PortType`, not `PortRegistry`. Access via `PortRegistry.get(name).validator(value)`. |

---

## §17 — Complete V6 Reference Implementation

```python
from typing import Any, ClassVar, Dict, Optional
import numpy as np

from PySide6.QtCore import Qt, Signal, Slot
from PySide6.QtWidgets import (
    QComboBox, QDoubleSpinBox, QFormLayout, QLabel, QPushButton, QFrame
)

from weave.node.base import VerticalSizePolicy
from weave.node.threaded import ThreadedNode
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import debounced

@register_node
class NumpyMathNodeV6(ThreadedNode):
    status_updated = Signal(str)

    node_class:           ClassVar[str] = "Math"
    node_subclass:        ClassVar[str] = "Array"
    node_name:            ClassVar[Optional[str]] = "NumPy Array Math (V6)"
    node_description:     ClassVar[Optional[str]] = "V6 declarative UI, push_display, and action routing."
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, parent=None):
        super().__init__(parent)
        self.set_title("NumPy Array Math (V6)")

        # 1. Widgets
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
        layout.addRow(sep)  # Auto-cloned decorative widget

        layout.addRow(self._clear_btn)
        layout.addRow(self._status_label)

        # 3. Register
        self._widget_core.register_widget("op", self._op_combo, role=PortRole.INTERNAL, default="Multiply")
        self._widget_core.register_widget("fill_val", self._fill_spin, role=PortRole.INTERNAL, default=1.0)
        self._widget_core.register_widget("status", self._status_label, role=PortRole.DISPLAY, datatype="str", add_to_layout=False)

        self._clear_btn.clicked.connect(self.execute)
        self._widget_core.register_widget("clear_btn", self._clear_btn, role=PortRole.INTERNAL, add_to_layout=False)

        # V6: Declarative visibility
        self._widget_core.bind_visibility(
            trigger_port="op",
            mapping={"Fill Constant": ["fill_val"]}
        )

        # 4. Mount & patch
        self.set_content_widget(self._widget_core)
        self._widget_core.patch_proxy()
        self._widget_core.refresh_widget_palettes()
        self.on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if self.is_compute_cancelled():
            return {"output": np.array([])}

        op = inputs.get("op", "Multiply")
        fill = float(inputs.get("fill_val", 1.0))

        if op == "Fill Constant":
            result = np.full(10, fill)
        elif op == "Add":
            result = np.arange(10) + fill
        else:
            result = np.arange(10) * fill

        return {"output": result}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        self._widget_core.push_display("status", "Computation complete.")
        self.status_updated.emit("Done")

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()
```

---

## §18 — Pitfall Checklist

| # | Symptom | Cause / Fix |
|---|---|---|
| 1 | `compute()` never sees a widget's value | Register as `PortRole.INTERNAL` (no `add_input`) or `BIDIRECTIONAL`/`INPUT` with matching `add_input`. |
| 2 | `INTERNAL` widget also created a graph port | You called `add_input()` for it. Remove `add_input`; `INTERNAL` is auto-gathered. |
| 3 | Button click cancels running `ThreadedManualNode` worker | Button resolved to `DEFAULT` policy instead of `ACTION`. Use `SyncButton` or pass `policy=ACTION`. |
| 4 | Status `QLabel` not updating in dock panel | Direct `setText()` bypasses WidgetCore. Use `push_display("status", "...")`. |
| 5 | Mirror panel doesn't reflect `setEnabled(False)` | Widget not registered, or you're calling `setEnabled` before registration. |
| 6 | Custom widget mirror appears dead | Forgot to connect inner signal to `_notify_value_changed`. |
| 7 | Custom widget value sync broken | Declared `__mirror__` with explicit `read_value`/`write_value` while also having a `USER` property. Use `clone` only for `CompositeValueWidget` subclasses. |
| 8 | Decorative widget wrong style in mirror | `__mirror__` is module-level (not class-level) or constructor args weren't stored on `self`. |
| 9 | Custom action button mirror doesn't forward clicks | `__mirror__` missing `action_signal="clicked"`. |
| 10 | `apply_port_value("btn", "Stop")` doesn't trigger `on_ui_change` | Correct behavior under `ACTION` policy. Use `btn.set_label("Stop")` instead. |
| 11 | Qt crash inside `compute()` | Accessing Qt objects from worker thread. Read strictly from `inputs` dict. |
| 12 | Undo history polluted during deserialization | Forgot `with self._widget_core.suppress_signals():` around restore logic. |
| 13 | Worker leaks stream frames after cancellation | `ThreadedNode` gates this automatically; if overriding `_on_stream_dispatch`, respect `self._is_computing`. |
| 14 | `on_ui_change` visibility logic causes layout storms | Replace with `bind_visibility()` in `__init__`. |
| 15 | High-frequency local UI updates from worker lag | Use a custom `Signal` + `@Slot` on main thread; inside slot use `push_display()`. |
| 16 | `remove_ports` throws | It is plural and takes a **list**: `self.remove_ports([name], is_output=False)`. |
| 17 | `ValueError: type_id 200 already registered` | Another type claimed the ID. Use auto-assignment (`type_id=None`) or check `_by_id` first. |
| 18 | Custom type color clashes with built-in | Colors wrap mod 256 by design; duplicate usage is permitted. Use explicit `color_index` for distinctiveness. |
| 19 | `datatype="mytype"` not found in node | Type not registered before node class is imported. Register at suite import time (nodes/ module top-level or suite `__init__`; see §2.1), not inside a node's `__init__`. |
| 20 | Cast not working (e.g., `List` -> `MyType`) | Reverse cast missing from `_cast_registry`. Register explicitly: `_cast_registry[(source_id, target_id)] = fn`. |
| 21 | Context menu drifts away from cursor as canvas zoom changes | `QMenu` parented to an embedded widget — the proxy repositions it through the scene transform. Create it parentless (`QMenu()`) and exec at `QCursor.pos()` (§20.2; lint WVW701/702). |
| 22 | Right-click on a composite widget shows *no* menu at all on canvas | The canvas resolves the registered binding widget; without a `widget_menus.register(Class, builder)` the lookup returns `None` and even the node menu is suppressed (§20.1; lint WVW703). |
| 23 | Panel mirror shows checkboxes/decisions on an *empty* view | Display state fed via public setters (`set_catalog`, `set_available`, …) is outside the value sync. Declare it in `display_properties` (§20.3; lint WVW309). |
| 24 | Selecting in a mirrored view doesn't update the dependent view | Node wiring exists only between source widgets. Add `action_signal`/`action_invoker` so the mirror interaction re-focuses the source (§20.4). |
| 25 | Node renders without an icon — not even the default | Icon stem has no `<stem>.svg` in the resolved icon dir, or a `Path(__file__).parent`-style resource path broke when the module moved a package level (lint WV105). |
| 26 | Node re-evaluates in an endless loop after connecting | A refresh method called from `on_evaluate_finished` fires `_notify_value_changed()` unconditionally. Notify only on real value change; use a display-state signal for mirror sync. |
| 27 | A node cannot be dragged narrower than a button's label | The button has no icon to collapse to. Pass `initial_icon=` or add the label to `SEMANTIC_CATEGORIES` (§13.1; lint WV605). |
| 28 | Two port labels read the same on a squeezed node | Their names share the first `label_min_chars` characters. Make them differ early (§4.3; lint WV207). |
| 29 | A node with a stacked splitter turns wide and short | A vertical `restack=True` splitter starts cramped in a node and turns side by side. Pass `bounded_only=True` (§14.1; lint WV607). |
| 30 | A splitter's grip is grey and ignores the theme | It is a plain `QSplitter`. Use `WeaveSplitter` (§14.1; lint WV606). |
| 31 | A display property never reaches the panel mirror | Its name is snake_case, so the resolver looks for `setLibrary_path()`. Name it `libraryPath` with `libraryPath()` / `setLibraryPath()` (§20.3; lint WVW310). |
| 32 | Selection, expansion or scrolling doesn't follow in the mirror | The composite wraps a view but doesn't forward `selectionModel()` / `expanded` / the scroll bars, or it called `setModel()` after wiring (§20.3; lint WVW311, WVW312). |

---

## §19 — Quick Decision Tables

### Which writer?

| Situation | Method |
|---|---|
| Restore / drive graph state | `apply_port_value(name, val)` |
| Update status / progress label | `push_display(name, val)` |
| Update button label | `btn.set_label(val)` (direct) |
| Disable a button | `btn.setEnabled(False)` (direct) |
| Receive upstream stream | Framework calls `apply_stream` via `on_upstream_stream` |
| Re-emit transformed stream | `self.emit_stream("out", val)` |

### Which role?

| Widget Purpose | Role |
|---|---|
| User-editable graph input | `BIDIRECTIONAL` (+ `add_input`) |
| Read-only result display | `DISPLAY` |
| Node-local config (mode, path) | `INTERNAL` |
| Graph output (produced by `compute`) | `OUTPUT` (+ `add_output`) |

### Which base class?

| Compute time | Trigger | Class |
|---|---|---|
| < 16 ms | Auto | `ActiveNode` |
| < 16 ms | Manual | `ManualNode` |
| >= 16 ms | Auto | `ThreadedNode` |
| >= 16 ms | Manual | `ThreadedManualNode` |

### Which policy?

| Widget Type | Auto-Resolved Policy | Explicit Override |
|---|---|---|
| Data input/output/config | `DEFAULT` | `debounced(ms)` for rapid typers |
| Status label, readout | `TRANSIENT` (via `DISPLAY` role) | — |
| Button, command surface | `ACTION` (via contract `default_policy=ACTION` *) | — |
| Saved view state | — | `PASSIVE` |
| Stream-only receiver | — | `STREAM_ONLY` |

---

*End of Guidelines. Adherence to these contracts ensures thread safety, undo integrity, and flawless dock mirror synchronization across the Weave ecosystem.*

\* **Exception:** if the widget is registered with an explicit `role=` (any role), the role's mapping wins and the contract's `default_policy` is ignored. This is how composite widgets like `ToolTreeWidget` (which carries `action_signal="tool_focused"` for panel mirroring) get `DEFAULT` policy when registered as `PortRole.INTERNAL` — enabling persistence, restoration, and eval triggering. `action_signal` itself never influences policy; it only wires mirror click-forwarding (§20.4).

## §20 — Composite Widgets: Context Menus & Panel Mirroring (NEW)

Everything in this section was learned the hard way while building the silk
node suite; the corresponding lint rules are WVW701/702/703, WVW309 and
WV105.

### 20.1 The two menu paths (and why both must exist)

A right-click over an embedded widget can surface a menu through two
distinct paths:

1. **Canvas path** — the scene's `contextMenuEvent` resolves the
   *registered binding widget* at the click position and calls its
   `weave.widgetcore.menus` builder (`build_for`). If no builder matches
   the widget's class (MRO-walked), `build_for` returns `None` and the
   canvas shows **nothing** — the node menu is suppressed too. This is why
   a composite widget (e.g. a `MarkdownWidget` wrapping a `QTextEdit`)
   appears to "have no right-click": the canvas resolves the *composite*,
   not its inner editor.
2. **Widget-local path** — `customContextMenuRequested` on the inner view,
   used when the widget is standalone or mirrored into a dock panel.

**Rule:** implement one `_create_menu()` and feed both paths:

```python
class MyListWidget(CompositeValueWidget):
    def __init__(self, parent=None):
        super().__init__(parent)
        ...
        self._list.setContextMenuPolicy(Qt.ContextMenuPolicy.CustomContextMenu)
        self._list.customContextMenuRequested.connect(self._show_context_menu)

    def _show_context_menu(self, _position):
        from PySide6.QtGui import QCursor
        menu = self._create_menu()
        if menu is not None:
            menu.exec(QCursor.pos())          # §20.2

    def _create_menu(self) -> Optional[QMenu]:
        menu = QMenu()                        # §20.2 — parentless!
        ...
        return menu


# Canvas registration (module level):
def _build_my_list_menu(widget, binding, canvas):
    return widget._create_menu()              # None ⇒ suppress all menus

widget_menus.register(MyListWidget, _build_my_list_menu)
```

For composites that wrap a stock editor, delegate to the stock builder
instead of writing one (`_build_textedit_menu(widget._text_edit, ...)`).

**Deliberate suppression:** read-only / informational views (overview
trees, detail panes) should suppress *all* menus: register them as a
no-push `DISPLAY` binding so the canvas can resolve them, and return
`None` from the builder.

### 20.2 Popup geometry inside a QGraphicsProxyWidget

Two Qt behaviors break naive menu positioning on a zoomable canvas:

* `QWidget.mapToGlobal()` does **not** traverse the graphics-view
  transform for proxy-embedded widgets. Any position computed with it is
  correct only at 100% zoom and drifts proportionally otherwise.
* A `QMenu` **parented** to an embedded widget is handed to the proxy,
  which repositions the popup relative to its parent *through the scene
  transform* — this overrides whatever coordinates `exec()` received.

Therefore: **parentless `QMenu()`**, opened at **`QCursor.pos()`** (the
physical cursor — transform-immune, and still correct for standalone and
dock-panel use). The stock canvas builders follow exactly this pattern.

### 20.3 Mirroring display state (`display_properties`)

The mirror engine syncs a composite's **value** automatically (USER
property). Anything else the widget shows — catalog rows, upstream caps,
inheritance markers, the entry of a detail pane — is *display state*: it
arrives via public setters called by the node (`set_catalog(...)` from
`on_evaluate_finished`) and never reaches the panel clone by itself.

Declare each display state in the contract as a
`(reader_property, notify_signal)` pair:

```python
class ToolTreeWidget(CompositeValueWidget):
    catalog_changed = Signal()                 # display-state notify

    def set_catalog(self, catalog):            # node-facing setter
        ...
        self.catalog_changed.emit()

    def catalog(self):                         # reader (bare name)
        return list(self._catalog)

    def setCatalog(self, catalog):             # writer (camelCase set…)
        self.set_catalog(catalog)

    __mirror__ = MirrorContract(
        clone=lambda src, _b: ToolTreeWidget(checkable=src._checkable),
        display_properties=(("catalog", "catalog_changed"),),
    )
```

Resolution rules: reader = `isProp()` → `prop()` → Qt meta-property;
writer = `setProp()` → Qt meta-property. The engine pushes once at wiring
and re-pushes on every signal emission, with the mirror's signals blocked
during the write (so emitting your notify signal inside the setter is
safe).

**Name it the Qt way.** `Prop` is the name with only its first letter
capitalised, so a snake_case name never resolves: `library_path` looks
for `setLibrary_path()`, not `set_library_path()`. An unresolved pair is
skipped with nothing but a debug log. Use `libraryPath` with
`libraryPath()` / `setLibraryPath()` forwarding to the node-facing setter,
as `setCatalog` does above (lint WVW310). State the value payload already
carries needs no display property at all.

**Views inside a composite.** `sync_selection=True` wires
`selectionModel()` on both ends, and `view_state_sync` wires
`expanded`/`collapsed` (signals, plus `expand()`/`collapse()`/`model()`),
`horizontalScrollBar()`/`verticalScrollBar()` and `horizontalHeader()`,
all in both directions. A composite that wraps a view has none of these
and must forward each to the inner view, or the sync silently does
nothing (lint WVW311). Selection sync stays on the selection model
current at wiring time, so refill the model in place rather than calling
`setModel()` again (lint WVW312).

**Rows cross by position.** A clone usually builds its own model, so
selected and expanded rows are matched by their (row, column) path, not
passed as index objects. That holds only while both ends order their
rows alike: a sortable view must sync its sort too (Veil's library does
it through its `tableLayout` display property), and a reload must keep
the sort the header shows. When the value already names the selected
record, avoid reloading the data on every value write; a reload per
click resets the model under the selection being synced.

**Order independence:** value and display state are pushed independently —
the widget must render correctly whichever lands first. Keep selection
state in memory (e.g. the checked-name set) and re-apply it on every
rebuild.

**Evaluation-loop hazard:** a setter that runs on every evaluation must
NOT call `_notify_value_changed()` unconditionally — that re-dirties the
node each cycle. Notify only when the logical value actually changed; the
display-state signal handles mirror sync.

### 20.4 Interaction round-trips (`action_signal` on views)

Node wiring like `tree.tool_focused → detail.show_tool` connects *source*
widgets only. A selection made in the **mirror** tree emits the mirror's
signal — which nothing consumes. Close the loop with the action proxy,
exactly like buttons forward clicks:

```python
__mirror__ = MirrorContract(
    ...,
    action_signal="tool_focused",
    action_invoker=lambda src, args: src.focus_tool(
        args[0].get("name") if args and isinstance(args[0], dict) else None
    ),
)
```

with a `focus_tool(name)` method on the source that programmatically
selects the row. Chain: panel click → mirror signal → invoker → source
selection → source signal → node wiring updates the dependent widget →
its display sync updates the dependent widget's mirror.

### 20.5 Icon hygiene

* Icon stems must exist: `node_icon = "foo"` requires `foo.svg` in the
  resolved icon directory or the node renders with **no** icon (not even
  the default). Lint WV105 checks `weave/resources/node_icons`.
* New menu/widget icons: drop Tabler-outline SVGs (`stroke-width="1.5"`,
  one line, `currentColor` kept) into `weave/resources/widget_icons` —
  a curated set, not the whole Tabler pack, so check `SvgIconLoader.has()`
  first and mind the spelling (`circle-check`, not `check_circle`).
  Both menu resolvers end at the same pool: `widget_menus._icon()`
  walks registered directories → `menu_icons` → `widget_icons`, and
  canvas menus (`menu_controllers._icon`) walk `menu_icons` →
  `widget_icons`. Curated sets and plugins always win for shared
  stems, so an icon never needs copying between the two directories.
* Resource paths derived from `__file__` (`parent / "resources"`) silently
  break when a module moves between package levels — prefer
  `parent.parent` anchored at the package root, and re-verify after any
  repackaging (this exact bug cost every node its icon once).

---

## §21 — Your Node Inside a Group

Users can group nodes (select two or more, **Ctrl+G** or *Group N Nodes*). A
group is a view over its members, not a copy: every member stays a live
node that evaluates, saves and undoes as before. What changes is where its
widgets are shown. This section lists what a node author has to keep true
for a node to work as a member. The design is in
`docs/NODE_GROUPS_PLAN.md`; the change notes are
`docs/CHANGE_NOTES_NODE_GROUPS.md`.

### 21.1 What the user sees

* The members are hidden. The group shows one pane per member in a
  splitter tree arranged like the members were on the canvas, each pane
  with a caption: the node's icon (`node_icon`, §20.5) and title, tinted by
  the member's state.
* The group's ports stand for the members' ports that are wired outside
  the group or not wired at all. Ports wired between members are internal
  and hidden. A port's label defaults to `Member · port`; the
  configuration dialog (the group button in the header, or *Configure
  Group…*) renames, hides and reorders ports, rewires inputs between
  members, switches captions and the layout, and removes members.
* The group's state slider sets every member's state; the group shows the
  worst state among its members.
* *Mirror to Panel* and the inspector show a group as its layout with one
  member panel per pane (§20.3 mirroring applies per member).
* *Ungroup* (**Ctrl+Shift+G**) puts the members back where the group
  says they belong, with their widgets, values and wires. Every group
  operation is one undo step.
* A group cannot be a member of another group.

### 21.2 Your WidgetCore moves; it is not cloned

Grouping moves the member's live `WidgetCore` out of the member's proxy
into the group's, and ungrouping moves it back. Bindings, interaction
policies (§12.3), popups and plot views keep working because they are the
same objects.

* **Do not cache** the proxy, the proxy's root widget or a parent widget
  of your core. Ask for them when you need them:
  `self._widget_core.get_proxy()`.
* Do not assume the core's top-level parent is your node's body.
* Popups follow §20.2 (parentless menu at `QCursor.pos()`), which is
  correct inside a group too.

### 21.3 Sizing inside a pane

Member widgets sit at the top of their pane. A widget takes the pane's
spare height only if a layout would stretch it — Qt's own rule: its
vertical size policy expands, or it may grow and its layout holds
something that expands.

* A table, plot, text view or list that should fill the pane needs a
  vertical `Expanding` policy (Qt's views have one by default). A form
  that holds such a widget stretches with it.
* Fixed-height content needs nothing: it stays at the top over a
  stretch.

### 21.4 Dynamic ports

A member may add or remove ports while grouped (§15): a dynamic port
count, or a count set by an input value. The group follows through
`port_added` / `port_removed`, one event-loop turn later, so a burst of
changes syncs once. Existing group ports keep their label, visibility
and place; a new port goes last on its side.

* Add and remove ports **only** through `add_input` / `add_output` and
  `remove_port` / `remove_ports`. Anything that edits `self.inputs` or
  `self.outputs` directly bypasses the signals; the group, undo and
  geometry miss it.
* Change structure on the GUI thread, never inside `compute()` — a
  `ThreadedNode` computes on a worker. When a port count is driven by an
  *input value*, resize on the GUI thread when the value arrives, and
  make `compute()` agree with the ports that exist.
* Keep port names stable across save, load and hot reload: the group
  refers to member ports by name.

### 21.5 Serialization, hot reload and state

* Members are saved as ordinary node records; the group is saved as its
  spec in the file's `"groups"` list. Nothing in `get_state` /
  `restore_state` needs to know about groups.
* Hot reload rebuilds a member as a new instance with the same UUID; the
  group is dissolved and rebuilt around it. A port the new code adds shows
  on the group, and a port it drops leaves.
* `set_state` on the group fans out to the members; a member's own
  COMPUTING and ERROR states stay its own.

### 21.6 Checklist

* [ ] No cached proxy, proxy root or parent widget (§21.2).
* [ ] Widgets that should fill the pane expand vertically (§21.3).
* [ ] Ports change only through the port API, on the GUI thread (§21.4).
* [ ] Port names are stable (§21.4).
* [ ] `node_icon` resolves, so the caption shows an icon (§20.5).

---

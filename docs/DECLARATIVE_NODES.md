# Declarative Nodes (`weave.spec`)

**Status:** Phase 1 of the node logic / UI split. Static and dynamic declarative nodes are supported; 78 nodes are converted (55 static, 23 dynamic). Hand-written V6 nodes keep working unchanged.

## Why

A V6 node is one class that is the node's logic, a `QGraphicsObject`, and the hand-built Qt form at once. That coupling means:

- a node cannot run without PySide6;
- every node repeats the same ~40 lines of construction recipe that the linter then has to police (WV111–WV116, WV5xx);
- any other front end, and any non-Python engine, would have to re-implement every node.

A **declarative node** separates the two. A `NodeDef` subclass declares its ports and controls as data and implements `compute(self, inputs, ctx)`. It imports nothing from Qt. A **host** brings it to life:

| host | module | what it does |
|---|---|---|
| canvas | `weave.node.spec_host` + `weave.widgetcore.spec_render` | generates the `QGraphicsObject` class and renders controls as Qt widgets |
| headless | `weave.spec.headless` | runs the same definition on the Qt-free engine, with control values held as plain data |

Both hosts feed inputs through the **same** `DataFlowCore._gather_inputs`, so the fallback, casting and precedence rules are identical by construction.

## A complete node

```python
from typing import ClassVar, List, Optional
from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (NodeDef, Execution, Input, Output,
                        Choice, Float, Display, Separator)

@register_node
class ArrayMath(NodeDef):
    node_class:       ClassVar[str] = "NumPy"
    node_subclass:    ClassVar[str] = "Math"
    node_name:        ClassVar[Optional[str]] = "Array Arithmetic"
    node_description: ClassVar[Optional[str]] = "Element-wise arithmetic"
    node_tags:        ClassVar[Optional[List[str]]] = ["numpy", "math"]
    node_icon:        ClassVar[str] = "math-symbols"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs  = (Input("A", "ndarray"), Input("B", "ndarray"))
    outputs = (Output("result", "ndarray"),)
    controls = (
        Choice("op", "Op", options=list(_OPS)),
        Separator(),
        Float("B", "Scalar B", default=1.0),   # backs input B while unconnected
        Separator(),
        Display("status", default="Idle"),
    )

    def compute(self, inputs, ctx):
        if ctx.is_cancelled():
            return {"result": None}
        arr = _OPS[inputs["op"]](inputs["A"], inputs["B"])
        ctx.display("status", f"shape: {arr.shape}")
        return {"result": arr}
```

Nodes whose `node_class` (`meta.class` in declarations) is `"Demo"` are left out of **Browse Nodes** and the canvas menu, but node search still finds them with `Demo` shown beside the name. In `graph.kinds`, index rows mark them with `"demo": true`.

The converted `weave/plugins/numpy/nodes/arithmetic.py` is this node; it went from 231 to 114 lines. Across the four pilot modules: 1,249 → 629 lines.

## Reference

### Execution

| `execution` | `compute()` runs on | triggered by | canvas base |
|---|---|---|---|
| `Execution.ACTIVE` (default) | main thread, < 16 ms | upstream / edits | `ActiveNode` |
| `Execution.MANUAL` | main thread | `ui.execute()`, pulses | `ManualNode` |
| `Execution.THREADED` | worker thread | upstream / edits | `ThreadedNode` |
| `Execution.THREADED_MANUAL` | worker thread | `ui.execute()`, pulses | `ThreadedManualNode` |

Headless, threaded definitions run synchronously in the caller's thread.

**`resident = True`** (any execution mode): where the node runs in a Python worker (`weave.sdk.worker`, a Rust-only host), its instance lives between computes instead of being built anew for each one. Use it for a node that loads a model or opens a file once. Each such node gets a worker process of its own, and `cleanup()` runs in it when the node is deleted. If the worker dies, the next compute builds the instance again from the saved state. In-process hosts already keep one instance per node, so the flag changes nothing there. The declaration carries `"resident": true` only when it is set.

### Ports

`Input(name, datatype="any", description="")` and `Output(...)`. Datatypes are the port-registry identifiers (`float`, `int`, `ndarray`, …). Saved graphs, declarations, plugin manifests and SDKs keep those identifiers.

Five built-in types show a friendlier name in the window and in messages; every other type (including plugin types) shows its registered name:

| Name shown | Identifier to write |
|---|---|
| `Any` | `any` or `generic` |
| `Array` | `ndarray` |
| `Float` | `float` |
| `Integer` | `int` |
| `Table` | `dataframe` |

### Controls

The role of a control is **derived, never declared**:

- a value control named after an `Input` is that port's fallback while it is unconnected (`BIDIRECTIONAL`);
- any other value control is node-local configuration (`INTERNAL`).

Both are saved with the graph and arrive in `compute()`'s `inputs`.

| control | value | Qt widget | notes |
|---|---|---|---|
| `Float(name, label, default, minimum, maximum, decimals, step, suffix)` | `float` | `QDoubleSpinBox` | |
| `Int(name, label, default, minimum, maximum, step, suffix)` | `int` | `QSpinBox` | |
| `Bool(name, label, default, text)` | `bool` | `QCheckBox` | |
| `Choice(name, label, options, default)` | option value | `QComboBox` | options: `"text"` or `("label", value)` |
| `Text(name, label, default, placeholder, multiline)` | `str` | `QLineEdit`; `QTextEdit` with `multiline=True` | debounced 300 ms by default; a multi-line box is a tall row |
| `Path(name, label, default, mode, filters, placeholder, history)` | `str` | `PathPickerWidget`; `PathHistoryPicker` with `history` | `mode`: `"file"`, `"folder"` or `"save_file"`; `history=N` keeps the last *N* paths (newest first) in a dropdown. A path joins it when picked in the dialog or the dropdown, or when typing ends. The list is the node's, saved in its state as `path_history: {control: [paths]}`, not with the value |
| `TextList(name, label, default, placeholder, editable, mode)` | `list[str]` | `TextListWidget` | items added, removed, moved, edited; `mode="folder"` / `"file"` adds a browse button (each path once) |
| `PermissionTree(name, label, default)` | `list[{"path", "mode"}]` | `PermissionFileTreeWidget` | a folder tree with a three-state box per path: blocked, read (partly checked), read + write. The value is the rules; a rule covers its subtree and the longest one wins (`weave.library.file_access`). The node shows the tree its folders with `ctx.display(name, scope(roots, ceiling=None))`; with a `ceiling` (upstream rules) a path keeps its grant until lowered and never rises above it. GPUI lists folders through the host (`fs.list`) |
| `Display(name, label, default, muted=True)` | — | `QLabel` | read-only; write with `ctx.display` / `ui.display` |
| `Progress(name, label)` | — | `QProgressBar` | read-only; values 0.0–1.0 |
| `Action(name, label, on_click="method", icon=None, tone=None, icon_only=False)` | — | `SyncButton` | calls `self.<method>(ui)` on the main thread; the look is described in [NODE_LAYOUT](NODE_LAYOUT.md#buttons) |
| `Separator()`, `Heading(text)` | — | rule / bold label | layout only |

Every named control also accepts `description=` (tooltip) and `show_when=("trigger", value_or_tuple)`, the declarative form of `bind_visibility`. Value controls accept `debounce_ms=`.

Labels are written without a trailing colon; the Qt renderer adds it.

In `weave-gpui`, hovering a control's caption (or a checkbox or button) shows its description; a control with no caption shows it anywhere on its row. Ports show theirs, with name and type, on the port and its label. A node's title shows `meta.summary`, else `meta.description`. Long text wraps.

### What `compute()` may use: `ctx` (any thread)

| call | effect |
|---|---|
| `ctx.display(name, value)` | update a `Display` / `Progress`. Replaces the `status_updated` Signal/Slot pair. |
| `ctx.is_cancelled()` | poll in loops (WV303 checks for it) |
| `ctx.stream(port, value, throttle_ms=None)` | preview a value downstream mid-run (`emit_stream`) |
| `ctx.progress(percent)` | coarse progress (`report_progress`) |

### What main-thread hooks may use: `ui`

Action handlers and `on_finished(self, ui)` receive `ui`:

- `execute()`
- `display(name, v)`
- `get(name)`, `set(name, v)`
- `set_enabled(name, flag)`
- `set_label(action, text)`
- `set_busy(flag)`
- `cached(port)`
- `pulse(port, payload=None)`: fire an `exec` output. Each node wired to it gets the default `on_pulse`: a manual node runs, any other node is marked dirty. `TextFileWriter` pulses `on_saved` from `on_finished` after a write.

Never call these from `compute()`.

### Optional hooks

- `on_finished(self, ui)`: main thread, after a successful run.
- `on_stream(self, port, value, ui)`: main thread, when an upstream node streams a preview (`ctx.stream`) into input `port`. Show it with `ui.display`; the real value still arrives through `compute()`. Without it, the host writes the preview into the control of the port's name. `GenericDisplay` shows streamed values this way. The headless engine delivers no streams; `SpecHeadlessNode.on_upstream_stream` calls the hook directly.
- `cleanup(self)`: node deleted.
- `get_state(self)` / `set_state(self, state)`: extra runtime state kept on `self`. Control values are saved automatically. Changing this shape is a state change: declare `node_state_api` (WV520).
- `__init__(self)` with no arguments: per-node runtime state, for example `self.timer_state`.

### Validation

Contradictions fail **at import** with `SpecError`, not as a dead control at runtime:

- duplicate names;
- a control named after an output;
- a `Display` or `Action` named after an input;
- a `show_when` trigger that is not a value control, or a value that is not one of its options;
- an `on_click` method that does not exist;
- a `Choice` default that is not an option.

## Dynamic structure: ports and controls that change

Many nodes change shape at runtime. A declarative node does not add or remove anything itself. It says **what its shape depends on** and **what the shape is for given facts**; the host does the rest.

```python
@register_node
class MultiFloat(NodeDef):
    inputs   = (Input("count", "int"),)
    controls = (Int("count", "Count", default=2, minimum=1, maximum=32),
                Separator(),
                Dynamic())                       # where structure() controls go
    structure_keys = ("count",)                  # what the shape depends on

    def facts(self, values):                     # optional: reduce to JSON
        return {"count": max(1, min(32, int(values["count"])))}

    def structure(self, facts):                  # pure: facts -> extra ports/controls
        n = facts["count"]
        return Structure(
            outputs=[Output(f"float_{i}", "float") for i in range(n)],
            controls=[Float(f"internal_float_{i}", f"Float {i}") for i in range(n)])
```

### The four patterns

| pattern | structure key | example | `facts()` |
|---|---|---|---|
| count | a control, optionally fed by an input of the same name | `multi_output` | `{"count": n}` |
| mode | a `Choice` | `advanced_paths` | default (the value itself) |
| data | an input with no control | `slicer` | the array reduced to `{"shape": [...]}` |
| type | an input with no control | `type_adapter` | `{"type": "float"}`; the output is retyped |

### When the host reshapes

The host re-derives facts and, if they changed, calls `structure()` and makes the node match:

- **On control edits.** This includes undo and redo, which are programmatic edits.
- **After every run**, using the values gathered for that run on the main thread. This is how upstream data drives the shape: an upstream `count`, an incoming array's shape, an incoming value's type.
- **When a wire feeding a structure key is unplugged.** The key's control takes over immediately.
- **On load**, before saved values are applied.

*Effective values.* A structure key's value is:

- its control's value while the input of that name is unconnected;
- otherwise the last upstream value gathered for it.

A data-only key that has not seen data yet is **unknown**, and an unknown key never reshapes. A loaded slicer therefore keeps its saved dimensions until real data arrives, instead of collapsing on the first UI event.

### What reshaping keeps

The host diffs the new shape against the live node by name:

- **Kept.** Everything that survives by name is kept as is: widget, value, wires, port object.
- **Retyped in place.** A port whose datatype changed keeps its position, wires and UUID (`NodePort.set_datatype`). Wires the new type cannot carry are cut and parked.
- **Parked.** A removed port's wires and a removed control's value are remembered for the session. If a later shape brings that name back, they return: a count change 4→2→4, a mode switch and back, or an **undo**. Undo of "count 4→2" restores the ports, their wires and their values. Hand-written nodes brought the ports back empty.
- **Reconfigured in place.** A control whose declaration changed but kept its kind is updated without a rebuild: ranges, step, suffix, tooltip, caption. The slicer's index range follows the array size this way.

- **Panels and undo follow.** An open panel re-syncs in the node's order after a reshape, separators and headings included, and keeps the mirrors of rows that survived. A new or returning control is undoable from its first edit; a returning parked value is its undo baseline (`docs/CHANGE_NOTES_LATE_WIDGETS_AND_TABLES.md`).

`structure()` must be a pure function of `facts`. Its result is validated like a static declaration. A contradictory shape is refused: the node keeps its previous shape and the error is logged on the canvas (raised headless).

### Inside node groups

A declarative node satisfies the group rules (guidelines §21.4) by construction:

- **Port API only.** Every reshape goes through `add_input` / `add_output` / `remove_ports`, on the GUI thread, so the group follows through `port_added` / `port_removed`.
- **New ports go last on their side**, the same rule the group uses.
- **Names are stable**, so the group's references to member ports survive save, load and hot reload.
- **Retypes reach the group.** An in-place retype has no add/remove signal, so `NodePort.set_datatype` forwards it to the member port's group alias. Without that, the group port would keep the old type and colour.
- **`compute()` and the ports agree.** For an input-driven count, `facts()` and `compute()` apply the same clamp, so the shape the ports show and the shape computed cannot drift (`DYNAMIC_PORTS_CHECK.md`, cause 2).

`tests/test_spec_groups.py` covers the four reshape kinds (count edit, upstream count, data-driven controls, retype) while grouped.

### Saving and loading

- **Saving.** Facts are saved as `state["structure"] = {"facts": …}` and must survive JSON. Numpy scalars raise `FactsError`; convert them with `int()` / `float()`.
- **Loading.** The host rebuilds the shape from the saved facts *before* applying values, so every saved control has a binding to land in.
- **Older files.** Files saved before a node was declarative have no `structure` record. Implement `legacy_facts(state)` to read the hand-written class's key (`numpy_slicer_node`, `type_adapter`, `mode_meta`). Without it, facts come from the saved control values, which is enough for `multi_output`.

### Validation

Also at import:

- a `structure_key` that names no input or control;
- `structure_keys` without a `structure()`;
- a `Dynamic()` marker on a static node;
- more than one `Dynamic()` marker.

## Identity and compatibility

- `@register_node` on a `NodeDef` registers the **generated canvas class**. It has the definition's name and module, so the registry, the serializer (`class`, `suite`), hot reload and saved graphs see the same identity as a hand-written class of that name. Widget names equal control names, so `widget_data` is unchanged.
- The decorated **module name stays bound to the definition**. Code that built a canvas node directly with `CountdownTimer()` now uses `weave.spec.registration.canvas_class(CountdownTimer)()` or `NODE_REGISTRY.get_node_class("CountdownTimer")()`. `tests/test_bulk_restore.py` is the one place that needed this.
- Without PySide6, `@register_node` registers the definition itself, so headless tools can still enumerate a suite.
- `tests/data/legacy_pilot_graph.json` was saved by the **hand-written** pilot implementations. `tests/test_spec_nodes.py` loads it into the declarative ones and asserts that every value, wire, title and identity survives and that a re-save is identical.

## Running headless

```python
from weave.engine.headless import HeadlessNode, connect
from weave.spec.headless import instantiate

node = instantiate(ArrayMath)
node.set_param("op", "Multiply (A * B)")
connect(source.output("out"), node.input("A"))
node.request_data("result")
node.displays["status"]          # what the canvas label would show
node.click("btn_start_pause")    # press an Action
```

`weave.spec.headless.build_registry(*defs)` plugs definitions into `weave.engine.serializer.load_graph`.

## Linter

`weave_lint` reads `NodeDef` declarations from the AST: ports, controls, derived roles, and widget classes through `SPEC_CONTROLS`, a mirror of the renderer's table that a test keeps in step.

- Port, datatype, `compute()`, version and state-signature rules apply unchanged.
- Rules about code the host now writes (`rules.SPEC_EXEMPT`: WV102, WV111–WV117, WV120, WV501–WV508, WV512–WV514) do not apply.
- A class deriving from a project-local `NodeDef` subclass (for example `MultiFloat(_MultiOutputBase)`) is declarative too, and inherits the declarations it does not repeat.
- WV303 (poll for cancellation) applies only to **threaded** declarative nodes, since nothing can cancel a main-thread run.
- For a dynamic node, the state signature includes fingerprints of `structure()`, `facts()` and `legacy_facts()`, since that code decides which controls get saved. Editing them is a conscious manifest change, the same as a custom `get_state`.
- Converting the pilots changed no persisted payload; `tests/data/legacy_*.json` load byte-identical `widget_data`.
  - Static pilots: four of the six kept an identical state signature. The two range nodes differ only by the `str`→`string` label, and the old 2D signature was blind to ports built in a loop.
  - Dynamic pilots: their entries were regenerated because shape code is now part of the signature.
  - Baseline entries for findings that no longer exist were pruned, 11 in total.

## Converting a V6 node

1. Base class becomes `NodeDef`; set `execution`.
2. `add_input` / `add_output` calls become `inputs` / `outputs` tuples.
3. Each `register_widget` + `form.addRow` pair becomes one control with the **same name**. Drop `role=`, since it is derived. A `debounced(n)` policy becomes `debounce_ms=n`.
4. `bind_visibility(trigger, {value: [names]})` becomes `show_when=(trigger, value)` on each dependent.
5. `compute(self, inputs)` becomes `compute(self, inputs, ctx)`. `self.status_updated.emit(x)` becomes `ctx.display("status", x)`. `self.is_compute_cancelled()` becomes `ctx.is_cancelled()`. `self.emit_stream` becomes `ctx.stream`.
6. Button slots become `Action(..., on_click="method")` handlers taking `ui`. Direct widget pokes become `ui.set_enabled` / `ui.set_label` / `ui.display`.
7. Delete the rest: signals, slots, `cleanup`, `on_ui_change`, mounting and patching.
8. Keep `node_title` if the old default title differed from `node_name`.
9. Dynamic nodes: replace the rebuild routine, the `_sync_*` keys in `compute()` results and the custom `get_state` / `restore_state` with `structure_keys` + `structure()` (+ `facts()` to reduce data, + `legacy_facts()` to read the old save key). Keep port and control names identical.
10. Run `python -m weave_lint node <file>`. If WV521 fires, compare `state_signature.signature_parts` before and after. If only labels changed, regenerate that class's manifest entry. If a persisted name or type changed, bump `node_state_api` and add `migrate_state`.

## Converted so far

| node | file | exercises |
|---|---|---|
| `ScalarMath`, `ScalarFunction` | `library/python_math.py` | threaded, `Choice`, input-backing `Float`, `Display` |
| `ArrayMath` | `plugins/numpy/nodes/arithmetic.py` | widget type ≠ port type (float control backing an `ndarray` port) |
| `ArrayRange1D`, `ArrayRange2D` | `plugins/numpy/nodes/range.py` | `(label, value)` choices, `Int`, `Heading`, `show_when` |
| `CountdownTimer` | `library/countdown_timer.py` | manual threaded, `Action`, enable/relabel, streams, `Progress`, `on_finished`, runtime state |
| `MultiFloat/Int/Text/BoolOutputNode` | `library/multi_output.py` | **dynamic, count** (control or upstream), inherited base definition |
| `PathOperations` | `library/advanced_paths.py` | **dynamic, mode**: a port table per mode |
| `ArraySlice` | `plugins/numpy/nodes/slicer.py` | **dynamic, data**: controls from the array's shape, ranges follow sizes, per-dimension `show_when` |
| `DetectType` | `library/type_adapter.py` | **dynamic, type**: output retyped in place |

Behaviour notes:

- The countdown's bar binding is now `progress_bar`, no longer sharing the `progress` output's name. The bar was never persisted.
- The old `node_streamed → apply_stream` hookup, which pushed raw 0–1 stream values into a 0–1000 bar, is gone.
- The unused `result_changed` / `array_changed` / `values_changed` signals are gone; nothing connected to them.
- **Slicer fix.** Its per-dimension Index / Start / Stop / Step values never reached `compute()`: they were registered `BIDIRECTIONAL` with no input ports, which the engine never reads, so "Index 3" returned element 0. They are now node-local controls and work. They are not input ports; that would be a one-line change if wanted.
- **Type adapter.** The output is retyped in place, so a downstream wire survives a type change whenever the new type can still feed it. The old node dropped it on every change. Bools still report `"float"`, as before.
- **Combo values (framework fix).** `widgetcore.adapter.generic_set` treated any `int` as an index, and `True` is an `int`. Writing `True` to a `("True", True), ("False", False)` combo selected "False", so `MultiBoolean` values flipped on every load, and int-valued choices whose values are not their indices could not be restored. It now matches item data first (type-strictly), then a plain int as an index, then text.

## Next

- **Static-port nodes using only supported widgets.** About 41 more: `basic`, `basic_converter`, `list_generators`, `paths`, most of the numpy plugin.
- **Remaining dynamic nodes.** `ArrayCreate` and `range_nd` are the count pattern (per-dimension ports and controls) and convert like `multi_output`. `weave/plugins/numpy/DYNAMIC_PORTS_CHECK.md` lists what is broken in them today. Converting them addresses causes 1–5 there by construction: a wired `dims` drives the structure, one clamp is shared, rows are keyed rather than inserted at `rowCount() - 2`, ports and bindings change together, and undo returns wires and values.
- **Undo of shape changes.** Undo works through value undo plus parking, which is session-only. Parked wires do not survive a save. A first-class "structure changed" undo command is possible if needed.
- **Port order.** Ports that a shape *adds* go at the end of their side. Removals are typically trailing, so this matches the old nodes, but a structure that inserts ports in the middle would see them appended.
- **New control kinds** for the remaining 23 nodes: path picker, multi-line text, code editor, markdown, table view, plot, file tree, folder list. Each needs a semantic spec (what the value is) plus a renderer entry. Plot and table are *displays of output data* and belong with a "view" concept, not as editable controls.
- **Silk** stays hand-written until the above exist. It is the most UI-heavy suite.

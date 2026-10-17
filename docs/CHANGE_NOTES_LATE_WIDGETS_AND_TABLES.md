# Change notes: widgets registered late, panel order, editable tables

Three gaps showed up for nodes that change shape after they are on the canvas: dynamic port counts, data-driven controls, declarative reshapes. The first two also affect hand-written V6 nodes on upstream.

## 1. Undo baselines for late widgets

**Before.** `UndoManager` recorded each widget's value once, when it wired the node. A widget registered later had no recorded value, so its first edit only stored one and pushed nothing. That edit could not be undone.

**Now.** The manager follows `WidgetCore.widget_registered` / `widget_unregistered`:

- it records the value at registration;
- it drops the record at unregistration;
- it disconnects when the node is removed or the manager is cleared.

**Declarative nodes.** A declarative node that brings back a parked value restores it *before* registering, so the restored value is the baseline. Hand-written nodes should do the same.

Tests: `tests/test_undo_late_widgets.py`.

## 2. Panels keep the node's order

**Before.** A widget registered after its panel opened was appended at the end. Captions were kept, but headings and separators that came with it were never mirrored. A reshaped slicer showed its open panel as `[status, Dim 0…, Dim 1…]` with no separators until reopened.

**Now.** `weave/panel/mirror_reconcile.py` (`MirrorReconciler`) makes the panel match the node's `WidgetCore` layout in one pass. The same pass builds a fresh panel.

| Concern | How |
|---|---|
| Order | Taken from the source layout, recursively: form, grid and box layouts; nested layouts; `QSplitter` / `WeaveSplitter` (orientation, restacking, pane sizes); `QGroupBox`; plain `QWidget` / `QFrame` containers. |
| No flicker | Each mirror is keyed: by port for bound widgets, otherwise by the source object. Mirrors are *moved*, never rebuilt, so value, focus, selection and scroll survive. An unchanged layout is not touched. The pass runs with the panel's updates suspended and never returns to the event loop mid-way. A new widget is never shown before it has a parent, which would flash a window. |
| Coalescing | `widget_registered`, `widget_unregistered` and `WidgetCore.structure_changed` schedule one pass per event-loop turn. An unregistered port's mirror is disconnected at once, so it cannot write to a port that is gone. |
| Nothing lost | A binding inside a container the panel cannot mirror (a tab widget, a scroll area) is appended at the end of the panel. The container is reported once. |

**Signal.** `WidgetCore.notify_structure_changed()` emits `structure_changed`. Call it after adding, removing or moving rows without (un)registering a widget. Declarative nodes emit it after every reshape.

**Behaviour change.** Splitters, group boxes and plain containers used to be dropped from panels with a warning. They are mirrored now. `tests/test_mirror_coverage_warnings.py` checks the warning with a `QTabWidget` instead.

Tests:
- `tests/test_mirror_reconcile.py`
- `tests/test_spec_dynamic.py::test_an_open_panel_follows_a_reshape_in_order`
- `tests/test_spec_groups.py::test_a_grouped_members_panel_follows_a_reshape_in_order`

## 3. Tables edited through item delegates

### Mirrors of any bound item view

A panel shows a node's table, tree or list on the *same model*. Its copy used to copy only the selection and sorting flags. Three things went wrong:

- **Edit triggers** fell back to Qt's default: any key press edits. A node table that was read-only or edited on double-click only could be edited by typing in the panel.
- **Delegates** were not copied. A cell the node edits through a combo box or a bounded spin box took free text in the panel, which was then written unvalidated into the shared model.
- **Column sizes and hidden columns** were lost.

`mirror_contracts.wire_view_setup()` now runs right after the model is shared. It copies the edit triggers, the header layout and every delegate (view-wide, per column, per row). Qt warns against sharing one delegate between views, so each mirror gets its own copy (`clone_delegate`), tried in this order:

1. `delegate.clone_for(view)`, if the delegate defines it;
2. a new stock `QStyledItemDelegate` / `QItemDelegate`;
3. a subclass that can be built without arguments, with the source's plain-Python attributes copied over.

A delegate that cannot be copied gets a read-only stand-in, plus one warning per class.

### Cell edits as port values: `weave.widgets.editable_table`

A cell edit changes only the model. For a bare view it was therefore not undoable, triggered no compute and was not saved. `EditableTableView` makes the rows its port value:

- **Value.** A list of rows, each a list of `EditRole` cell data.
- **Signal.** `value_changed` fires once per event-loop turn, so one edit or one paste is one undo entry. Undo and load write without emitting.
- **Panel.** The panel shows a plain `QTableView` on the same model, so the data is never copied. A panel edit reaches the node through the model, by the same path as a canvas edit.
- **Ready-made delegates.** `ChoiceDelegate` and `NumberDelegate`; both define `clone_for`.

Each undo entry is a snapshot of the whole table, so the view suits parameter tables of tens to hundreds of rows. Bulk data stays read-only (`numpy_table`, `polars_table`).

Tests: `tests/test_editable_tables.py`.

### Not done yet

- **Cell-level undo commands** (row, column, old, new), for large editable tables.
- **A declarative `Table` control** in `weave.spec`: columns given as `(name, Float/Int/Choice/Text)`, rendered as an `EditableTableView` with the matching delegates, and a list value in `ctx`.
- **Delegates set after the panel opened.** They are not copied until the panel is rebuilt.

# Numpy plugin: check dynamic port creation

**Status:** open for `NumpyArrayNode` and `range_nd`; the slicer is
resolved (see *Update* at the end). Reported 2026-10-03 while making node groups follow
members whose ports change (`GroupNode.sync_ports`, see
`docs/NODE_GROUPS_PLAN.md`, "Fixes after phase 6").

The "basic" array node, `NumpyArrayNode` (`nodes/array.py`), is broken in
two ways:
- the `dims` input port does not behave correctly;
- the `dim_N` ports and their widgets are not created or removed dynamically.

Check every numpy node that adds or removes ports or widgets at runtime:

| Node | File |
|---|---|
| `NumpyArrayNode` | `nodes/array.py` (broken) |
| `range_nd` node | `nodes/range_nd.py` |
| slicer node | `nodes/slicer.py` |

## What the framework expects

- Ports are added and removed only through `add_input` / `add_output` and
  `remove_port` / `remove_ports`. These emit `port_added` / `port_removed`,
  and several parts of Weave rely on those signals:
  - the undo manager;
  - node groups;
  - geometry (`_rebuild_after_port_change`).
- Structural changes (ports, widget rows) happen on the GUI thread, never in
  `compute()`. Under `ThreadedNode`, `compute()` runs on a worker thread.
- A port and its widget binding come and go together. Save, load, undo and
  redo must all end with the same `dim_N` ports, widgets and values.

## Suspected causes in `NumpyArrayNode` (not yet reproduced)

1. **A wired `dims` drives no structure.**
   - `dims` is `BIDIRECTIONAL`. The ports are resized only in
     `on_ui_change`, from `get_port_value("dims")`, which is the spinbox.
   - When `dims` is fed by a wire, `compute()` reads `inputs["dims"]` and
     builds the shape from `dim_0..dim_{n-1}`. Those ports may not exist,
     so it silently falls back to `_DEFAULT_DIM_SIZE`.
   - Nothing on the GUI thread grows or shrinks the `dim_N` ports and rows
     to match the wired value.
   - Wanted: when a wired `dims` value arrives, resize the ports on the GUI
     thread, through a queued signal or the hook the framework provides for
     upstream values, before or alongside compute.
2. **The value can drift from the structure.**
   - `compute()` clamps `dims` on its own and never compares it with
     `_current_dims`.
   - A value above `MAX_DIMS`, or below 1, from upstream gives a shape that
     differs from the ports shown.
3. **Row insertion assumes a fixed footer.**
   - `_add_dim` inserts at `form.rowCount() - 2`, assuming the footer is
     always the last two rows.
   - Anything that adds a row after the footer, such as a visibility
     binding, breaks this.
   - Track the footer widget's row (`form.getWidgetPosition`) instead.
4. **`restore_state` removes stale ports without `is_output=False`.**
   - It calls `remove_ports(stale)` without the flag, then unregisters
     widgets for `range(self._current_dims)`.
   - If ports and bindings ever disagree, for example after a failed
     partial resize, some are left behind.
5. **Wires to removed `dim_N` ports.**
   - `remove_ports` drops their traces.
   - Check that undo of a dims change restores both the ports and those
     wires: the undo manager baselines on `port_added` / `port_removed`.
6. **`on_ui_change` always calls `resume_content_notify(True)`**, even
   when nothing changed. Check that this does not trigger extra resizes or
   evaluations.

## Tests to add (`tests/test_numpy_dynamic_ports.py`)

- Spinbox `dims` 1 → 3 → 2:
  - the ports `dim_0..dim_{n-1}` exist, and so do their widget rows;
  - `port_added` / `port_removed` fire once per port;
  - the node resizes.
- Wire an int source into `dims` and change its value: ports and rows follow
  without touching the spinbox, and the output shape matches.
- A `dims` value out of range from upstream is clamped the same way for the
  structure and for the shape.
- Wire into `dim_1`, reduce `dims` to 1, then undo: the port, the wire and
  the value come back.
- Save → load round-trip with 3 dims and custom sizes.
- The same node inside a group (`group_nodes`): changing `dims` updates the
  group's ports (`tests/test_group_members.py` shows the pattern).
- Repeat the relevant cases for `range_nd` and the slicer node.

## Update (2026-10-16): slicer converted

`NumpyArraySlicerNode` is now a declarative dynamic node
(`docs/DECLARATIVE_NODES.md`, "Dynamic structure").  What that settles
for it:

- **Data drives the structure on the GUI thread.**
  - The array's shape is reduced to `{"shape": [...]}`; the host reshapes
    after each run from the values gathered on the main thread.
  - The shape is saved with the node, so a loaded graph shows its
    dimensions before data arrives.
- **Rows are keyed, not positional.** There is no `rowCount() - n`
  arithmetic.
- **Ports and bindings come and go together.**
  - Changes go only through the port API, so `port_added` and
    `port_removed` fire.
  - A dimension that returns gets its values back, and with them anything
    undo needs.
- **Fixed on the way.** The per-dimension Index / Start / Stop / Step
  values never reached `compute()`: they were `BIDIRECTIONAL` with no
  ports. They are now node-local controls and work.
- **Covered by tests.**
  - `tests/test_spec_dynamic.py`: load an old file, compute parity with
    the hand-written node, the slicer fix, reshape on ndim change.
  - `tests/test_spec_groups.py`: data-driven controls while grouped.

`NumpyArrayNode` and `range_nd` are the count pattern, the same as
`multi_output`, which is converted and covered for every case in *Tests
to add*:

- spinbox count;
- wired count, where the control does not move;
- one clamp for structure and output;
- undo that restores port, wire and value;
- save/load;
- in a group.

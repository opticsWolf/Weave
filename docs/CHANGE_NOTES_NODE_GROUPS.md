# Change Notes: Node Groups

**Date:** 2026-10-03
**Branch:** `dev_gui` (`fdd97a4` … phase 8)
**Plan:** `docs/NODE_GROUPS_PLAN.md` (design, as-built notes per phase)
**Node author guide:** `Weave_Custom_Node_Implementation_Guidelines - v6.md` §21

---

## What it is

Two or more nodes can be grouped into one **group node**. A group is a view
over live members, not a copy: the members stay ordinary nodes that
evaluate, save and undo as before. The group shows their widgets, stands in
for their ports, and carries their state.

| You do | You get |
|---|---|
| Select ≥ 2 nodes, **Ctrl+G** or *Group N Nodes* | A group at the members' bounding box, titled `Group: A + B + …`, coloured like the first member |
| Look at the group | One pane per member in a splitter tree inferred from the members' layout; each pane has a caption (icon, title, state tint) over the member's own widgets |
| Wire to a group port | The wire goes to the member port the group port stands for |
| Click the group button (ring, left of minimize) or *Configure Group…* | The configuration dialog: ports (label, show, order, rewire inputs between members), layout (captions, side by side / stacked per split, reset to inferred), members (remove) |
| Move the state slider | Every member's state; the group shows the worst member state |
| **Ctrl+Shift+G** or *Ungroup* | Members back where the group says they belong, with widgets, values and wires |
| *Mirror to Panel* / an inspector on a group | A dock with the group's layout and one member panel per pane |
| Save, load, duplicate, delete, hot reload | All work on groups |

Every group operation is one undo step.

## User-visible changes

- **Canvas menu** on a node selection: *Group N Nodes*. On a group:
  *Configure Group…*, *Ungroup*, *Add Inspector*, *Mirror to Panel*.
- **Shortcuts:** Ctrl+G groups the selection, Ctrl+Shift+G ungroups the
  selected groups.
- **Look:** a double outline (the inner stroke runs in the body and ends
  straight at the header), a ring button in the header, captions per pane
  in the node header's (unselected) title style.
- **Header icon:** a group shows the group icon (`stack-2`) by default.
  The dialog's Layout tab can pick a member's icon instead; the choice is
  saved with the group.
- **Ports:** every member port that isn't wired between members is exposed
  and visible. The dialog can hide free ports; a port wired outside can't
  be hidden. When a member adds or removes ports while grouped, the
  group's ports follow.
- **Panels:** a group mirror follows the group through edits (same dock);
  ungrouping or deleting the group closes it.
- **Files:** format version **4.1** adds a `"groups"` list (one spec per
  group). Members are saved as ordinary nodes at their place in the group,
  so a file opened without group support still lays them out. A file
  without `"groups"` has no groups. Missing members are dropped from the
  group; with fewer than two left the group is not restored. Problems are
  listed under "GROUPS" in the load summary.
- **Menu icons** (Tabler outline, MIT, like the existing set): `stack-2`
  for *Group*, `stack-pop` for *Ungroup*, `adjustments` for *Configure
  Group…*.

## For node authors

Most nodes need nothing. Check §21 of the guidelines if your node:

- caches its proxy, proxy root or a parent widget (the WidgetCore moves
  into the group's proxy);
- has a table, plot or view that should fill the pane (needs a vertical
  `Expanding` policy);
- adds or removes ports at runtime (only through the port API, on the GUI
  thread; see `weave/plugins/numpy/DYNAMIC_PORTS_CHECK.md` for a node
  known to get this wrong).

## Code map

| Module | Role |
|---|---|
| `weave/group/model.py` | `GroupSpec`, `SplitNode`, `GroupPortEntry`; validation, dict round-trip, port reconciliation (Qt-free, on mypy's list) |
| `weave/group/layout.py` | Layout inference: X-Y cut of the members' rects (Qt-free) |
| `weave/group/node.py` | `GroupNode`: alias ports, member state, port sync, caption icons |
| `weave/group/body.py` | `GroupBody`, `MemberPane`, `MemberCaption`, `CaptionIcon` |
| `weave/group/splitter.py` | `WeaveGroupSplitter`, `build_splitters` |
| `weave/group/ports.py` | Alias ports (`make_group_port`, `is_group_port`) |
| `weave/group/ops.py` | `group_nodes`, `ungroup`, lookups |
| `weave/group/commands.py` | `GroupNodesCommand`, `UngroupCommand` |
| `weave/group/edit.py` | `GroupEdit`, `apply_edit` (the dialog's one undo macro), `fit_spec` |
| `weave/group/dialog.py` | `GroupConfigDialog` |
| `weave/group/persist.py` | Restore on load, around hot reload and rehydration; duplicate |
| `weave/group/panel.py` | `GroupPanel` for docks |
| `weave/panel/group_view_mixin.py` | A `NodePanel` bound to a group shows a `GroupPanel` and follows rebuilds |

## Tests

`tests/test_group_model.py`, `test_group_layout.py`, `test_group_ops.py`,
`test_group_ports.py`, `test_group_look.py`, `test_group_fixes.py`,
`test_group_dialog.py`, `test_group_persistence.py`,
`test_group_members.py`, `test_group_panel.py`, `test_group_icon.py`.

## Known limits and follow-ups

Listed in the plan, §9:

- Nested groups, reusable group templates, collapsing panes, and splitting
  a mirrored group into member panels on ungroup are not in v1.
- **Panel state isn't saved with a file:** `get_panel_state` /
  `restore_panel_state` support groups, but no host calls them yet.
- **Dock splitter sizes aren't stored:** the group's own splitter sizes are
  saved with the file, but sizes changed inside a group's dock panel are
  not.
- Undo of a member's port change while grouped is not covered by tests.

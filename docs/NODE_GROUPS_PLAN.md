# Node Groups — Proposal and Plan

**Status:** plan agreed (open questions settled 2026-10-03, §10). Phases 1–8
done. Follow-ups in §9: panel state and dock pane sizes done; the header
contrast guard and the button galleries deferred; the frozen group mirror
fixed, and a grouped node's panels are let go (§7, after phase 8); session
layouts and sidebar pinning done.
**Goal:** "melt" selected nodes into one group node. Their widgets sit in a single
body, split by splitters in roughly the layout the nodes had on the canvas. The
group's ports stand in for the members' ports. A dialog configures the ports and
the internal wiring. A group can be ungrouped again and mirrored to a dock panel.

---

## 1. The core decision: a group is a *view*, not a subgraph

There are two ways to build this.

**A. Subgraph group.** The group node owns its members and runs them itself.
The members leave the canvas graph, and the group node is a real dataflow node
whose `compute()` pulls through an inner graph.

**B. View group (recommended).** The members stay real, live nodes on the canvas,
with all their wires, and evaluate exactly as before. They are only *hidden*.
The group node is a visual shell:

- its body shows the members' own widgets, moved into a splitter layout;
- its ports are *alias ports*, each standing in for one member port;
- traces are drawn to the alias port instead of the hidden member port.

B is the right choice for Weave, because almost everything it needs already exists:

| Need | Already in Weave |
|---|---|
| Draw a trace to a port other than its real end | `NodePort.get_visual_target()`, used by minimized nodes' summary ports (`port.py:355`, `trace.py:288`) |
| Hide / show single ports | `NodeGeometryMixin.set_port_visible()` |
| Restacking splitter panes in a node body | `WeaveSplitter(restack=True)` |
| Mirror a node's widgets into a dock | `NodePanel.bind_node()` |
| Group several edits into one undo step | `UndoManager.begin_macro()` / `CompoundCommand` |
| Port type compatibility | `PortType.can_connect_from()` |

What B gets for free, and A would have to rebuild:

- **The engine stays untouched.** There is no new evaluation path; dirty
  propagation, barriers, threaded and multiprocess nodes, streams and pulses all
  keep working.
- **Headless runs and old files stay correct.** A saved file lists the members as
  ordinary nodes and ordinary connections. The group is an extra `"groups"` record
  that the headless loader simply ignores, so the graph computes the same with or
  without the GUI.
- **Ungrouping is trivial.** Nothing was rewired, so ungrouping only shows the
  members again.
- **Node behaviour stays the same.** Hot reload, ghosts (missing classes), widget
  undo and interaction policies keep working, because every member is still the
  node it was.

The cost of B is that every place that walks "all nodes" must learn that a member
of a group is hidden (§6). That list is finite, and a test can check it.

A would only pay off for reusable, parameterised sub-graphs ("make this a
component and drop it in five times"). That is a different feature, and a
view group doesn't block it later (§9).

---

## 2. What the user sees

### 2.1 Creating a group
- Select two or more nodes, then use the right-click menu: **Group N Nodes**
  (shortcut `Ctrl+G`).
- The group appears where the selection's bounding box was. The members vanish,
  and their widgets now sit in the group's body.
- The group is titled from its members, `Group: Source + Filter + Plot`, in
  member order (top-left to bottom-right). The title is editable like any title.
  Its header colour is the top-left member's (topmost, then leftmost,
  whatever the selection order), and the other members take it too;
  recolouring the group recolours them (2026-10-04, below).
- **Title length:** at most 64 characters (`GROUP_TITLE_MAX`), cut at whole
  member names, never inside one. Names are added while they fit; if any are
  left out, the title ends in ` + …`, and the ` + …` counts toward the 64.
  Example: `Group: Source + Filter + Plot + …`. The first name is always
  included whole: if it alone is longer than the limit, the title is longer
  than 64 rather than cut inside a name.
- The title is set once at creation. Later member changes don't rename a group,
  so a title the user edited is never overwritten.

### 2.2 The body
- The members' widget areas are arranged by a **splitter tree** inferred from
  their canvas layout (§4.2). Nodes side by side become a horizontal split,
  nodes stacked become a vertical split, and nested arrangements give nested
  splitters.
- Each pane has a slim **caption**: the member's icon and title, tinted by its
  state (ERROR, DISABLED, PASSTHROUGH, computing). Captions are **on by
  default** and can be turned off in the dialog.
- The splitters are draggable and restack when the group gets narrow, like every
  WeaveSplitter.

### 2.3 Ports
- **Exposed** ports are every member port *not* wired to another member. That
  covers both ports wired to the outside and free ports, and all of them start
  **visible**.
- **Internal** ports are member ports wired to each other. They are not exposed,
  and the traces between them are hidden. An output that feeds both a member and
  the outside stays exposed, so its outside traces have a port to end at.
- Exposed ports are listed on the group's edges, inputs left and outputs right,
  in member order (top-left to bottom-right). Each label reads `Member · port`
  by default and can be renamed in the dialog.
- A free exposed port can be hidden in the dialog. A port wired to the outside
  can't be hidden (the dialog greys the checkbox, with a tooltip explaining why).
- Dragging a new wire to or from a group port wires the member port behind it.

### 2.4 Header symbol and outline
- A **group button** in the header, left of the minimize button (a painted
  ring with a dot, in the minimize button's colours), opens the configuration
  dialog.
- **Double outline:** the normal outline plus a second stroke round the body,
  inset by a small gap (theme tokens `group_outline_gap`, default 3 px, and
  `group_outline_width`). The header stays plain.
  Selection recolours both strokes. This reads as "group" at any zoom, is clearly
  different from the selection highlight, and survives every theme because it
  uses the outline colour. A thick outline could be mistaken for selection or
  focus, which is why I'd avoid it.

### 2.5 Right-click menu on a group node
- **Configure Group…** opens the dialog.
- **Ungroup** (`Ctrl+Shift+G`).
- **Mirror to Panel** / **Add Inspector**: the existing items, which for a group
  build a group panel (§2.8).
- Duplicate and Delete work on the group and all its members.

### 2.6 Configuration dialog
A `FramelessLaceDialog` (Lace 0.9.0+, so it follows the theme), with three tabs:

1. **Ports.** One row per member port:

   | Show | Group label | Member | Port | Type | Direction | Wired to |
   |---|---|---|---|---|---|---|

   - **Wired to** is a combo box. For an input it offers `(exposed)` or any
     *compatible* member output (filtered by `PortType.can_connect_from`); for an
     output it shows its internal targets. Choosing a member output wires the two
     internally, so the port drops out of the exposed list. Choosing `(exposed)`
     removes that internal wire.
   - Inputs already wired to the outside warn that rewiring them internally
     replaces the outside wire, since an input takes one connection only.
   - Rows can be reordered by dragging; the order is the group's port order.
2. **Layout.** Show captions, reset the layout to the inferred one, and the
   split orientation per level.
3. **Members.** The member list. **Remove from group** gives one node back to
   the canvas; the group dissolves if fewer than two members remain.

There is an **Ungroup** button at the bottom left, and **OK / Cancel**. All
changes are applied on OK as one undo step.

### 2.7 Ungrouping
Via the dialog or the right-click menu. The members reappear at their *original
positions relative to the group*, so a group that was moved takes its members
along. Their widgets go back into their own bodies, the hidden internal traces
reappear, and the group node is removed. It is one undo step.

### 2.8 Mirroring to a dock panel
**Mirror to Panel** on a group opens a dock with a **group panel**:

- the same splitter tree as the group, holding one `NodePanel` per member, each
  bound to its member with all of NodePanel's sync behaviour;
- captions as in the group;
- splitters inside the dock restack to fit the dock (`bounded_only=True`).

The panel follows group changes: members added or removed, or a layout reset,
rebuild it. Ungrouping, or deleting the group, **closes the dock**. Panel state
is saved under the group's UUID.

---

## 3. Data model

```python
@dataclass
class GroupPortEntry:
    member: str            # member node UUID
    port: str              # member port name
    is_output: bool
    label: str | None      # None → "Member · port"
    visible: bool = True
    order: int = 0

@dataclass
class SplitNode:                         # the layout tree
    orientation: str | None = None       # "h" / "v"; None for a leaf
    sizes: list[int] = field(default_factory=list)
    children: list["SplitNode"] = field(default_factory=list)
    member: str | None = None            # leaf: member node UUID

@dataclass
class GroupSpec:
    uuid: str
    title: str
    pos: tuple[float, float]
    size: tuple[float, float]
    members: list[str]                           # node UUIDs
    offsets: dict[str, tuple[float, float]]      # member pos − group pos
    layout: SplitNode
    ports: list[GroupPortEntry]
    captions: bool = True
    header_color_index: int | None = None
    minimized: bool = False
```

The `GroupSpec` is the whole truth about a group. The `GroupNode` is built from
it, the dialog edits a copy of it, undo stores two of them, and the file saves
it. Members are referenced by UUID only, never by object, which is what makes
hot reload, ghosts and undo safe (§6).

**File format.** The top level gains `"groups": [GroupSpec, ...]`, written
after `"connections"`. Member nodes and their connections are written exactly as
today. `FORMAT_VERSION` goes up by one. Old files have no `"groups"`, so they load
unchanged; a file with groups opened by an older Weave just shows the members
ungrouped.

---

## 4. Architecture

New package `weave/group/`:

| Module | Contents |
|---|---|
| `model.py` | `GroupSpec`, `SplitNode`, `GroupPortEntry`; to/from dict; validation |
| `layout.py` | `infer_layout(rects) -> SplitNode` (§4.2); `build_splitters(tree, panes)` |
| `splitter.py` | `WeaveGroupSplitter(WeaveSplitter)` |
| `ports.py` | `make_group_port` / `is_group_port`: plain `NodePort`s that stand in for member ports |
| `node.py` | `GroupNode(Node)` |
| `body.py` | `GroupBody(QWidget)`: splitter tree of `MemberPane`s |
| `ops.py` | `group_nodes()`, `ungroup()`: the live operations |
| `commands.py` | `GroupNodesCommand`, `UngroupCommand` |
| `edit.py` | `GroupEdit`, `apply_edit()`: the dialog's changes as one undo step |
| `persist.py` | restoring groups after a load, a hot reload, a rehydration; duplicating |
| `dialog.py` | `GroupConfigDialog` |
| `panel.py` | `GroupPanel` for docks |

### 4.1 GroupNode
- It subclasses `Node`, **not** `BaseControlNode`: it has no `compute()`, no
  cache and no dirty flag. That keeps it out of the engine by construction.
- It holds a `GroupSpec` and member references resolved by UUID through the
  canvas index, and re-resolves them after hot reload and undo.
- **State** is derived from the members:
  - shown: the worst member state (ERROR > computing > DISABLED/PASSTHROUGH >
    NORMAL), plus a computing pulse while any member computes;
  - the header's state slider *sets* the state on all members, as one undo macro.
- **Size:** its minimum is the `GroupBody` minimum, i.e. the sum of the member
  panes' minimums plus the gutters. A member's `notify_content_changed()` is
  forwarded to the group (members get a `_group` back-reference, which the
  geometry mixin checks).
- **Minimize** works like any node. The alias ports' visual target chains to the
  group's summary ports (§4.4).

### 4.2 Inferring the layout ("similar fashion as on the canvas")
This uses a recursive guillotine cut over the member rectangles (an X-Y cut):

1. Project all rectangles onto the X axis. If there is a gap that no rectangle
   spans, cut there: this is a **horizontal** split (panes side by side).
   Otherwise try Y: a **vertical** split.
2. Recurse into each side. Split along the widest gaps first, so that three
   columns become one 3-pane splitter, not nested 2-pane ones.
3. **No clean gap** (the nodes overlap): sort by centre along the axis with the
   larger spread, and cut at the largest jump between neighbouring centres.
   Overlapping layouts thereby still give a sensible tree.
4. Pane sizes start from the members' widths or heights on the canvas, scaled to
   the group's size.

This is a pure function on rectangles, so it gets a full unit-test table: rows,
columns, an L-shape, a grid, overlaps and a single node.

### 4.3 WeaveGroupSplitter and the body
I'd add a thin subclass of `WeaveSplitter` rather than a parallel class, so the
look and the restacking stay Lace's and shared. It adds:

- **pane identity:** the member UUID per index, so `saveState()` and rebuilds
  map sizes to members, not positions;
- `setChildrenCollapsible(False)` and `restack=True`;
- `to_tree()` / `from_tree()` for `SplitNode`.

`GroupBody` builds the tree. Each leaf is a `MemberPane`: a caption plus the
member's **live `WidgetCore`**, *moved* out of the member's proxy root into the
pane. It is moved, not cloned, so every interaction policy, popup, pyqtgraph view
and widget-undo binding keeps working unchanged. On ungroup the `WidgetCore`
goes back into the member's `NodeWidgetHost` (`set_content` already does the
reparenting).

Points to handle when moving the widgets:

- **Theme root:** `theme_mixin` sets attributes on the widget core's window
  (`theme_mixin.py:159-263`). That window is now the *group's* proxy root, so
  the `WidgetCore` must be re-themed after a move, and the group's
  `_ProxyRoot`-equivalent must be translucent like every node's.
- **Popup z-raise:** `NodeWidgetHost._on_popup_open` must raise the *group's*
  host. The widget core finds its host through the window, not the node.
- **Interaction router:** `NodeProxyWidget` resolves policies from the leaf
  widget under the mouse (`components.py:641`), which works in any proxy. A test
  should pin that member widgets still get their policies inside a group.

### 4.4 Alias ports
- A group port is a plain `NodePort` on the group with `_stands_for` set to the
  member port. It owns **no traces**: `connected_traces` stays empty and the
  real trace stays on the member port. Like a summary port, it paints
  "connected" from the member port's traces.
- A member port gets `_alias: NodePort | None`, the group port. Its
  `get_visual_target()` becomes:
  1. if `_alias` is set, return `_alias.get_visual_target()` (this chains to the
     group's summary port when the group is minimized);
  2. otherwise the existing minimized logic.

  Traces already call `get_visual_target()` on both ends, so outside traces bend
  to the group with no change to `NodeTrace`.
- **Wiring through an alias:** `ConnectionFactory.create()` and the drag state
  (`connection_drag.py:66`) resolve a group port to its member port before
  anything else.
  A trace is therefore only ever created between real member ports, which keeps
  serialization, undo and the engine unchanged.
- **Moving the group** updates the traces of all aliased member ports (one
  `update_path()` each, from `GroupNode.itemChange`).
- **Internal traces**, where both ends are members, are hidden with
  `setVisible(False)` and shown again on ungroup.

### 4.5 Header button and double outline
- `HeaderIconButton` is a small generalisation of `MinimizeButton` (hover,
  themed icon colour, click signal). `MinimizeButton` becomes one instance of it,
  and `DiamondButton` (the group's) a second. `NodeHeader` lays out a right-aligned list of
  buttons instead of one.
- `NodeHeader.paint` / `NodeBody.paint` get an `outline_style` (`"single"` /
  `"double"`) from the node config. Double draws the existing path, then the
  same path inset by `gap + width` (`QPainterPathStroker` or the rounded rect
  rebuilt with a smaller radius). GroupNode sets `"double"`.

### 4.6 Operations and undo
`ops.py` holds the three live operations, each idempotent and driven only by
specs:

- `group_nodes(canvas, nodes) -> GroupSpec` infers the layout and ports, creates
  the GroupNode, then hides the members, moves their widgets, hides internal
  traces and sets the aliases.
- `ungroup(canvas, spec)` reverses `group_nodes` exactly.
- `apply_spec(canvas, old, new)` handles dialog edits:
  - port labels, order and visibility;
  - layout and captions;
  - members removed;
  - internal wiring, as the difference between the two specs' wire lists, using
    the existing `AddConnectionCommand` / `RemoveConnectionsCommand`.

Undo commands:

- `GroupNodesCommand(spec)`: `redo` calls group, `undo` calls ungroup.
- `UngroupCommand(spec)`: the reverse.
- *As built (phase 5):* no `apply_spec` / `EditGroupCommand`. `edit.apply_edit`
  records a macro of existing commands instead: ungroup, the connection
  commands, a move for removed members, regroup. See phase 5 below.
- `EditGroupCommand(old, new)` wraps `apply_spec`. When wires change, it runs
  inside an undo macro with the connection commands.

Delete and duplicate of a group run as macros over the members plus a
group command. `RemoveNodesCommand.undo` restores the members, then the group
command rebuilds the group.

### 4.7 Dock panel
`GroupPanel(QWidget)` builds a `WeaveGroupSplitter` tree from the group's
`SplitNode`, with a `NodePanel` bound to each member at each leaf:

- `MenuControllers.cmd_mirror_node` and the dynamic inspector check for
  `isinstance(node, GroupNode)` and build a `GroupPanel` in place of a
  `NodePanel`;
- the panel listens to `GroupNode.spec_changed` (rebuild) and to
  `destroyed` / ungroup (close or fall back);
- `get_panel_state` / `restore_panel_state` (`commands/panels.py`) save it with
  `"kind": "group"` and the group UUID, restored after the groups.

---

## 5. Serialization and session

- `Serializer.serialize` writes `"groups"` from each GroupNode's spec. The member
  positions written are their *virtual* positions (group pos + offset), so a file
  opened without group support lays them out correctly.
- `deserialize` restores nodes, then connections, then groups (calling
  `group_nodes` from the saved spec, without inferring), then panels. It skips
  members that failed to load; a ghost member keeps its pane with the ghost's
  body.
- Session snapshots and recovery go through the same serializer, so they
  need nothing extra. That includes the `"panels"` section (format 4.2,
  §9 "Saving panel state"): an autosave, a relaunch handoff and a
  recovery carry the open panels like a save does.
- The headless loader (`engine/serializer.py`) ignores `"groups"`. A test pins
  that a grouped file computes the same headless.

---

## 6. Everything that walks "all nodes"

These places need the "member of a group" rule: skip, forward to the group, or
keep as is. Each gets a test.

| Place | Rule |
|---|---|
| Select all, rubber band | Hidden items are not selectable, so nothing to do; just pin it |
| Minimap | Skip hidden nodes (check it uses `isVisible`) |
| Duplicate / clone (`node_manager.clone_nodes`) | Cloning a group clones its members plus a new spec with new UUIDs; a hidden member can't be selected alone |
| Delete | Deleting a group deletes its members |
| Hot reload (`canvas/hot_reload.py`) | It rebuilds a member as a new instance with the same UUID. Before the swap, `ungroup` the affected groups without an undo record; after it, regroup from the spec |
| Static panels bound to a member | Stay bound; NodePanel follows the member node, which still exists |
| Dynamic inspector on selection | A group selected → `GroupPanel` |
| Focus / zoom-to-node, search | A hidden member resolves to its group |
| Shake-to-disconnect | Applies to the group's alias ports through `target` |
| Minimized members | Expanded first, and their stored size kept for ungroup |
| `interaction_router` policies | Unchanged (§4.3), pinned by a test |
| Orchestrator / agent tools that list nodes | List members with `group` = UUID; the group as an extra entry |

---

## 7. Phased plan

Each phase ends usable and tested. Every phase is roughly one PR.

**Phase 1 — model and layout (no UI).** *Done.*
- `model.py`, `layout.py` (X-Y cut), dict round-trips.
- Tests: the layout table; spec validation.
- As built, all Qt-free and on mypy's checked list:
  - `weave/group/model.py`: `GroupSpec`, `SplitNode`, `GroupPortEntry`, with
    `to_dict` / `from_dict` (versioned, `SPEC_VERSION = 1`) and `problems()` /
    `validate()`, which list every problem at once (`GroupSpecError`).
    Also the title rule (`group_title`), port inference (`infer_ports`) and
    `build_spec`, which assembles a new group's spec from rectangles, titles,
    ports and wires. Phase 2 calls `build_spec` with what it reads off the canvas.
  - `weave/group/layout.py`: `infer_layout`.
  - Tests: `tests/test_group_layout.py` (the case table, sizes, determinism,
    40 random arrangements) and `tests/test_group_model.py` (titles, ports,
    build, JSON round trip, every validation rule).

**Phase 2 — group, ungroup, body.** *Done.*
- `GroupNode`, `GroupBody`, `WeaveGroupSplitter`, `MemberPane`.
- `ops.group_nodes` / `ungroup` on the live canvas: hide members, move widget
  cores, hide internal traces.
- Context menu "Group N Nodes" / "Ungroup"; `GroupNodesCommand` / `UngroupCommand`.
- Tests:
  - group/ungroup round-trip restores positions, widget parents, trace
    visibility and widget values;
  - undo/redo;
  - evaluation results unchanged while grouped;
  - interaction policies still fire inside the group.
- As built:
  - `weave/group/splitter.py`: `WeaveGroupSplitter` (restacking, not
    collapsible, `to_tree()`), and `build_splitters(tree, panes)`, which
    tags each pane with its member UUID. It lives here, not in the Qt-free
    `layout.py`.
  - `weave/group/body.py`: `MemberPane` (caption plus the adopted member
    widgets: `adopt()` / `release()`) and `GroupBody` (the pane tree,
    `set_captions()`, `to_tree()`).
  - `weave/group/node.py`: `GroupNode(Node)`, built from a spec;
    `current_spec()` reads position, size, title and the live layout back.
    **Hidden members follow the group:** moving the group moves each member
    to group position plus offset, so a member's own position is always
    where ungrouping puts it, and anything reading it (saving, the minimap)
    is right. `GroupCores` stands in for `_widget_core`: the canvas asks it
    what is under the mouse, and it answers from the group's proxy, with
    bindings resolved through the member core that owns the widget hit.
  - `weave/group/ops.py`: `group_nodes(canvas, nodes, spec=None)` and
    `ungroup(canvas, group) -> spec`. A member's content widgets are lifted
    out of its proxy-root layout as they are (usually its `WidgetCore`) and
    re-themed after every move. They are re-themed with the core's
    `_patch_parent_proxy` and `_apply_full_proxy_theme`, then the member's
    `_update_colors`.
  - `weave/group/commands.py`: `GroupNodesCommand` / `UngroupCommand`,
    holding specs and resolving by UUID. Undo and redo rebuild a group as it
    stood when last dissolved (moved, resized, splitters dragged).
  - Canvas wiring:
    - `cmd_group_selected` / `cmd_ungroup` / `cmd_ungroup_selected` with
      Ctrl+G / Ctrl+Shift+G;
    - menu items, with the layout icons until phase 8's `stack-2`;
    - "Add Inspector" / "Mirror to Panel" hidden on a group until phase 7;
    - `notify_content_changed` on a member forwards to its group;
    - `ItemResolver.resolve_node_at` finds any `Node`, so a group's
      widgets get presses.
  - Interim behaviour until phase 6 (superseded there: duplicate copies
    groups, the serializer writes them; delete and clear-canvas stay):
    - delete dissolves the group first and deletes the members, in one
      macro;
    - duplicate skips groups;
    - clear-canvas ungroups first;
    - the serializer skips group nodes, so a saved file has the members
      ungrouped and in place.
  - Phase 3 made outside traces end at the group's alias ports; before it
    they ended at the hidden member ports.
  - Tests: `tests/test_group_ops.py`, including delete-then-undo: the
    members come back as new instances and the group rebuilds over them.

**Phase 3 — alias ports.** *Done.*
- Group ports, `_alias`, the `get_visual_target` chain, resolving aliases in
  `ConnectionFactory` and the drag state; trace updates on group move.
- Tests:
  - outside traces end at the group port;
  - dragging onto a group port wires the member;
  - minimized group chains to its summary ports;
  - the hidden/visible rules.
- As built:
  - `weave/group/ports.py`: `make_group_port` builds a plain `NodePort` whose
    `_stands_for` is the member port. It owns no traces, is labelled with the
    group label alone, and lights as connected when its member port is.
    It is not a subclass: shiboken (PySide6 6.11) corrupts memory when a
    slotted `QGraphicsItem` subclass such as `NodePort` is subclassed again.
    `GroupNode.entry_of(port)` gives a port's spec entry.
  - `NodePort`:
    - `_alias` is checked first in `get_visual_target()`, so a member
      port forwards to its alias and, when the group is minimized, on to
      the group's summary port;
    - `add_trace` / `remove_trace` repaint the alias;
    - `_stands_for` (a constructor argument) marks a group port: its
      label and connected look come from it, and `resolve_alias`
      follows it.
  - `GroupNode.attach_members` builds one alias per spec entry, in spec
    order, and hides the ones whose entry is not visible. A minimize/expand
    keeps those hidden. `detach_members` clears the aliases.
  - Traces on aliased member ports are redrawn when the group moves.
  - `PortUtils.resolve_alias` maps a group port to its member port:
    - `ConnectionFactory.create` and `are_compatible` resolve both ends, so a
      trace only ever joins real ports;
    - `are_compatible` refuses two ports of the same group (internal wiring
      is the dialog's job, phase 5);
    - the press-on-port drag state, the shake gesture and "Disconnect"
      resolve aliases too.
  - `PortFinder` skips hidden ports.
  - `infer_ports` keeps exposed an output that feeds both a member and the
    outside (§2.3).
  - Tests: `tests/test_group_ports.py`. Real drags onto and from a group
    port use the interaction harness.

**Phase 4 — look.** *Done.*
- `HeaderIconButton` refactor plus the group button; the double outline and its
  theme tokens; pane captions with state tint; derived state and the state
  slider fan-out.
- Tests: pixel checks for the double outline (like `test_node_frame_corners`),
  state aggregation.
- As built:
  - **Header buttons** (`weave/node/subcomponents.py`):
    - `HeaderIconButton` holds the geometry, hover and an optional
      `on_click`;
    - `MinimizeButton` is one, unchanged in look;
    - `DiamondButton` is the group's: a filled diamond (a rounded square
      turned 45°, corners on the button's circle), painted like the
      minimize button: its colours and border, the hover colour on hover
      (2026-10-04; it was a ring with a dot before). (A first cut drew Tabler `stack-2` as a
      tinted SVG; a painted glyph matches minimize and the slider.)
  - **`NodeHeader`** lays out `_buttons` right to left (minimize first,
    `add_button` puts more to its left, `header_button_spacing` apart).
    `chrome_width()` counts them all.
  - **Clicks:** `button_at()` hit-tests; the nearest wins where padded
    areas overlap. `NodeButtonHandler` runs a button's `on_click`; the
    minimize button has none and keeps its undo path.
  - **Double outline:**
    - `Node.set_outline_style("double")` adds an `InnerOutline` item
      (`weave/node/components.py`). It is a rounded rect round the body,
      `border_width / 2 + group_outline_gap + group_outline_width / 2`
      inside the frame and `group_outline_gap + group_outline_width / 2`
      below the header.
    - `_recalculate_paths` keeps it on the body through resize. Minimized,
      there is no body and it vanishes. It takes the body's outline colour,
      so selection recolours it.
    - Its shape is empty, so it never takes a click.
    - Theme tokens: `group_outline_gap` (3 px), `group_outline_width`
      (1.5 px) and `group_outline_opacity` (0.67: the outline colour's
      alpha times 0.67, a third less opaque; 2026-10-03) in
      `NodeStyleSchema`.
  - **Derived state** (`weave/group/node.py`):
    - `derived_state()` ranks ERROR > COMPUTING > DISABLED > PASSTHROUGH >
      NORMAL.
    - The group listens to each member's `state_changed` and shows the
      worst state through the plain `Node` visuals: overlay, opacity, and
      the computing pulse.
    - `GroupNode.set_state` sets the user states (NORMAL / PASSTHROUGH /
      DISABLED) on every member and ignores COMPUTING / ERROR.
      `cycle_state` cycles from the state the group shows.
    - The slider click records the members' changes, from
      `state_targets()`, as one `NodePropertyCommand`, so one undo step.
  - **Captions:** `MemberCaption` shows the member's node icon and title on
    a tint: the state's overlay colour, or for a computing member its
    icon colour at alpha 72.
  - **Configure** (the group button) is a no-op until phase 5's dialog.
  - Tests: `tests/test_group_look.py`, including a pixel check of the
    inner stroke.
  - Follow-ups (`tests/test_group_fixes.py`):
    - `cmd_group_selected` enables every bypassed or disabled member; the
      state changes and the grouping are one undo step, and undo gives
      each member its state back.
    - Member widgets sit at the top of their pane: `MemberPane.adopt`
      adds a stretch under them unless one has an expanding vertical
      size policy, which then takes the spare height.
    - Unrelated, found on the way: the canvas' key shortcuts ran while a
      node title was being edited, so Backspace disconnected and Delete
      deleted. `InteractionRouter.is_text_editing()` now hands the keys
      to the title first.

**Phase 5 — configuration dialog.** *Done.*
- `GroupConfigDialog`: the three tabs; `apply_spec`; `EditGroupCommand` with
  connection commands in one macro; "Remove from group".
- Tests: each dialog edit applied and undone; incompatible ports not offered;
  a connected port can't be hidden.
- As built:
  - **`weave/group/dialog.py`**: `GroupConfigDialog(FramelessLaceDialog)`.
    It edits a copy of the spec plus a simulated wire list; nothing touches
    the canvas before OK. `edit()` returns a `GroupEdit`.
    - **Ports:** one row per member port. Exposed ports come first, in
      group order (inputs, then outputs), then the internal ones.
      - Show is greyed for an internal port, and for one wired outside,
        with a tooltip saying why.
      - The label edit has the default `Member · port` as placeholder.
      - "Wired to": for an input, a combo of `(exposed)` plus every
        datatype-compatible output of the other members
        (`PortUtils.check_datatype_compatibility`); for an output, its
        internal targets.
      - An input wired from outside reads `(exposed — wired from
        outside)` with a ⚠ tooltip: wiring it inside replaces that wire.
      - Picking an input's original choice again restores its original
        wire and entry, so it is no change.
      - Reordering uses Move up / Move down buttons rather than dragging
        rows: simpler, and testable.
    - **Layout:** captions, "Reset to the inferred layout" (from the
      members' offsets and sizes), and a Side by side / Stacked combo per
      split, outermost first (`model.splits_of`).
    - **Members:** "Remove from group" drops the member's pane and
      ports at once; its wires to the others become outside wires, so
      their ports are exposed. With fewer than two left, OK dissolves.
    - **Ungroup** (bottom left) accepts with `dissolve` set.
  - **`weave/group/edit.py`**: `apply_edit(canvas, group, edit, manager)`.
    No `apply_spec` / `EditGroupCommand`: one macro of commands that exist
    already, so undo and redo replay tested paths:
    1. `UngroupCommand`;
    2. `RemoveConnectionsCommand` / `AddConnectionCommand` for the
       rewired inputs (an input takes one wire, so whatever fed it goes);
    3. `MoveNodesCommand`: removed members set down in a row
       `REMOVED_GAP` below the group;
    4. `GroupNodesCommand` from the edited spec. Its ports are reconciled
       with the wiring as it now is, and a port wired outside is forced
       visible.
    An edit that changes nothing records nothing.
  - **`model.py`**: `prune_layout`, `restrict_spec`, `reconcile_ports`
    (the inference rule, keeping each surviving entry's label, visibility
    and place; `renumber=False` for the dialog), `splits_of`.
  - **Canvas:** `cmd_configure_group` (opens the dialog; OK applies) and
    `cmd_edit_group`; "Configure Group…" in a group's context menu; the
    group button calls `GroupNode.configure`, deferred one event-loop turn
    so the modal dialog doesn't run inside the click.
  - Tests: `tests/test_group_dialog.py` (every tab's edits through the
    dialog's controls, applied, undone and redone; the menu and the
    button), model tests in `tests/test_group_model.py`.

**Phase 6 — persistence.** *Done.*
- Serializer `"groups"`, format version, ghost members, panel state kind
  `group`, hot reload hooks, clone/duplicate/delete.
- Tests:
  - save → load round-trip;
  - an old file loads;
  - a grouped file runs the same headless;
  - hot reload of a member's suite;
  - duplicating a group.
- As built:
  - **Serializer:** `FORMAT_VERSION` 4.1. `serialize` writes `"groups"`, one
    `GroupSpec.to_dict()` per group; the group node itself is no node record,
    and members are saved as ordinary nodes at their place in the group.
    `deserialize` restores the groups last, inside the restore batch, after
    nodes and wires. A file without `"groups"` has no groups.
  - **`weave/group/persist.py`:** one path for every rebuild.
    - `restore_group(canvas, spec, nodes)` fits the spec to the members
      that are there (`edit.fit_spec`, formerly `_final_spec`): a missing
      member loses its pane and ports; ports follow the wiring as loaded,
      and one wired outside is forced visible. Fewer than two members, or
      a spec that does not fit: not restored, members stay ungrouped.
    - `restore_groups` reads the records; an unreadable one (a newer spec
      version, say) is skipped. Problems go to `LoadReport.group_notes`
      (new; listed under "GROUPS" in the load summary).
    - `dissolve_touching` / `regroup`: ungroup, without undo, the groups over
      nodes about to be rebuilt, and regroup them afterwards from the spec.
    - `duplicate_groups` groups the clones of each group's members under a
      spec renamed with `model.rename_spec` (new UUID, members mapped,
      moved by the clone offset).
  - **Ghost members** group like any node (`GhostNode` is a
    `BaseControlNode`). A re-save writes the group unchanged.
  - **Hot reload:** `_apply_swaps` (redo and undo alike) dissolves and
    regroups around the swap. A port the new code adds shows on the group;
    after undo the group keeps the height it grew to, like any resized node.
  - **Rehydration:** `rehydrate_placeholders` does the same around the
    placeholders it rebuilds.
  - **Duplicate:** `cmd_duplicate` / `cmd_duplicate_selected` expand a group
    to its members, clone them (`clone_nodes(..., clone_map)`, new) and group
    the copies: one undo step (`AddNodeCommand`s, then `GroupNodesCommand`).
    Delete and clear-canvas keep phase 2's dissolve-first macro, now pinned
    by a delete-then-undo test.
  - **Headless:** the headless format (`engine/serializer.py`) is separate
    and never reads canvas files, so "runs the same headless" is tested as:
    a grouped file computes the same results loaded with and without its
    groups.
  - **Panel state kind `group`:** moved to phase 7, with the panel.
  - Tests: `tests/test_group_persistence.py`.

**Fixes after phase 6.** *Done.*
- **Caption icons** are drawn as the node header draws its own: the icon
  provider's `for_header_pixmap` (cached, rendered at its oversample), sized
  from the caption font's height, stroke from `header_icon_default_width`
  and the font weight, tinted with the caption's text colour read at paint
  time, painted with smooth filtering (`body.CaptionIcon`). There is no
  separate icon path for groups.
- **Stretching members** (a table in a widget core's form, say) take a pane's
  spare height again. `_expands_vertically` follows Qt's own rule
  (`QWidgetItem::expandingDirections`): the widget's policy expands, or it
  may grow and its layout holds something that expands. Other members stay
  at the top over a stretch.
- **Inner outline** is an open U: its sides run straight up into the
  header's lower edge, with flat caps, instead of closing in a rounded top.
- **Members whose ports change** while grouped (a dynamic port count, or a
  count set by an input value): the group listens to each member's
  `port_added` / `port_removed` and, one event-loop turn later (a burst
  syncs once), `GroupNode.sync_ports` reconciles its spec's ports by the
  grouping rule (`model.reconcile_ports`). Existing entries keep their
  label, visibility and place; a new port goes last on its side; a removed
  one goes; a port wired outside is forced visible. The aliases are rebuilt
  only when something changed. A minimized group keeps new ports hidden.
  `current_spec()`, the dialog and saves see the synced ports.
- Tests: `tests/test_group_members.py`; the outline tests in
  `tests/test_group_look.py` check the open path.

**Phase 7 — dock panel.** *Done.*
- `GroupPanel`; the mirror and inspector paths; follow spec changes; panel state
  (kind `group`, moved here from phase 6).
- Tests: the mirror shows every member's widgets; edits sync both ways; the
  panel rebuilds on a member removed; it is restored from a file.
- As built:
  - **No second dock type.** A `NodePanel` bound to a group shows a
    `GroupPanel` in its body in place of mirrors
    (`weave/panel/group_view_mixin.py`). The dock adapter, header, pin,
    static mode and dock title are the node panel's own, so "Mirror to
    Panel" and the inspector need no group branch. A group's
    `_widget_core` (`GroupCores`) carries no WidgetCore signals, so the
    binding mixin mirrors no core for a group (`_mirrored_core`).
  - **`weave/group/panel.py`:** `GroupPanel` builds the group's live layout
    (`current_spec().layout`) with `build_splitters(..., bounded_only=True)`.
    Each pane is a `MemberCaption` (icon, title, state tint, as in the
    group; hidden when the spec turns captions off) over a `NodePanel`
    bound to the member, with its header hidden
    (`NodePanel.set_header_visible`). `release()` unbinds them. Member
    signals go to bound methods only, so PySide cuts them if the panel
    dies first.
  - **Following the group.** An edit, hot reload or rehydration rebuilds
    the group node under the same UUID in one call. A panel watching a
    group (a mirror, or a pinned inspector) therefore waits one
    event-loop turn when the group leaves the canvas, then rebinds to the
    group with that UUID, keeping static and pinned. With none (ungroup,
    delete, undo of grouping), it lets go as for a deleted node: a
    mirror's dock closes. There is no `spec_changed` signal; the rebuild
    is the change.
  - **Identity:** the static-dock registry keys a group by
    `group:<spec uuid>` (`_node_uuid_str`), and its dock's objectName is
    `weave:group_panel:<spec uuid>`, so a rebuilt group keeps its dock and
    its saved layout slot.
  - **Panel state:** `get_panel_state` saves a group mirror as
    `{"kind": "group", "group_uuid", "title"}`, and a pinned inspector on
    a group as `pinned_group_uuid`. `restore_panel_state` finds them with
    `find_group`, so it runs after the groups are restored. Nothing in
    Weave or Veil calls these two yet; the host saves and restores panel
    state.
  - **Fixes on the way:** the panel remembers the scene whose
    `node_removed` it watches (`_lifetime_scene`) and disconnects from that
    scene, not from `node.scene()`, which is `None` once the node has left.
    The canvas menu offers "Add Inspector" and "Mirror to Panel" on a
    group.
  - Tests: `tests/test_group_panel.py`.

**Phase 8 — docs.** *Done.*
- A user-facing section in the node guidelines, a `CHANGE_NOTES_NODE_GROUPS.md`,
  and new menu icons (Tabler `stack-2`, `stack-pop`, `adjustments`, all MIT
  like the existing set).
- As built:
  - **Guidelines §21, "Your Node Inside a Group":** what the user sees, the
    moved (not cloned) WidgetCore and what not to cache, sizing inside a
    pane, dynamic ports (port API only, GUI thread, stable names),
    serialization and hot reload, and a checklist.
  - **`docs/CHANGE_NOTES_NODE_GROUPS.md`:** the feature, the user-visible
    changes (menu, shortcuts, look, ports, panels, file format 4.1), what
    node authors check, a code map, the tests, and the known limits.
  - **Menu icons:** `stack-pop.svg` and `adjustments.svg` added to
    `weave/resources/menu_icons` (`stack-2` was there). *Group N Nodes*
    uses `stack-2` (was `layout`), *Ungroup* `stack-pop` (was
    `layout-off`), *Configure Group…* `adjustments` (was `stack-2`).
  - **Splitter sizes, checked:** a group's own splitter sizes are stored.
    `current_spec().layout` reads the live splitters (`to_tree`, restack
    aware), and the file saves that spec. A new test,
    `test_dragged_splitter_sizes_load_as_they_were`, drags a splitter,
    saves and loads, and compares the shares. Sizes changed inside a
    group's *dock panel* are not stored (§9).

**After phase 8 — header icon and caption style.** *Done.*
- **Captions in the header's style:** a pane caption's title no longer
  forces bold. `GroupNode.caption_font()` builds the node header's
  unselected title font from the node config (`font_family`, `font_size`,
  `font_weight`, `font_italic`); `MemberCaption.set_title_font` applies
  it, in the group body and in `GroupPanel`, before `show_icon_of`, so the
  icon's size and stroke follow the same font.
- **Group icon:** `GroupNode.node_icon = "stack-2"` with its own
  `node_icon_path` (`GroupNode` derives from `core.Node`, which has no icon
  attributes); `stack-2.svg` copied into `weave/resources/node_icons`.
- **Choosing the icon:** `GroupSpec.icon` (a member UUID, or `None` for
  the group icon) is saved in the spec, must name a member, is dropped by
  `restrict_spec` when its member leaves and renamed by `rename_spec`.
  `GroupNode.icon_class()` returns the chosen member's class or
  `GroupNode`. `weave.node.icons.icon_class_of(node)` asks a node for
  `icon_class()` and falls back to its type; `NodeHeader` (`paint`,
  `_icon_reserved`) and the panel header use it.
- **Dialog:** the Layout tab has a *Header icon* combo: "Group", then each
  kept member with its icon and title. The choice goes into the edited
  spec, so it applies and undoes with the rest of the edit.
- Tests: `tests/test_group_icon.py`.

**After phase 8 — hiding and closing panels.** *Done.*
- Reported: hiding or closing an inspector or a mirror left Lace drawing
  stale title bars, or in a broken state.
- **Hiding** (`NodeDockAdapter.hide_dock`) used `QWidget.hide` on the dock
  only. Its Lace area stayed up with a tab and no content. It now goes
  through `toggle_view(False)`, which hides the area too. The node link is
  kept, and `dock_closed` is not emitted (`_hiding` guard). `show_dock`
  reopens a closed dock with `toggle_view(True)`.
- **Closing** (the tab's close button) left the dock in Lace, closed and
  unbound, while Weave forgot it. The orphan kept its area, and the next
  mirror of the node added a second dock under the same objectName. Now
  `_on_static_dock_closed` / `_on_dynamic_dock_closed` take a closed dock
  out of the manager (`remove_dock_widget`, only if the name still maps to
  that dock) and delete it, deferred one event pass. Close-all, a deleted
  node and an ungroup go through the same `_close_and_discard`.
- **Placement:** a new mirror or inspector docks beside the last *open*
  one (`_open_area_of`), not into a hidden area.
- Mirroring a hidden mirror shows the same dock again.
- **Teardown order:** the deferred discard is bound to the canvas, an
  inspector skips its selection sync once its canvas is deleted, and the
  canvas orchestrator's debounce timer is owned by the scene. That timer
  had no parent, so a recalculation scheduled by a view resize (closing
  panels resizes the canvas) could fire on a deleted canvas.
- Tests: `tests/test_dock_close_hide.py`.
- **"Frozen" group mirror: not reproduced** (at first; see below). Tried on the real platform
  with window-routed input: basic and library nodes, the context menu's
  *Mirror to Panel*, edits, undo, re-mirror, and hide then re-mirror,
  before and after the fix. A sweep groups each of the 80 registered node
  types with an Int node, mirrors the group and checks that every mirrored
  widget is enabled, visible, sized and hit-testable: no failures. It may
  have been the broken dock state above, or a Veil node. Open until there
  are steps to reproduce.

### The frozen dock (2026-10-03): fixed

**What the user sees.**

- The freeze starts the first time a group is mirrored, into a mirror or
  an inspector.
- Each time a group is mirrored, a very small separate window with an
  OS title bar flashes up before the members' widgets appear in the dock.
- After that, the dock takes focus (its focus border shows), but its
  title bar and the dock itself take no clicks.
- Hide, show and close from the canvas's right-click menu still work.
- Inside the frozen dock, the panes still resize and the widgets can
  still be rearranged.
- With an inspector, deselecting and selecting again works, but the small
  window shows every time.
- Once a group has been mirrored, mirrors of plain nodes freeze too. The
  state is app-wide and stays.

**Root cause.**

The small window is a widget that has no parent yet being shown.

1. `GroupPanel.__init__` (`weave/group/panel.py`) builds each
   `MemberCaption` without a parent. It then calls
   `caption.setVisible(spec.captions)` before the caption goes into its
   pane. A parentless widget that is shown becomes a top-level window: the
   small title bar the user sees.
   - `CaptionIcon.set_icon` → `setVisible(shown)` acts on a child of the
     caption, so on its own it opens no window.
   - `NodePanel()` and the pane `QWidget()` are created without a parent
     too. They aren't shown before they're added to a layout, but check
     them anyway.
2. Lace's `NativeFrameTheme` (`lace/native_frame.py`) is an application
   event filter. It catches `Show` on every top-level widget and calls
   `apply_native_frame`, which calls **`window.winId()`**.
   - `winId()` gives the widget a native HWND for good
     (`WA_NativeWindow`).
   - When the caption is then put into its pane, it stays a *native
     child window*.
   - Qt makes the ancestors of a native child native as well. Unless
     `AA_DontCreateNativeWidgetSiblings` is set, it makes their siblings
     native too.
   - The result: the group panel, the NodePanel, the dock widget, its
     dock area and possibly the container all get native HWNDs.
3. Lace's dock title bar, tab drag, focus handling and the frameless
   window's hit testing (`WM_NCHITTEST` on the top-level HWND) assume
   alien (non-native) children.
   - With native child windows in the way, mouse input for the title bar
     goes to the child HWND or is lost.
   - Keyboard focus and Qt's own child widgets (splitters) still work,
     which matches what the user sees.
4. **Why it stays:** native-ness never goes away and spreads to siblings.
   Once the dock area or container is native, later docks (plain-node
   mirrors) are created native too.
5. **Why the earlier sweep missed it:**
   - Under `offscreen`, `_has_dwm()` is False, so `winId()` is never
     called.
   - The sweep checked the mirrored widgets, which still work, and not
     the dock title bar.

**Confirmed on Windows** (scratch script, real `windows` platform; Lace's
frame theme on, then off):

| Step                     | Shown as windows    | Native widgets (theme on) | Theme off |
|--------------------------|---------------------|---------------------------|-----------|
| plain mirror             | none                | 0                         | 0         |
| group mirror             | 3 × `MemberCaption` | 44                        | 0         |
| plain mirror after group | (node body only)    | 49                        | 0         |

- The 44 native widgets include `DockContainerWidget`, `DockAreaWidget`,
  `DockAreaTitleBar`, `DockSplitter` and `SideBarContainer`.
- No mouse grab was left behind, so the other suspects (a grab, the focus
  handler, the undo/redo filters) are ruled out.
- With the fix, all three steps show no window and leave 0 native
  widgets.

**Done:**

- **The fix.** `GroupPanel` creates each pane with the panel as its
  parent, then the caption and the member's `NodePanel` inside the pane.
  The caption's visibility is set only once it is in its layout. The
  member panels of `GroupPanel` were the only widgets on the mirror path
  that were shown without a parent.
- **Recovery:** a session that already froze stays frozen until the app
  restarts.

**Fixed in Lace 0.9.2** (Weave's floor is now `lace-dock>=0.9.2`).
`apply_native_frame` reads the handle with `internalWinId()` and never
creates one. The damage came from the `WinIdChange` event that Qt sends
while it reparents a widget: the old handle is already gone, but the
widget still reports `isWindow()`, and `winId()` made a new, native one.
Lace also skips widgets embedded in a `QGraphicsScene`, such as node
bodies. That replaces the `laceNativeFrame = False` opt-out on them,
which Weave had for a while.

On Windows with 0.9.2 and the old `GroupPanel`, the captions still flash
as windows, but no widget goes native. Weave's own fix stays, since it
also stops the flash.

**Tests** (`tests/test_group_member_panels.py`):

- Mirroring a group shows no window. An inspector on a group (selected,
  deselected, selected again) shows none either.
- With Lace's frame theme running as on Windows (`_has_dwm` patched to
  True, the DWM calls no-ops, so `winId()` really runs), a group mirror
  leaves no native widget. A plain mirror after it doesn't either.
- These four fail without the fix.

### A member's mirror when its node is grouped: done

When a node joins a group it stays in the scene, hidden. No
`node_removed` reaches its panels, so its mirror used to stay open.

- The panel commands listen to the canvas's `node_added`. One event-loop
  turn after a group arrives (`group_nodes` adds the group before it takes
  its members), every dock panel bound to a member is let go through the
  panel's own `_on_linked_node_destroyed`, as for a deleted node.
  - A mirror closes and leaves `_static_docks`, hidden or not.
  - An inspector unpins and follows the selection, which is now the
    group.
- This covers grouping, redo, an edit rebuild, undo of an ungroup, and a
  group loaded from a file.
- `cmd_mirror_node` doesn't mirror a group member. A file's panel entry
  for a member is skipped on load (`_saved_panel_node`).
- Undoing the group doesn't bring the mirror back.

**Tests** (`tests/test_group_member_panels.py`):

- a mirror closes, and a hidden one goes too;
- a pinned inspector unpins and follows the group;
- undo brings no mirror back;
- a member is not mirrored;
- a file's entry for a member is not reopened.

All six fail without the change.

---

## 8. Risks

- **Moving live widget cores between proxies** is the riskiest step: theming,
  focus, popups and proxy size caches are involved. Phase 2 isolates it and pins
  it with tests before anything builds on it. The fallback, if moving proves
  fragile, is to clone like `NodePanel` does into the group body. That works for
  every widget with a mirror contract, but loses pyqtgraph views and custom
  widgets without one, which is why moving is preferred.
- **Hidden-but-live nodes** might be picked up by some code that walks
  `scene.items()` without a visibility check. §6 is the known list; a test that
  greps for `scene().items()` / `canvas.nodes` users keeps it honest.
- **Port count:** a group of many nodes can expose dozens of ports. The dialog's
  hide toggle covers this. Free ports start visible (§10, decision 2), so a
  large group may need a few clicks in the dialog to tidy up.

---

## 9. Later, not in this plan

- **Nested groups:** a pane that is itself a group. The split tree allows it,
  but it needs alias chains of more than one level and rules for
  ungroup-one-level. It is left out of v1, so a group can't be a member.
- **Reusable components:** save a group as a template and instantiate it with
  fresh UUIDs. This is a view group plus clone, close to what "Duplicate" will
  already do.
- **Collapsing inner panes:** show a member as its caption only.
- **Ungrouping a mirrored group into member panels:** an option (a setting, or
  a choice in the dialog's Ungroup) to turn the group's dock into one panel per
  member instead of closing it. `GroupPanel` already holds one `NodePanel` per
  member, so this means handing them over to separate docks, placed where the
  group's dock was.

### To be implemented

- **Saving panel state.** *Done.* Open panels are part of the document.
  - **Format 4.2:** `GraphSerializer.serialize` writes a `"panels"`
    section from `get_panel_state` (`canvas/commands/panels.py`), found
    through the canvas's command provider (`commands_for`). `deserialize`
    calls `restore_panel_state` after the restore batch, so after nodes,
    connections and groups, with the live widgets awake. A failure costs
    the panels, never the graph. A bare canvas (no provider) writes no
    section.
  - **Autosave:** the session snapshot, the relaunch handoff and recovery
    all go through the serializer, so they carry the panels with no extra
    code. Opening, moving or closing a panel does not make the document
    dirty (like the viewport), so it alone triggers no autosave; the next
    snapshot or save picks it up.
  - **What an entry holds:** the title; whether the dock is `hidden`; for
    an inspector its objectName (`name`), pin and pinned node or group;
    for a mirror its node or group UUID; for any panel showing a group its
    own pane layout (`group_layout`, below).
  - **Placement:** with any panel open, `"layout"` holds the Lace dock
    layout (`DockManager.save_state`, as a JSON object). After the panels
    are rebuilt, the layout is re-applied, so each comes back where it was,
    hidden ones hidden. Lace matches by objectName: mirrors by node/group
    UUID, and a restored inspector keeps its saved name
    (`_add_dynamic_panel(title, object_name)`; a name already in use falls
    back to a numbered one). During the restore the docks carry the
    `_hiding` guard, so one Lace hides isn't taken for a user close and
    discarded.
  - **Host docks:** the layout covers the host's docks too (canvas, log),
    as they were at save time. That is the price of one Lace layout; a
    file with no panels writes no layout and leaves the docks alone. A
    host dock the layout doesn't know (Lace would close it) is re-opened
    at its home area (`cmd_toggle_host_panel`).
  - **Boot order:** `wire_session` now restores the app-wide dock layout
    (`dock_persistence`) *before* the handoff or recovery, so a recovered
    session's own layout is applied last.
  - **Found on the way:** with the canvas dock tabbed behind another tab,
    Lace parks it with no parent, so `view.window()` was the dock and
    `_get_main_window` found no window: no panel could be added, and a
    closed one stayed in Lace as a deleted object. It now falls back to
    the canvas dock's manager and that manager's parent window.
  - Tests: `tests/test_panel_state_file.py` (a file reopens a group
    mirror, a node mirror and two inspectors, one pinned; a mirror tabbed
    with the canvas comes back there; a hidden panel stays hidden; a file
    without panels leaves the docks alone; the autosave snapshot carries
    the panels and recovery reopens them; the window is found with the
    canvas tab behind).
- **Storing splitter sizes in a group's dock panel.** *Done.* The dock's
  pane sizes are the dock's: a layout property, so they never write back
  to the group, and the group's never reach the dock.
  - Before: the group's own sizes and orientation were stored in the
    spec's layout (`test_dragged_splitter_sizes_load_as_they_were`), but a
    `GroupPanel` built its splitters from that layout every time, so sizes
    dragged in the dock were lost on any edit of the group, on reload and
    on reopen.
  - Now each `NodePanel` keeps its own pane layout per group UUID
    (`_group_layouts`, a `SplitNode` from `GroupPanel.to_tree()`), taken
    when its group view is dropped (an edit rebuilds the group) and passed
    to the next `GroupPanel` (`sizes_from`).
  - `adopt_sizes(layout, sized)` (`group/model.py`): the group's layout
    stays the authority on the shape, and a split takes the dock's sizes
    only where the dock has a split at the same place with the same
    orientation and the same members per pane. The saved tree is pruned
    to the current members first, so removing a member keeps the sizes
    of the splits it wasn't part of. An orientation changed in the dialog
    goes through, at the group's sizes.
  - Saved with the panel state (`group_layout`), restored through
    `NodePanel.set_group_layout`.
  - Tests: in `tests/test_panel_state_file.py`, dock sizes survive an
    edit of the group, which keeps its own layout; dragging the group's
    splitter on the canvas leaves the dock alone; dock sizes come back from
    a file; and `adopt_sizes` takes sizes of the same shape, keeps the
    layout on another shape, and fits after a member left.
- **Canvas: 1 px white border on light themes.** *Fixed in Weave;* the
  Lace side is a backlog note (below).
  - Source: `CanvasView` is a `QGraphicsView`, so it keeps `QFrame`'s
    default `StyledPanel` frame (`lineWidth` 1, `frameWidth` 1). Lace sets
    `dockWidgetContent` on a dock's content widget, and LaceStyle's
    `PE_Frame` (`lace/style/_primitives.py`, `frame`) then paints nothing,
    since "the card is its frame". The frame's 1 px margin stays reserved,
    though, and shows the view's own fill, `QPalette.Base`. On light
    themes Base is `#ffffff` against the canvas' `#eeeef1`; on dark themes
    Base sits close to the canvas colour, so the ring is hard to see.
  - Measured: the edge pixels are `#ffffff`; with `NoFrame` they match the
    canvas background.
  - Not the cause, but related: on light themes `QPalette.Mid` and `Dark`
    come out white as well, because Lace's light themes step `color_mid`
    and `color_dark` *lighter* off the panel (`dock_theme.py`, `d = -1`).
    The fallback `_weave_surface_roles` (`palette_bridge.py`) does the
    same for `color_mid`, using `lighter(130)`. Anything that draws a
    bevel from those roles is invisible on light themes.
  - Measured on the default dark theme too: a `#131415` ring against the
    canvas' `#1e2128`, faint but there.
  - **Done:** `CanvasView` sets `QFrame.Shape.NoFrame`, so the canvas runs
    edge to edge in any host (a Lace dock, Veil, no dock). Tests:
    `tests/test_canvas_view_frame.py` (frame width 0, and the four edge
    pixels are the scene background inside a Lace dock).
  - **Lace backlog (not Weave's fix):** LaceStyle decides at paint time
    that dock content gets no frame ("the card is its frame"), but still
    reserves the frame's width, so the two disagree. Most docked views
    don't show it, because their viewport is filled with Base and so is
    the gap. Views painting something else (a graphics scene, a custom
    viewport) get the ring. A fix in Lace would return a frame width of 0
    for dock content whose frame it skips. Two catches:
    - `QFrame` caches its frame width and recomputes only on a frame-style
      or style change, while Lace sets `dockWidgetContent` in
      `DockWidget.set_widget`, after the widget is built. Lace would have
      to force the recompute there, and again in `take_widget` when the
      widget leaves the dock.
    - It has to agree with the rounded-area modes (`_rounded_area.py`:
      `cap` for inset content, `frame` for non-dock areas).
    Shipping it needs a Lace release and a floor bump in Weave's
    `pyproject`. The `CanvasView` line stays either way.
- **Light themes: a selected node's body goes too light.** *Fixed* (the
  header is still open, below).
  - Source: `_update_colors` (`node/config_mixin.py`) lightens the body by
    `hl_body_bg` (HSL lightness, `highlight_colors` in `node/enums.py`).
    The default in `core_theme.py` is `+5`, and `hl_header_bg` is `+15`.
    The basic/neo themes (`basic_themes.py`, `_colours`) don't override
    them. On `light` the body `#f9f9fc` (L 251) clips to `#ffffff`. Every
    widget field in the body follows the body, because `surface_roles`
    keeps the field depth relative to the body, so the whole node goes
    flat white. On `cream`, `#fcf9f3` goes to `#fefdfc`.
  - **Done:** no theme overrode `hl_body_bg`, so all used `+5`. The default
    stays `+5`, and `body_highlight_offset` (`node/enums.py`) guards
    near-white bodies by their HSL lightness: above 244 the body darkens
    by `4` instead. A theme offset of zero or below is left alone.
    `_update_colors` applies it. Results:

    | palette | body | offset | selected |
    |---|---|---|---|
    | light | `#f9f9fc` (L 251) | −4 | `#f4f4fa` |
    | cream | `#fcf9f3` (L 248) | −4 | `#fbf6ed` |
    | neutral | `#d2d3d6` (L 212) | +5 | `#d7d8db` |
    | caramel | `#d9d6cf` (L 212) | +5 | `#dddbd5` |
    | dark | `#191a1b` (L 26) | +5 | `#1e1f20` |

    The guard reads the body colour, so a custom near-white body colour
    on any theme gets it too. Tests: `tests/test_body_highlight.py`.
  - The header is a separate item (next).
- **Selected node header: contrast guard.** *Deferred; two options to
  build together.*
  - **Findings (a correction of an earlier note):** the light themes'
    headers are not pale. Every basic and neo theme uses saturated
    mid-lightness headers (HSL lightness 71–118), so the `+15` lift
    (`hl_header_bg`, with `hl_header_sat` `+25`) never clips. A lightness
    guard like the body's would never trigger. The cost is title
    contrast, on every theme, dark included:
    - `basic_themes.py` darkens each header until the title ink
      (`TITLE_INK`, `#f0f2f6`) reaches `_TITLE_CONTRAST` (3.0:1, WCAG
      large text), so many headers sit right at the floor;
    - selecting adds `+15` / `+25`, and even with the title brightened to
      `#ffffff` (`hl_title_bright` `+25`), the worst header drops to about
      2.2:1 (basic) / 2.4:1 (neo);
    - the greens, yellows and teals are hit (light: teal `#119c98` 3.0 →
      2.0 against the resting ink); blues and purples have room;
    - the saturation boost alone never breaks the floor (worst 3.03).
  - **Option A: contrast guard.** When selected, lift the header by the
    most lightness, up to `hl_header_bg`, that keeps the selected title at
    `_TITLE_CONTRAST` or better. Keep the saturation boost. A helper
    `header_highlight_offset(header, title, b_offset, s_offset)` beside
    `body_highlight_offset` (`node/enums.py`) steps the lift down from
    the theme value until Lace's `contrast_ratio` passes; `_update_colors`
    computes the selected title colour first and passes it. It covers
    custom header colours too, which can be anything. An offset of zero
    or below is left as the theme set it.
  - **Option B: direction and a minimum lift.**
    - The lift moves the header *away from its title*: lighter under
      light title text (all current themes), darker under dark title text
      (a light custom header, or a theme with dark titles). A light
      header with dark text darkens when selected and never clips to
      white; a very dark header with light text never clips to black.
    - The guard of option A may reduce the lift, in either direction,
      but never below 8 (`+8` lighter, `-8` darker), so every selected
      header still visibly changes. The minimum wins over the contrast
      floor.
  - **Measured with both** (floor 3.0, minimum 8, 12 headers per theme):
    7 keep the full `+15` (blues, reds, purples; 6 on dark basic, plus one
    at `+13` on dark neo). The other 5 get `+8`. The worst selected
    contrast is then 2.53–2.60 (basic) and 2.75–2.81 (neo), against about
    2.2 / 2.4 today and 3.0 with option A alone. So the minimum costs
    about 0.4–0.5 of contrast on the headers at the floor, in exchange
    for a selection that always shows.
  - Decided:
    - The minimum is a theme key, `hl_header_min` (NODE category,
      `NodeStyleSchema`), default `8`. It applies to the size of the lift,
      in either direction.
    - The *selected* title colour (after `hl_title_bright`) decides "dark
      title text", and it is the colour the contrast floor is measured
      against. With `title_text_color_from_header`, the title takes the
      header's hue, which doesn't change the decision.
  - Still open: does the same direction rule apply to `hl_title_bright`?
    It brightens the title, which is wrong for dark title text, and it
    feeds the decision above.
  - Tests: per theme, every header's selected contrast meets the floor
    (option A) or the minimum lift holds (option B); a light custom
    header with dark text darkens when selected and doesn't clip; an
    offset of zero or below is left alone.
- **Button galleries: show one group of buttons at a time.** The two
  gallery nodes, `SyncButtonGalleryNode` (`library/sync_button_test.py`)
  and `SyncToolButtonGalleryNode`
  (`library/sync_tool_button/nodes/sync_tool_button_test.py`), render
  every entry of `SEMANTIC_CATEGORIES` at once, so they are very tall on
  the canvas and in a group. To do:
  - a category dropdown on top (a `QComboBox` registered `INTERNAL`,
    `PASSIVE`, so it doesn't trigger a compute), with an "All" entry that
    keeps today's full view for the visual check;
  - build every button once, as now, so the port names stay stable
    (`btn_<label>`) and saved files, mirrors and groups keep working;
    switch groups by showing and hiding, not by rebuilding;
  - one container widget per category (header and buttons, a form or a
    grid), and `WidgetCore.bind_visibility(<dropdown port>, {category:
    [...]})` to switch them, which re-fits the node (FIT) and reaches
    mirrors (see `CHANGE_NOTES_VISIBILITY_RESIZE.md`);
  - the categories still come from `SEMANTIC_CATEGORIES`, never from a
    second list in the node;
  - the selected category saves with the node, and the Button Gallery's
    "Collapse labels" switch stays.
  - Tests: switching the category resizes the node and shows only that
    group, in the node and in a mirror; "All" shows every label; a saved
    file restores the selection.
- **Session layouts: several saved layouts per graph file.** *Done
  (2026-10-03).* Builds on "Saving panel state" (above). Code:
  `weave/canvas/commands/layouts.py` (`LayoutCommandsMixin`,
  `LayoutListCommand`), `weave/canvas/layouts_dialog.py`; tests in
  `tests/test_session_layouts.py`.
  - **What a layout is:** a named snapshot of `get_panel_state(with_layout=True)`:
    which mirrors and inspectors are open, pinned and hidden, each group
    panel's pane sizes, and the Lace layout. That layout covers the
    host's docks (canvas, log, …) too, so a layout arranges the whole
    window. The panel set is stored with the layout because Lace
    re-attaches docks by objectName and closes the ones its layout
    doesn't mention. No viewport.
  - **Right-click menu:** a *Layouts* submenu, which also took over
    the old *Panels* submenu (2026-10-03):
    - *Dock Panels ▸*: one checkable entry per dock panel, checked while
      it shows; unchecking hides it without closing it. Inspectors and
      mirrors first, then the host docks (the Log) under a separator. The
      canvas dock is not listed;
    - the former *Panels* verbs: *Add Inspector*, *Show/Hide All
      Inspectors*, *Show/Hide All Panels*, *Close All Panels*;
    - *Add Layout…*: asks for a name (unique, not empty) and saves the
      current panels; disabled once the file holds 9;
    - *Replace "<active>"*: saves the current panels over the active
      layout;
    - *Manage Layouts…*: a dialog to rename (in place or with the
      button), duplicate, move up or down (the order is Ctrl+1…9) and
      remove; nothing changes until OK, then it is one undo step. The
      active layout follows its original entry; removed, there is none;
    - one checkable entry per layout, the active one checked, showing
      its shortcut.
  - **Ctrl+1…9** apply the first to ninth layout (`states/default.py`,
    next to Alt+1…9 for recent files). At most 9 layouts per file.
  - **Applying:** close every panel, reopen the layout's, then run the
    placement step with `place_always` (the layout applies even when no
    panel came back, for the host docks). Not undoable and not dirtying:
    a layout is chrome, like the viewport. The applied layout becomes the
    *active* one.
  - **Missing nodes:** a layout keeps its entries for nodes that are
    gone; applying it skips them. A mirror of a deleted node or group
    isn't opened (Lace logs and ignores the dock its layout names). A
    mirror of a node that is now a group member isn't opened either (a
    member has no panel of its own). A pinned inspector whose node is
    gone opens unpinned and follows the selection. If the node comes
    back (undo), the next apply opens its mirror again, since the entry
    is keyed by the node's serializer id. *Replace* rewrites the entry
    from what is open.
  - **List edits** (add, replace, rename, duplicate, move, remove) are
    file content: each is one `LayoutListCommand` on the undo stack, and
    makes the document dirty.
  - **File format** (`FORMAT_VERSION` 4.3): the `"panels"` section gains
    `"layouts"` (`[{"name": ..., "panels": <panel state>}]`) and
    `"active_layout"`. A load applies the active layout in place of the
    save-time panels; without one, the save-time panels as before. A
    file without layouts clears the previous document's, and so does
    *New*. Bad entries (empty or repeated names, no panel state) are
    skipped, and anything past the ninth is dropped. Autosave and
    recovery carry the layouts through the serializer.
  - **Lace perspectives** (`add_perspective` / `open_perspective`) were not
    used: they hold the Lace layout only, in memory, app-wide, and miss
    the panel set and the per-file scope.

- **Sidebar pinning: done** (2026-10-03, needs lace-dock 0.9.4).
  Every dock panel can be pinned to a sidebar, the canvas included.
  - **Sides:** left and right only. `enable_sidebar_pinning(manager)`
    (`weave/canvas/commands/panels.py`) calls Lace's
    `set_sidebar_areas({left, right})`, which also shows each dock
    area's pin button, and adds `pinnable` to the host's docks (the Log
    and the canvas). Inspectors and mirrors are pinnable already. A pin
    asked for on another side goes to the closest allowed one.
  - **When:** once per manager, before any layout is restored, so a
    restored pin lands on an allowed side. `wire_session` calls it
    before the app-start restore; `_get_dock_manager` calls it for a
    host that doesn't use `wire_session`. The example app also creates
    its Canvas and Log docks `pinnable`.
  - **Persistence:** a pin is part of the Lace layout (its `sidebars`
    section), and Lace 0.9.3 treats that section as authoritative on
    restore. So a pin rides along wherever the layout goes: named
    session layouts, the graph file, the autosave snapshot and the
    app-wide layout restored at start. A layout without pins unpins.
    A pinned panel that was hidden stays hidden.
  - **Show and hide:** `NodeDockAdapter.show_dock` / `hide_dock` go
    through the sidebar for a pinned dock (open its overlay, or
    `toggle_view`) instead of `QWidget.show()` / `hide()`, which would
    float it outside the sidebar. `cmd_toggle_host_panel` doesn't
    re-dock a pinned host dock. The *Dock Panels* check marks, *Show /
    Hide All* and re-mirroring a pinned node keep the pin; *Close All
    Panels* leaves no sidebar tab behind.
  - **`load_file` clears the canvas and closes the open panels** first,
    as File → Open does (`_clear_canvas_silent`). Before, the public API
    added the file's nodes to the ones already there and left the panels
    open, pinned or docked, past the document they belonged to.
  - **Tests:** `tests/test_sidebar_pinning.py`.
  - **Lace 0.9.4** fixed a queued `_show_if_any_tab` running after the
    window's tab buttons were deleted (a harmless `RuntimeError` at
    teardown; Lace's `sidebar-pinning-fixes.md` §10).
  - **Frozen docks after *Add Layout…* (Lace 0.9.5):** the name dialog is
    a frameless Lace dialog, a child of the main window, and
    qframelesswindow calls `winId()` in its constructor. Qt then made
    the dialog's sibling, the main window's `DockContainerWidget`,
    native as well, and the docks took no clicks for the rest of the
    session (the same symptom as the frozen dock in §7). Any Lace dialog
    on the main window did it. Lace 0.9.5 sets
    `AA_DontCreateNativeWidgetSiblings` in `DockManager`; Weave's floor
    is 0.9.5. Test: `test_add_layout_leaves_the_docks_alien`
    (`tests/test_session_layouts.py`). Write-up:
    `Lace/native-sibling-freeze.md`.

- **Group colour, minimap, Shift+click, file name in the title: done**
  (2026-10-04).
  - **Group colour:** a new group takes the header colour of its
    top-left member (`group.ops.color_source`: smallest y, then x), and
    `cmd_group_selected` gives the other members the same colour, as a
    `NodePropertyCommand` inside the group's undo macro (undo gives
    each its colour back). Selection order is not tracked, on purpose.
    `GroupNode.set_header_color_by_index` recolours the members with
    the group, so they come out of an ungroup in its colour, and
    `current_spec()` now carries the colour (a regroup by undo/redo
    kept the colour from creation before).
  - **Undoing a header colour change** never worked, on any node:
    `NodePropertyCommand` only knew `set_state` and `set_config` and
    ignored `set_header_color_by_index`. It now calls the named method
    for anything but `set_config`.
  - **Minimap:** `_draw_blocks` drew every node, hidden or not, so a
    group's members still showed under it. Hidden nodes are skipped.
  - **Shift+left click** selects like Ctrl+left click: it adds a node
    or takes a selected one out, and a Shift rubber band adds.
    `CanvasView` adds Ctrl to a Shift+left press and release (Shift
    stays on the event: it still inverts grid snapping while dragging).
  - **Window title:** `bind_window_title` (installed with the session)
    makes it `"<file name>[*] — <host title>"`, `Untitled` before the
    first save. The provider's `current_filepath` setter notifies
    listeners (`add_filepath_listener`); Save As, Open, New and a
    recovered session all go through it.
  - **Tests:** `tests/test_group_ops.py` (colour, minimap),
    `tests/test_shift_click.py`, `tests/test_window_modified.py`.

- **Diamond group button, node icon on mirror tabs: done** (2026-10-04).
  - **Group button:** `DiamondButton` (was `RingButton`) paints a filled
    rounded square turned 45°, as wide and tall as the minimize circle
    (the side makes up for the corners' rounding), with minimize's
    colours, border and hover (a colour change, no growth).
  - **Tab icons:** a static `NodeDockAdapter` (a mirror) shows its
    node's icon (`icon_class_of`, so a group's chosen member icon), an
    inspector the eye (`widget_icons/eye.svg`). `NodeIconProvider.
    for_tab` draws them as the header does: its unselected stroke
    (`header_icon_stroke`), from the SVG at exactly the size and screen
    scale the tab asks (`_exact_scale_icon`: pixmaps at Lace's
    `tab_icon_size` times every screen scale and the common ones; Lace's
    tab label draws the pixmap unfiltered, so an oversampled one came out
    rough). The tint
    is Lace's active tab text (`tab_icon_color`): one colour, since a
    `QIcon` cannot follow the tab's active/dimmed states as Lace's
    named icons do. Refreshed on every bind (an edited group is a new
    node), on a Weave theme change and on a Lace TAB style change.
  - **Tests:** `tests/test_group_look.py` (shape, size),
    `tests/test_group_panel.py` (mirror and inspector tabs, colour,
    render scale).
  - **Lace bug found by the tab icons (2026-10-04):** with an icon set,
    deleting a dock that was never placed in a dock area (from C++) corrupted
    the heap when the collector later took its parentless tab. Lace
    holds a wrapper on the C++-owned spacer beside the icon
    (`_icon_spacer`). The full suite died in a teardown. Written up for
    Lace in `Lace/tab-icon-spacer-heap-corruption.md`, with a
    reproducer. The app was unaffected because its docks always sit in
    a manager. Fixed in Lace 0.9.7: the gap is now a widget, not a
    held spacer item. Weave's Lace floor is 0.9.7, and the interim
    `delete_dock` test fixture (which cleared the icon first) is gone.

---

## 10. Decisions

Settled with the user on 2026-10-03:

1. **Pane captions:** on by default; the dialog can turn them off (§2.2).
2. **Free ports:** every non-internal port is exposed and visible; the dialog
   can hide free ones (§2.3).
3. **Ungrouping a mirrored group:** its dock closes (§2.8). Splitting it into
   member panels is deferred (§9).
4. **Group title:** `Group: ` plus the member titles joined by ` + `, at most
   64 characters, cut at whole names with a trailing ` + …` (§2.1).

# P9: what the GPUI canvas still needs, and where to take it from

This note follows `P9_GPUI_KIT_AND_NODE_GRAPHS.md`. It answers two questions for the GPUI shell (`rust/apps/weave-gpui` over `weave-view`):

1. What is still worth taking from the three GPUI node editors (gpui-flow, ferrum-flow, gpui-node-graph with node-graph-core)?
2. Which theming and control features of the Qt canvas (`weave/canvas`, `weave/node`, `weave/group`, `weave/themes`) the GPUI canvas lacks, and where each one should live.

The rule from P9 still holds. Logic and gestures go into `weave-view`, toolkit-free and tested. The shell only draws and forwards input. Every finished action is one control-API call, so it is one undo step.

## 1. The three node editors: taken, and still open

**Taken already** (see `rust/THIRD_PARTY_NOTICES.md`):

| From | Into `weave-view` | Status |
|---|---|---|
| node-graph-core `subway.rs` | `subway.rs`, orthogonal wires | ported with its tests (`WireStyle::Orthogonal`) |
| ferrum-flow `layered_dag.rs` | `arrange.rs`, the "Arrange" command | ported |
| gpui-flow / xyflow `bezier` | `geometry::bezier` | ported |
| ideas only | culling, snap guides, sub-graph copy, port dimming while wiring, the catalog a dropped wire opens, dangling wires | written new |

**Still worth taking**, most useful first:

| Item | Source | Kind | Note |
|---|---|---|---|
| Typed actions with stable ids and labels (`weave.canvas.delete-selection`, ...), with default key bindings | gpui-node-graph | idea | Shared by the context menus, a command palette and the keymap. The GPUI shell has no key bindings yet. |
| Anchor menu per port (right-click a port: disconnect, add a compatible node) | gpui-node-graph | idea | It pairs with the Qt port and trace menus below. |
| Align and distribute selection | ferrum-flow, gpui-node-graph | code, Apache-2.0 | Small pure functions over boxes; the result is one `node.move`. |
| `pack_isolated` (packs unconnected nodes after the layered layout) | ferrum-flow | code, Apache-2.0 | A small follow-up to `arrange.rs`. |
| `smooth_step` and `straight` edge paths | gpui-flow / xyflow | code, MIT | These give Qt's "Straight" and "Angular" trace styles (see 2.4). |
| Minimap with click-to-pan | gpui-flow | idea | Qt's minimap does more and is the model (2.2); take only the viewport maths. |
| Background patterns: lines, cross | gpui-flow | idea | Qt's grid types (2.4) are the target. |
| Handles measured after layout | gpui-flow | idea | Port spots come from `Metrics` today. Measure only if kit widgets make node heights unpredictable. |
| Force-directed layout | ferrum-flow | code | Low value for dataflow DAGs. Skip unless asked. |

**Not taken**, as before: their undo stacks and graph stores (the document owns both), their GPUI forks, and generic id types.

## 2. The Qt canvas: features the GPUI canvas lacks

Status: **has** means the GPUI shell does it now. **part** means it is partly there. **no** means it is missing.

### 2.1 Wiring and node menus

| Qt feature | Qt source | GPUI | Where it goes |
|---|---|---|---|
| A wire dropped on empty canvas opens a **searchable** compatible-node menu: type to filter, arrow keys, Enter places and connects | `menu_controllers.py` `CompatibleNodeMenuController`, `_PortSignatureCache`; `states/connection_drag.py` | part: a catalog opens, but it is a plain button list with no search or keys | Filtering and ranking in `weave-view` (beside `kinds_for`). The shell draws it with kit `input`, `list` and `popover`. |
| Right-click the background: a search field with all nodes, a "Browse Nodes" tree by category, and File (New, Open, Save, Save As, Recent), Plugins..., Clear Canvas | `menu.py` `_build_registry_actions`, `SearchMenuController` | no | The shell, with kit `context_menu` and `popup_menu`. The searchable kind list is shared with the wire menu. |
| Right-click a node: Duplicate, Delete, Group, Ungroup, Configure Group, Add Inspector, Mirror to Panel, header colour, Undo and Redo, with counts for a multi-selection ("Delete 3 Nodes") | `menu.py` `_build_node_actions`, `menu_submenus.py` | part: all but Configure Group and Add Inspector (an inspector pins from its own Pin button) | The shell. Actions are `weave-view` calls. |
| Right-click a widget in a node: that widget's own menu (reset and so on) | `widgetcore` `get_binding_at`, `build_widget_menu` | no | After the node forms settle. |
| Drag from a connected input picks its wire up (detach and re-route) | `connection_drag.py` `_try_detach` | has | `weave-view` gesture: pointer down on a wired input starts `Gesture::Wire` from the far end, and the old wire is removed in the same call. |
| Snap to a port within `connection_snap_radius` while wiring | `connection_drag.py` | has (`WIRE_SNAP_PX`) | `weave-view`: nearest compatible port within a radius in screen pixels. |
| Shake a node to disconnect it | `states/shake_gesture.py` | has | `weave-view` drag gesture: detect direction reversals, then one `wire.disconnect` batch. |

### 2.2 Minimap

Qt's `CanvasMinimap` (`canvas/minimap.py`, about 950 lines) has these features:

- It is docked in a corner and can be dragged to any of the four, snapping to the nearest one (`MinimapCorner`, `SnapOverlay`). The corner is kept in settings.
- It auto-minimizes to an icon when the pointer leaves, with an animation, and a pin button turns that off.
- Buttons: pin (auto-hide), grid snapping on or off, reset view, fit view. There is also a zoom percentage label.
- A viewport lens with rounded corners. Clicking or dragging on the map pans the main view.
- Node blocks are drawn in their header colours. Its style comes from `StyleManager`, which can update it live.

GPUI: **has** (`weave-view/src/minimap.rs`, `weave-gpui/src/map.rs`). Corner and pin are kept in `$XDG_CONFIG_HOME/weave/gpui.json`.

**Where it went:**
- The maths goes into `weave-view`: map and world transform, lens rectangle, click-to-pan, and the corner snap rule.
- The shell draws it as an overlay layer with a `canvas()` element. Its corner and pin state go into the window's settings.

### 2.3 Node chrome still missing

These come after the current parity work. The header gradient and line, slider, minimize, ports, grip, shadow, glow and fonts are done.

| Qt feature | Qt source | GPUI |
|---|---|---|
| Header icons, tinted per context (header, menu, minimap) | `node/icons.py` `NodeIconProvider` | has: header icons (menus and minimap not yet) |
| Editable title (double-click to rename) | `subcomponents.py` `EditableTitle` | has |
| Computing pulse glow while a node runs. Waveforms: breathe, flash, heartbeat, ripple, sawtooth, orbital | `node/pulse_mixin.py` | has: all six waveforms, orbital by default (a spot runs the edge in place of Qt's conical gradient) |
| State overlays: a passthrough or disabled tint over the node and its wires | `core.py` `_overlay_color`, `trace.py` `set_state_overlay` | has (passthrough, disabled, failed) |
| Themed node tooltips | `node/tooltip.py` | no |
| Summary ports on a minimized node | `geometry_mixin.py` `_set_ports_visible` | no |
| Resize by the grip | `subcomponents.py` `ResizeHandle` | has (`Gesture::Resize`, one `node.resize`) |
| Ghost nodes (kind not loaded) | `node/ghost.py` | part: dangling wires show; no ghost body |
| Field captions ("Value:", "Text:") and result readouts | `widgetcore` | part: captions missing; readout says "Waiting for input" |

### 2.4 Canvas look and view controls

| Qt feature | Qt source | GPUI |
|---|---|---|
| Grid types: none, lines, dots, lines with accents, dots with accents | `canvas/grid.py` `GridType`, `GridRenderer` | has (`weave-view/src/grid.rs`) |
| Trace styles: Bezier, Straight, Angular | `menu_submenus.py` `_TRACE_STYLE_LABELS`, `node/trace.py` | has: Bézier, Straight and Angular in Qt's own shapes (`_calculate_path`), and routed |
| Grid snapping on or off | `core.py` `snapping_enabled`, minimap button | has |
| Fit, reset zoom, focus on an item (Ctrl + right double-click) | `canvas/view.py` | has (reset zoom centres the content, as Qt's) |
| Keyboard: Ctrl+Z / Ctrl+Shift+Z, Delete / Backspace, Ctrl+D duplicate, Ctrl+A, Ctrl+G / Ctrl+Shift+G group and ungroup, Ctrl+N/O/S/Shift+S, Esc, Ctrl+1..9 and Alt+1..9 layouts | `states/default.py`, `menu.py` | part: all but Ctrl+N/O/S/Shift+S (the shell has no file commands yet) |

### 2.5 Theming and panels

| Qt feature | Qt source | GPUI |
|---|---|---|
| Theme menu: built-in themes, load a theme file, per-category style submenu | `menu_submenus.py` `_build_themes_submenu`, `_build_styles_submenu`; `themes/styles.py` `StyleManager`, `style_registry.py` | has: a Themes menu (the sixteen, then files), Load Theme File…, and theme files with Qt's categories (`weave-gpui/src/theme_file.rs`) |
| Live style updates to every subscriber (nodes, traces, minimap, grid) | `StyleManager` `on_style_changed` | has, via a re-render |
| Header colour by index (swatches) | `menu_submenus.py` `_on_change_header_color_by_index`, `themes/swatches.py` | has: Set Header Color in the node menu, one step for the selection |
| App chrome from the Lace palette | `themes/theme_bridge.py`, `palette_bridge.py` | has (`lace-gpui` `skin::apply_spec`) |
| Dock panels: inspectors that follow the selection, static per-node mirrors, show, hide and close all | `canvas/commands/panels.py`, `dockadapter.py` | has: the canvas and its panels on the kit's `DockArea` (tabs, splits, drag, close); inspectors pin to a node; Mirror in Panel on the node menu; a Panels menu (`weave-view/src/panels.rs`, `weave-gpui/src/dock.rs`) |
| Session layouts: up to nine named panel layouts, Ctrl+1..9, Manage Layouts dialog | `canvas/commands/layouts.py`, `layouts_dialog.py` | has: a Layouts menu (apply, add, replace, manage), Ctrl+1..9 and Alt+1..9, a Manage Layouts dialog (rename, reorder, duplicate, remove). Kept in the settings file, not the graph file, and not undoable (see 2.7) |
| Node groups: group node, panel, splitter, dialog | `weave/group/` | part: group frames drawn; no group gestures or dialog |

### 2.6 Theme files

A GPUI theme file is the JSON Qt's `StyleManager.save_to_file` writes: style categories (`CANVAS`, `NODE`, `PORT`, `TRACE`, `MINIMAP`) of Qt's keys, colours as `[r, g, b, a]`, `"#rrggbb"` or Qt's `QColor` wrapper, over `__meta__.base_theme` (one of the sixteen). A `LACE` category of five seeds (`base`, `accent`, `text`, `surface`, `border`, and `neo`) derives the whole theme from them instead, as the built-ins are. Files load from the Themes menu, from `--theme FILE.json`, and from `themes/` beside the settings file.

### 2.7 Panels and layouts: where they differ from Qt

- **Where layouts live.** Qt keeps them in the graph file's `"panels"` section, and adding or editing them is an undo step. The control API has no call that writes that section, so the GPUI shell keeps them in its settings file (`gpui.json`, key `layouts`, in Qt's own shape) and edits are not undoable. Applying a layout is not undoable in Qt either. The active layout opens with the window, as a Qt file opens its own.
- **Where a new panel goes.** Qt splits a new panel beside the last one. The kit exports no split placement for a new panel, so a new panel joins the right dock as a tab, and it can be dragged into a split from there.
- **Add Layout** names the layout "Layout N" without asking. It is renamed in Manage Layouts.
- **Not taken yet:** sidebar pinning of panels, and a group's panel layout.

## 3. Suggested order

1. **Typed actions and key bindings** (ids and labels shared with menus).
   - They make 2.4's keyboard row and every later menu cheap.
2. **Context menus**: background, node and port, with the shared searchable kind list.
   - Make the wire-drop catalog searchable at the same time (2.1).
3. **Wire pick-up and port snap radius** (2.1), in `weave-view`.
4. **Minimap** (2.2): `weave-view` maths, then the overlay.
5. **Node chrome**: header icons, editable title, state overlays, computing pulse, resize gesture.
6. **View options**: grid types, trace styles (straight and angular from xyflow, MIT), grid snap, reset zoom and focus.
7. **Theming**: theme files and style categories through `lace-gpui`, and header swatches.
8. **Panels and layouts** on the kit's `dock` (done; 2.7 lists the differences).

Code taken from the three editors keeps the rules in `P9_GPUI_KIT_AND_NODE_GRAPHS.md` §4:
- an SPDX line for each licence;
- a header naming the source file and version;
- an entry in `rust/THIRD_PARTY_NOTICES.md`.

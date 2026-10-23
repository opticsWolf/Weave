# P9 groundwork: GPUI Kit, GPUI Fast, and three GPUI node editors

This note covers two things for P9, the GPUI front end. First, the toolkit P9 builds on: GPUI Kit, with GPUI Fast as an option. Second, what three GPUI node-graph editors offer Weave. None of the three becomes a dependency; the question is which ideas and code Weave can reuse, and under what licence.

All four projects were read from source: their crates.io releases, and GitHub for gpui-flow, which is not published.

## 1. The toolkit: GPUI Kit 0.8

**What it is.** `gpui-kit` 0.8.0 (Apache-2.0, longbridge) is one dependency for a whole GPUI application:

- `gpui_kit::*` is GPUI itself, the `gpui-pre` 0.3.9 family, a published snapshot of Zed's GPUI;
- `gpui_kit::platform` is the windowing backend for desktop or web;
- `gpui_kit::base` (`gpui-base`) is behaviour and infrastructure;
- `gpui_kit::component` (`gpui-component`, 60+ styled components) and `gpui_kit::assets` (icons and fonts) are default features.

`gpui_kit::application()` and `gpui_kit::init(cx)` start everything, and `#[gpui_kit::test]` replaces GPUI's test macro. The application never names GPUI, so a GPUI upgrade is a kit upgrade.

**What it means for Weave.** The P3 shell (`rust/apps/weave-gpui`, about 650 lines over `weave-view`) is on `gpui` 0.2.2, which gpui-component has not supported since 0.5. P9 moves the shell to `gpui-kit = "0.8"`. The port is small: `weave-view`, where the logic and its tests live, knows no toolkit. The kit is edition 2024, as the shell must be.

What the shell takes from the kit:

| Weave needs | gpui-component |
|---|---|
| Node forms (the R7 renderer) | `input` (text, `number_input`), `checkbox`, `switch`, `select`, `slider`, `progress`, `button`, `label`, `form` (`field`); the rows `weave_view::Form` describes map one to one |
| Dock panels and mirrors | `dock` (dock, panels, tab panels) |
| Node catalog, command palette | `command`, `searchable_list`, `popover`, `menu` |
| Inspector, session tree, plugin list | `table`, `tree`, `tab`, `sidebar`, `virtual_list` |
| Messages and confirmation dialogs (grants, sign-off) | `notification`, `dialog` |
| Plot displays (spectra, fit residuals) | `plot`, `chart` (line, area, bar) |
| Colours, settings | `color_picker`, `setting` |
| Light and dark themes | `theme` |

The canvas itself (nodes, wires, rubber band, minimap) is Weave's own element drawn with GPUI's `canvas` and `PathBuilder`. A node's body can hold kit components; gpui-flow shows that this works.

## 2. GPUI Fast 0.1.10, as an option

`gpui-fast` (Apache-2.0, longbridge) is a fork of GPUI, labelled experimental. It adds:

- **Retained mode.** Unchanged views, layout nodes and text measurements are reused. On Linux, the project measures:

  | Frame | Upstream | GPUI Fast |
  |---|---|---|
  | Unchanged window | 3.31 ms | 0.19 ms |
  | Scrolling a sidebar | 5.95 ms | 0.79 ms |
  | Streaming updates | 5.06 ms | 1.35 ms |

- **Scroll layers.** GPU tiles and list rows are cached while scrolling.
- **Window composition.** Native content (a web view) can sit under GPUI overlays.

GPUI Kit selects it with one feature, `gpui-kit = { version = "0.8", features = ["gpui-fast"] }`, with no code changes. That swaps the core, the platform and every kit layer.

**What it means for Weave.** Weave's canvas is mostly static between edits: many nodes, few of them changing, and an evaluation repaints only a node's badge and outputs. That is what retained mode is for. The catch is GPUI Fast's rule that render state outside tracked entities, globals or list and scroll state needs `cx.notify()`. Weave's views read a `weave_view::CanvasView` that the control API's events update, so the shell must notify the canvas entity whenever `GraphModel::sync` reports something stale. That is one place, and the shell does it anyway.

**Plan.**
- `weave-gpui` gets a `gpui-fast` feature that passes through to `gpui-kit/gpui-fast`.
- The headless shell tests run on both backends.
- A frame-time benchmark on a 500-node graph (idle, pan, an evaluation updating 50 nodes) decides the default.
- Upstream stays the default until those numbers and the tests are in.
- GPUI Fast's repository pins Rust 1.98.1, but its crates declare no minimum version.

**Checked here (2026-10-23).** A probe crate on `gpui-kit = "0.8"` -- a view with a kit `Button` and `Checkbox`, drawn under `#[gpui_kit::test]` on the test platform -- builds with Rust 1.97 on Linux and passes headless:
- on the default backend: 841 crates, a 4 min 20 s cold debug build;
- with `--features gpui-fast`: 1 min 48 s more.

The `xattr` patch the 0.2.2 shell needed is not needed. One trap to remember: `use gpui_kit::*` also imports the kit's `test` macro, which shadows the built-in `#[test]` and makes it recurse. Import names explicitly in tests.

## 3. The three node editors

### gpui-flow (pacifio/gpui-flow, MIT, v0.1.0, March 2026)

A port of React Flow / xyflow to GPUI, about 1,900 lines, depending on Zed's GPUI from git.

**Concepts.**
- An entity `FlowState` holds nodes, edges and the viewport; `FlowGraph` renders it.
- `apply_node_changes` and `apply_edge_changes` take React Flow-style change lists.
- Node renderers are registered per node type.
- Handles are typed source or target, with a position; their bounds are measured after layout with a `canvas()` element.
- Connections are validated: no self-connections, no duplicates, per-handle `is_connectable`.
- Viewport culling keeps a 200 px margin.
- Background patterns (dots, lines, cross), a minimap with click-to-pan, a zoom and fit panel.
- Its own 100-step snapshot undo.

**What fits Weave.**
- **Edge geometry, as code:** the xyflow ports `get_bezier_path` (curvature-dependent control points by handle side, the label point at t = 0.5), `smooth_step` and `straight`. Weave's `weave_view::geometry::curve` is a fixed horizontal cubic; xyflow's curvature rule straightens short wires and loops backward ones better. Port it into `weave-view` as toolkit-free math. The code is MIT, from xyflow's MIT code: keep both notices.
- **Viewport culling** of nodes and wires with a margin: `weave-view`'s `Layout` gains `visible(viewport, margin)`, and the shell paints only that.
- **Handles measured after layout**, rather than computed port spots, once node bodies hold real kit widgets whose height Weave does not know in advance.
- **Snap to handle** within a radius while wiring, as a distance in screen pixels converted to world units.
- **Minimap and background patterns:** small, and easy to reimplement.

**What does not fit.**
- Its snapshot undo: Weave's document owns undo, and every finished gesture is one control-API call, so one undo step.
- `apply_*_changes` as the model: in Weave the model is the document, and the view follows its events.
- Its dependency on Zed's GPUI from git: it would not build against the kit as it stands.

### ferrum-flow (tu6ge/ferrum-flow, Apache-2.0, v0.3.1)

A plugin-based editor framework, about 13,000 lines, on `gpui` 0.2.2. Dormant according to awesome-gpui.

**Concepts.**
- A `Plugin` trait: `setup`, `on_event` returning `Continue` or `Stop`, `render` into a `RenderLayer` (background, edges, nodes, overlay), and `priority`.
- Interactions (dragging, box selection, panning) are state objects a plugin starts and the canvas routes events to.
- A `Command` trait (`execute`, `undo`, `to_ops`), so the same edit can be an operation stream for collaboration (`sync_plugin`).
- Pluggable layout strategies: longest-path layered DAG with a grid fallback on cycles, force-directed, and packing of isolated nodes; previewed, then applied.
- Snap guides that align with neighbours' edges and centres, at 4 screen pixels.
- Copying a selection as a sub-graph.
- Context menus, toasts, focus on selection, viewport frame, align and distribute.
- `plugin_testing`: headless plugin tests.

**What fits Weave.**
- **Layout strategies, as code where it is toolkit-free.** `LayeredDagLayout` uses only GPUI's `Point`. An "arrange" command fits Weave's graphs (dataflow DAGs), and its result is exactly one `node.move` call: one undo step for every node it moved. Port it to `weave-view` (`layout::layered`, plus `pack_isolated`) under Apache-2.0, with its notice.
- **Snap guides:** the rule is simple, and worth reimplementing in `weave-view`'s drag gesture.
- **Command → ops** is how Weave already works. A canvas gesture becomes `weave-control` ops (`graph.apply`), and the document applies them as one undo step. The idea confirms the design; there is no code to take.
- **Plugin layers with priorities** are a clean way to organise the shell's painters: background grid, groups, wires, nodes, overlays (rubber band, pending wire, snap guides, minimap). Use the structure; write Weave's own code.
- **Copying a sub-graph:** a selection's nodes, wires among them and groups, pasted as new uids. It should become one `graph.apply` call; it belongs in `weave-view` beside the gestures.
- **Headless plugin tests:** the same style as `weave-view`'s tests, so nothing new is needed.

**What does not fit.**
- Its own `Graph` store and undo: the document is Weave's store.
- The sync plugin's CRDT idea: the control API is already the place where a second client edits.

### gpui-node-graph (ignition-is-go/gpui-node-graph, Apache-2.0, v0.1.0) with node-graph-core

A native and WebAssembly editor, about 12,000 lines in one `lib.rs`, on `gpui-unofficial` 1.16 (another GPUI fork). `node-graph-core` (Apache-2.0, about 3,400 lines) is its pure model with no GPUI types; it was ported from Svelte and Leptos clients, so all three draw the same picture.

**Concepts.**
- **A controlled editor.** The view never changes the graph. It emits `GraphEvent::MutationRequested { mutations }` (`MoveNodes`, `RequestConnection`, `RemoveConnection`, `DeleteNodes`, `SetGroupMembership`, `ReconcileNodePorts`, ...), and the application decides and sends back the new state.
- Generic over the application's ids (`NodeId`, `PortId`, `ConnectionId`) and a `PortType` trait with `compatible(source, target)` and `type_label`.
- **"Subway" routing.** Orthogonal wires go around node boxes: A* over a sparse grid built from the inflated node bounds, with a bend penalty and a bias that makes neighbouring wires turn the same way, then a pass that nudges overlapping runs into parallel lanes. It is pure and unit-tested.
- **Deterministic world-space drawing** (`world.rs`, `layout.rs`). A node body is laid out once in world units, and text keeps explicit line breaks, so zooming never reflows it.
- A **node catalog** (`NodeCatalogItem` with ports) that a wire being drawn can open, so the chosen node arrives connected (`catalog_connects_draft`), and **anchor menus** per port.
- **Dangling connections.** A wire whose port has gone (`missing_port`, after a node's ports were reconciled) is kept and drawn, not dropped.
- Typed actions with stable ids and labels (`node-graph.delete-selection`, ...) and default key bindings.
- Align, distribute, a "smart grid", group and ungroup, a routing mode cycled per graph, an application-global theme.
- `tests/architecture.rs` holds the public API to rules.

**What fits Weave, and best.** Its design is the closest to Weave's: the view requests, the document decides.
- **The controlled-editor contract.** `weave-view` already works this way: a gesture becomes one API call, and the model follows events. Its mutation list is a good checklist for what the GPUI canvas must request. Weave's equivalent is `weave-ops`; `ReconcileNodePorts` maps to a dynamic node's reshape, and `SetGroupMembership` to groups.
- **Subway routing, as code.** `node-graph-core/src/subway.rs` is pure, unit-tested and depends on nothing (its `Point`, `Rect`). It suits a dense dataflow graph like Veil's, where curves cross nodes. Port it into `weave-view` as a second wire style beside the curves (`geometry::route_orthogonal`), under Apache-2.0, keeping its tests.
- **Port compatibility in the view.** `PortType::compatible` corresponds to Weave's port types (`weave-plugin` `[types]`, the engine's checks). While a wire is drawn, the view should dim incompatible ports. That needs the compatibility rule from the API: a small addition to `graph.kinds` or a `types.compatible` method in `weave-control 1.1-draft`.
- **The catalog a wire opens.** Letting a wire go on empty space opens `graph.kinds` filtered by compatible ports, and the chosen node is placed and connected in one `graph.apply`: one undo step. This is good for both people and agents.
- **Dangling connections** are what Weave's ghosts and reshapes need: a dynamic node's reshape, or a plugin kind not loaded yet, keeps its wires (P2d), and the canvas should show them as dangling rather than hide them.
- **Zoom without reflow.** Weave's node forms should be laid out in world units and scaled, not reflowed at every zoom. The P3 shell already scales; the explicit line-break rule is worth adopting.
- **Command ids and labels** for actions (`weave.canvas.delete-selection`, ...), shared by the menus, the command palette and the key bindings.

**What does not fit.**
- Its GPUI fork (`gpui-unofficial`) and the size of its single `lib.rs`: taking the renderer would mean porting it to `gpui-pre` and splitting it up. Ideas, not code, outside `node-graph-core`.
- Generic id types: Weave's ids are uid strings, and fixing them keeps `weave-view` simple.

## 4. Licences, and how to reuse code

| Project | Licence | Reuse in Weave (LGPL-3.0-only) |
|---|---|---|
| gpui-kit, gpui-component, gpui-base, gpui-fast | Apache-2.0 | Dependencies. Apache-2.0 is compatible with (L)GPLv3. |
| gpui-flow | MIT (its edge maths ported from xyflow, MIT) | Code may be copied; keep both copyright notices. |
| ferrum-flow | Apache-2.0 | Code may be copied; keep its licence and notice, and mark changes. |
| gpui-node-graph, node-graph-core | Apache-2.0 | As above. |

**Rules for P9.**
- A file that carries ported code keeps an SPDX line for each licence (for example `LGPL-3.0-only AND Apache-2.0`) and a comment naming the source file and version.
- `rust/THIRD_PARTY_NOTICES.md` lists each source, its licence text and what was taken.
- Ported code goes into `weave-view`, toolkit-free and tested, never into the shell. Nothing from these projects becomes a dependency.

## 5. What P9 takes, in order

1. **Move the shell to `gpui-kit` 0.8**, edition 2024. The P3 shell tests must pass headless on the kit's test platform.
2. **`gpui-fast` as a feature**; the benchmark decides the default.
3. **Node forms on gpui-component.** `weave_view::Form` rows map to kit widgets, and the parity test with `spec_render` stays the R7 gate.
4. **Into `weave-view`, ported:**
   - xyflow edge geometry (gpui-flow);
   - layered and packed layouts (ferrum-flow);
   - subway routing (node-graph-core).

   **Into `weave-view`, written new:**
   - culling;
   - snap guides;
   - copying a sub-graph;
   - port compatibility while wiring;
   - the catalog a wire opens, and dangling wires.

   Each finished action is one API call.
5. **The shell's painters as layers:**
   - background;
   - groups;
   - wires;
   - nodes;
   - overlays (band, pending wire, guides, minimap).
6. **The P9 gate:**
   - a saved graph opens and is edited through `Document` and `Bindings`;
   - a Veil graph evaluates with Qt not loaded;
   - Qt and GPUI run side by side on one engine;
   - plugin kinds can be placed, and a file watcher calls `plugins.reload`.

## Sources

- gpui-kit, gpui-component, gpui-base 0.8.0; gpui-fast 0.1.10 (its README and `docs/`); gpui-pre 0.3.9: crates.io and github.com/longbridge.
- gpui-flow: github.com/pacifio/gpui-flow (commit "init v0.1.0", 2026-03-23).
- ferrum-flow 0.3.1: crates.io, github.com/tu6ge/ferrum-flow.
- gpui-node-graph 0.1.0 and node-graph-core 0.1.0: crates.io, github.com/ignition-is-go/gpui-node-graph.
- The awesome-gpui list (upd.dev/zed-industries/awesome-gpui), for which projects are active.

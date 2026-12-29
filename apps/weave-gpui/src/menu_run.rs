// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! What the window does for a [`MenuCommand`]: the other side of
//! [`menu`](crate::menu)'s boundary. The menus build their rows from a
//! read-only [`MenuSnapshot`] and send typed commands; this runs them on the
//! window -- the canvas commands (one undo step each, as the Qt canvas has
//! them), the session file, the panels and layouts, the groups, the theme --
//! and hands the open menu's own moves back to [`MenuController`].
//!
//! Only [`run`], [`step`], [`window_command`] and [`session_command`] hold
//! the whole [`WeaveWindow`]: they unpack the fields a command's own handler
//! needs and hand those over, bundled where a handler needs more than a few
//! ([`MenuParts`], [`DockCommands`], the dock's own `DockParts`). A handler
//! reads and writes only what it is given (the canvas, the menus, the inline
//! editors, the panels, the status line) and answers with what it cannot reach
//! from them, so nothing here borrows the window it does not draw on.
//!
//! [`window_command`] is one level: each family of the window's own commands is
//! a call on the type that owns its state -- the [`crate::Style`], the dock and its
//! panels, the canvas, the session file -- so no arm of it grows a second
//! `match` of its own (`N16`). The one family that cannot be narrowed is the
//! session's: opening a file replaces the scene every other handler draws
//! from.
//!
//! [`WeaveWindow::dispatch_menu_command`] is the only way in, and it commits
//! what an editor still holds once before it gets here; nothing here
//! flushes again.

use std::collections::VecDeque;

use gpui_kit::{Context, Window};
use serde_json::Value as J;
use weave_gpui_ext::ExtensionRegistry;
use weave_view::field_menu::{self, FieldCommand};
use weave_view::form::{Field, Widget};
use weave_view::{CanvasView, Point, Rect, actions};

use weave_chart::export::Format;

use crate::chart::ChartShot;
use crate::dock::DockParts;
use crate::edit_buffer::EditBuffer;
use crate::file::SessionFile;
use crate::inspector_pane::InspectorPanel;
use crate::menu::{
    FieldPress, GraphCommand, GroupCommand, LayoutCommand, MenuCommand, MenuController, MenuSnapshot,
    MenuTarget, Note, PanelCommand, SessionCommand, StyleCommand, TextBox,
};
use crate::{DockHost, FieldKey, Relaunch, SharedClient, WeaveWindow, map::MapCommand, report};

// ---------------------------------------------------------------------------
// What a command's own handler is given.

/// The window parts a menu command's handler reads and writes, each borrowed
/// on its own: the scene the right button went down on, the open menu, the
/// extensions whose fields it offers, the editors whose held text a form row's
/// menu reads, the panels' own views, and the status line a refusal goes to.
///
/// A handler takes these together instead of listing five or six of them
/// (`N21`) and never the window: what it cannot reach from here it says in a
/// [`crate::canvas_pane::CanvasEffect`], or hands back for the window to do.
pub(crate) struct MenuParts<'a> {
    /// The scene: the graph, its layout, the viewport and the gestures.
    pub canvas: &'a mut CanvasView<SharedClient>,
    /// The menus: the open one, its own input and the right-click state.
    pub menus: &'a mut MenuController,
    /// The registered extensions: node bodies and custom controls.
    pub extensions: &'a ExtensionRegistry,
    /// The inline editors, whose held text and capabilities a menu reads.
    pub edits: &'a EditBuffer,
    /// The panels' own views: the rows a field menu is about.
    pub inspector: &'a mut InspectorPanel,
    /// The last refusal or failure, shown as a note over the window.
    pub status: &'a mut Option<String>,
}

/// Window *w*'s [`MenuParts`], each field borrowed on its own.
///
/// It expands where the borrow is taken, so nothing in this module holds a
/// borrowing struct over the window -- the rule [`DockParts`] keeps for the
/// dock (`N2`), here for the menus.
macro_rules! menu_parts {
    ($w:expr) => {
        $crate::menu_run::MenuParts {
            canvas: &mut $w.canvas,
            menus: &mut $w.menus,
            extensions: &$w.extensions,
            edits: &$w.edits,
            inspector: &mut $w.inspector,
            status: &mut $w.status,
        }
    };
}

/// The window parts a panel or layout command reads and writes, each borrowed
/// on its own: the dock that arranges them, the panels it places (with the
/// extensions and the canvas focus the dock needs, [`DockParts`]), the scene
/// its mirrors follow, the file its layouts are kept in, and the panels' own
/// views (the Manage Layouts dialog's draft).
pub(crate) struct DockCommands<'a> {
    /// The dock: the `DockArea`, its skin, and the arrangement a layout
    /// leaves waiting for a window.
    pub docks: &'a mut DockHost,
    /// The panels it places, the extensions whose docks it hosts and the
    /// canvas focus its centre panel takes.
    pub parts: DockParts<'a>,
    /// The scene the mirrored panels follow and a layout is applied to.
    pub canvas: &'a CanvasView<SharedClient>,
    /// The session file the layouts are kept in.
    pub file: &'a mut SessionFile,
    /// The panels' own views: the Manage Layouts dialog's draft and rows.
    pub inspector: &'a mut InspectorPanel,
}

/// Window *w*'s [`DockCommands`], each field borrowed on its own.
macro_rules! dock_commands {
    ($w:expr) => {
        $crate::menu_run::DockCommands {
            docks: &mut $w.docks,
            parts: $crate::dock::dock_parts!($w),
            canvas: &$w.canvas,
            file: &mut $w.file,
            inspector: &mut $w.inspector,
        }
    };
}

/// Run *command* on *w*, and whatever it asks for in turn, each before
/// what comes after it (as a call would). `false` for an unknown canvas
/// command or a theme file that would not load.
pub(crate) fn run(
    w: &mut WeaveWindow,
    command: MenuCommand,
    window: &mut Window,
    cx: &mut Context<WeaveWindow>,
) -> bool {
    let mut queue = VecDeque::from([command]);
    let mut done = true;
    while let Some(command) = queue.pop_front() {
        let (ok, then) = step(w, command, window, cx);
        done &= ok;
        for next in then.into_iter().rev() {
            queue.push_front(next);
        }
    }
    done
}

/// One command; whether it ran, and what it asks for next.
fn step(
    w: &mut WeaveWindow,
    command: MenuCommand,
    window: &mut Window,
    cx: &mut Context<WeaveWindow>,
) -> (bool, Vec<MenuCommand>) {
    match command {
        // The controller is set aside while it reads the window.
        MenuCommand::Menu(op) => {
            let mut menus = std::mem::take(&mut w.menus);
            let then = menus.handle(op, &MenuSnapshot::of(w), window, cx);
            w.menus = menus;
            (true, then)
        }
        // A canvas command, or a layout's name (which is the dock's).
        MenuCommand::Action(id) => {
            let screen = w.cards.screen();
            let ran = canvas_action(&mut menu_parts!(w), screen, id);
            if !ran.handled {
                let at = actions::LAYOUTS.iter().position(|l| *l == id);
                let applied = at.is_some_and(|i| w.docks.apply_layout_at(&w.canvas, &mut w.panels, i, cx));
                if applied {
                    DockHost::apply_pending_layout(w, cx);
                }
                return (applied, Vec::new());
            }
            if ran.title {
                w.refresh_title(cx);
            }
            if ran.settings {
                w.minimap_command(MapCommand::SaveSettings);
            }
            (true, Vec::new())
        }
        MenuCommand::ContextMenu(p) => {
            let then = context_menu(&mut menu_parts!(w), p, cx);
            (true, then)
        }
        MenuCommand::PanelMenu { shown, at } => {
            // A compiled app shows its panels alone: their fields have menus,
            // its nodes are not the user's to change.
            let nodes = w.app.is_none();
            let then = panel_menu(&mut menu_parts!(w), &shown, at, nodes, cx);
            (true, then)
        }
        MenuCommand::SetField { uid, name, value } => {
            let field = crate::inspector_pane::menu_field(&w.canvas, &w.extensions, &uid, &name);
            if let Some((field, _)) = field {
                w.edit_field(&uid, &field, value, cx);
            }
            (true, Vec::new())
        }
        // A form edit is one `param.set`, which the canvas sends.
        MenuCommand::Field { uid, name, command } => {
            let edit = field_command(&mut menu_parts!(w), (&uid, &name), &command, cx);
            if let Some((uid, field, value)) = edit {
                w.edit_field(&uid, &field, value, cx);
            }
            (true, Vec::new())
        }
        // A chart menu entry touches only the shared view state or clipboard.
        MenuCommand::Chart { uid, name, place, command, pointer_text } => {
            use crate::chart_view::ChartMenuCommand;
            if command == ChartMenuCommand::CopyAtPointer {
                if let Some(text) = pointer_text {
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
                }
            } else if matches!(command, ChartMenuCommand::CopyPicture | ChartMenuCommand::SavePicture) {
                if let Some(shot) = w.edits.chart_shot(&uid, &name, &place, cx) {
                    match command {
                        ChartMenuCommand::CopyPicture => copy_chart(shot, cx),
                        _ => save_chart_asking(shot, window, cx),
                    }
                }
            } else {
                let (_, tsv) = w.edits.apply_chart_command(&uid, &name, &place, command);
                if let Some(text) = tsv {
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
                }
            }
            (true, Vec::new())
        }
        MenuCommand::Graph(command) => (graph_command(&mut menu_parts!(w), command), Vec::new()),
        MenuCommand::FocusCanvas => {
            w.focus_canvas(window, cx);
            (true, Vec::new())
        }
        MenuCommand::Text { uid, name, place, edit } => {
            w.edits.text_edit(&FieldKey::at(&uid, &name, &place), edit, window, cx);
            (true, Vec::new())
        }
        // The session, the panels, the layouts, the groups, the theme, the
        // relaunch banner: the window's own machinery.
        command => window_command(w, command, window, cx),
    }
}

// ---------------------------------------------------------------------------
// The canvas commands.

/// What running a canvas command asks of the window besides the canvas: a
/// handler holding only the canvas, the menus and the status line has neither
/// the title nor the settings file, so it says what follows from it.
#[derive(Clone, Copy, Default)]
struct Ran {
    /// It was one of them (the caller tries the layouts otherwise).
    handled: bool,
    /// The graph's values changed: the title may say more.
    title: bool,
    /// The view's settings changed: the minimap keeps them.
    settings: bool,
}

impl Ran {
    /// It ran, and what the title shows may have changed.
    const TITLE: Ran = Ran { handled: true, title: true, settings: false };
    /// It ran, and the settings the minimap keeps changed with it.
    const SETTINGS: Ran = Ran { handled: true, title: false, settings: true };
    /// It ran, and nothing else follows.
    const PLAIN: Ran = Ran { handled: true, title: false, settings: false };
}

/// Run the canvas command *id* (`weave_view::actions`): what its key and its
/// menu entry do. Not `handled` for an id that is no
/// canvas command.
fn canvas_action(parts: &mut MenuParts<'_>, screen: Rect, id: &str) -> Ran {
    if let Some(ran) = history_action(parts, id) {
        return ran;
    }
    if let Some(ran) = graph_action(parts, id) {
        return ran;
    }
    view_action(parts, screen, id).unwrap_or_default()
}

/// Undo, redo and evaluate: each changes what the title shows.
fn history_action(parts: &mut MenuParts<'_>, id: &str) -> Option<Ran> {
    let canvas = &mut *parts.canvas;
    let r = match id {
        actions::UNDO => canvas.undo().map(drop),
        actions::REDO => canvas.redo().map(drop),
        // `graph.start` reads the graph's values: the pending ones went first.
        actions::EVALUATE => canvas.evaluate().map(drop),
        _ => return None,
    };
    report(parts.status, r);
    Some(Ran::TITLE)
}

/// The commands that change the graph.
fn graph_action(parts: &mut MenuParts<'_>, id: &str) -> Option<Ran> {
    let canvas = &mut *parts.canvas;
    let r = match id {
        actions::COPY => canvas.copy().map(drop),
        actions::PASTE => {
            let at = paste_point(canvas);
            canvas.paste(at).map(drop)
        }
        actions::DELETE => canvas.remove_selected().map(drop),
        actions::RUN => canvas.run_selected().map(drop),
        actions::DUPLICATE => canvas.duplicate().map(drop),
        actions::GROUP => canvas.group_selected().map(drop),
        actions::UNGROUP => canvas.ungroup_selected().map(drop),
        actions::ARRANGE => canvas.arrange().map(drop),
        _ => return None,
    };
    report(parts.status, r);
    Some(Ran::PLAIN)
}

/// Where Paste puts the copy: beside the selection's place (or the view's
/// corner).
fn paste_point(canvas: &CanvasView<SharedClient>) -> Point {
    canvas
        .selection
        .iter()
        .filter_map(|u| canvas.graph.nodes.get(u))
        .map(|n| Point::new(n.pos.0 + 40.0, n.pos.1 + 40.0))
        .next()
        .unwrap_or_else(|| canvas.viewport.to_world(Point::new(40.0, 40.0)))
}

/// The commands that change the view, not the graph.
fn view_action(parts: &mut MenuParts<'_>, screen: Rect, id: &str) -> Option<Ran> {
    let canvas = &mut *parts.canvas;
    match id {
        actions::FIT => {
            canvas.fit(screen);
        }
        actions::RESET_ZOOM => {
            canvas.reset_zoom(screen);
        }
        actions::FOCUS => {
            canvas.focus_selection(screen);
        }
        actions::SELECT_ALL => canvas.select_all(),
        actions::INVERT_SELECTION => canvas.invert_selection(),
        actions::WIRE_STYLE => {
            let next = canvas.wire_style.next();
            canvas.set_wire_style(next);
        }
        actions::GRID_TYPE => canvas.grid_type = canvas.grid_type.next(),
        actions::GRID_SNAP => canvas.grid_snap = !canvas.grid_snap,
        actions::ALIGN => canvas.snap = !canvas.snap,
        actions::CANCEL => {
            canvas.cancel();
            parts.menus.dismiss();
            return Some(Ran::PLAIN);
        }
        _ => return None,
    }
    // The wire style and the grid are kept in the settings.
    Some(if matches!(id, actions::WIRE_STYLE | actions::GRID_TYPE | actions::GRID_SNAP | actions::ALIGN) {
        Ran::SETTINGS
    } else {
        Ran::PLAIN
    })
}

// ---------------------------------------------------------------------------
// The right-click menus.

/// The menu a right-click at the canvas point *p* opens: a field's (pressed
/// on a form row), a node's (it becomes the selection unless it is in it),
/// a port's, a wire's, or the canvas's own.
fn context_menu(parts: &mut MenuParts<'_>, p: Point, cx: &mut Context<WeaveWindow>) -> Vec<MenuCommand> {
    let at = parts.canvas.viewport.to_world(p);
    let target = match field_target(parts, cx) {
        Some(target) => target,
        None => {
            parts.menus.color_member = caption_member(parts.canvas, p, at);
            hit_target(parts.canvas, p)
        }
    };
    vec![MenuCommand::Menu(crate::menu::MenuOp::Open { target, at })]
}

/// The menu a right-click in a panel at the window point *over* opens: a
/// field's (pressed on its row), or, with *nodes*, the one the node or group
/// *shown* has on the canvas.
fn panel_menu(
    parts: &mut MenuParts<'_>,
    shown: &str,
    over: Point,
    nodes: bool,
    cx: &mut Context<WeaveWindow>,
) -> Vec<MenuCommand> {
    let target = field_target(parts, cx).or_else(|| {
        let canvas = &mut *parts.canvas;
        if !nodes {
            return None;
        }
        if !canvas.graph.nodes.contains_key(shown) {
            parts.menus.color_member = None;
            return Some(group_target(canvas, shown)).filter(|t| matches!(t, MenuTarget::Node(_)));
        }
        let captioned = canvas.layout.group_of(shown).is_some_and(|g| g.spec.captions && !g.minimized);
        parts.menus.color_member = captioned.then(|| shown.to_string());
        Some(node_target(canvas, shown.to_string()))
    });
    let open = target.map(|target| MenuCommand::Menu(crate::menu::MenuOp::OpenOver { target, over }));
    open.into_iter().collect()
}

/// The field menu's target, when the right button went down on a chart or
/// a form row with a field menu.
fn field_target(parts: &mut MenuParts<'_>, cx: &mut Context<WeaveWindow>) -> Option<MenuTarget> {
    if let Some(chart) = parts.menus.right_chart.take() {
        parts.menus.right_field = None;
        return Some(MenuTarget::Chart {
            node: chart.node,
            field: chart.field,
            place: chart.place,
            info: chart.info,
        });
    }
    let FieldPress { node, field, place, without } = parts.menus.right_field.take()?;
    crate::inspector_pane::menu_field(parts.canvas, parts.extensions, &node, &field)?;
    let can_paste = cx.read_from_clipboard().and_then(|c| c.text()).is_some_and(|t| !t.is_empty());
    let text = text_box(parts.edits, &FieldKey::at(&node, &field, &place), cx);
    let row = parts.inspector.selected_path(&node, &field, &place, cx);
    Some(MenuTarget::Field { node, field, place, can_paste, text, row, without })
}

/// What the text box of *key* (a line edit, a multi-line box or a code
/// editor) allows now; `None` for a field without one.
fn text_box(edits: &EditBuffer, key: &FieldKey, cx: &gpui_kit::App) -> Option<TextBox> {
    macro_rules! of {
        ($states:expr) => {
            if let Some(state) = $states.get(key) {
                let s = state.read(cx);
                let caps = s.context_menu_capabilities();
                return Some(TextBox {
                    editable: caps.is_editable(),
                    copyable: caps.is_copyable(),
                    has_text: !s.value().is_empty(),
                });
            }
        };
    }
    of!(edits.inputs);
    of!(edits.text_areas);
    of!(edits.code_editors);
    None
}

/// On a group member with its caption showing (not on the group's own
/// header): the member whose caption Set Header Color colours.
fn caption_member(canvas: &CanvasView<SharedClient>, p: Point, at: Point) -> Option<String> {
    match canvas.hit(p) {
        weave_view::Hit::Node { uid, .. } => canvas
            .layout
            .group_of(&uid)
            .filter(|g| g.spec.captions && !g.minimized && !g.header.contains(at))
            .map(|_| uid),
        _ => None,
    }
}

/// What is under the canvas point *p*, as a menu target; a node not in the
/// selection becomes it.
fn hit_target(canvas: &mut CanvasView<SharedClient>, p: Point) -> MenuTarget {
    match canvas.hit(p) {
        weave_view::Hit::Port { node, name, output } => MenuTarget::Port { node, port: name, output },
        weave_view::Hit::Node { uid, .. } => node_target(canvas, uid),
        weave_view::Hit::Wire(wire) => MenuTarget::Wire(wire),
        // A group's frame: its members' menu (Qt's group is one node, with a
        // node's menu).
        weave_view::Hit::Group(g) => group_target(canvas, &g),
        _ => MenuTarget::Canvas,
    }
}

/// Node *uid*'s menu; not in the selection, it becomes it.
fn node_target(canvas: &mut CanvasView<SharedClient>, uid: String) -> MenuTarget {
    if !canvas.selection.contains(&uid) {
        canvas.selection = canvas.layout.whole_groups([uid.clone()]);
    }
    canvas.raise_selected(&uid);
    MenuTarget::Node(uid)
}

/// Group *g*'s members become the selection, and the menu is its first's.
fn group_target(canvas: &mut CanvasView<SharedClient>, g: &str) -> MenuTarget {
    let members: Vec<String> = canvas
        .graph
        .groups
        .iter()
        .find(|s| s["uuid"].as_str() == Some(g))
        .and_then(|s| s["members"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|m| m.as_str().map(str::to_string))
        .collect();
    match members.first().cloned() {
        Some(first) => {
            canvas.selection = members.into_iter().collect();
            MenuTarget::Node(first)
        }
        None => MenuTarget::Canvas,
    }
}

// ---------------------------------------------------------------------------
// The field menus.

/// A form edit a handler cannot make itself: *uid*'s *field*, and the value a
/// `param.set` sends ([`WeaveWindow::edit_field`]).
type FieldEdit = (String, Field, J);

/// Run a field menu entry on (*uid*, *name*): an edit (one `param.set`), or
/// the clipboard. The edit itself is handed back for the window to send.
fn field_command(
    parts: &mut MenuParts<'_>,
    (uid, name): (&str, &str),
    command: &FieldCommand,
    cx: &mut Context<WeaveWindow>,
) -> Option<FieldEdit> {
    let (field, default) = crate::inspector_pane::menu_field(parts.canvas, parts.extensions, uid, name)?;
    match command {
        FieldCommand::CopyValue => {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(field_menu::copy_text(&field)));
            None
        }
        FieldCommand::CopyPath(path) => {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(path.clone()));
            None
        }
        FieldCommand::SetAccess { .. } if matches!(field.widget, Widget::PermissionTree { .. }) => {
            let value = field_menu::apply(&field, command, default.as_ref(), None)?;
            set_access(parts.inspector, (uid, name), &field, value, cx)
        }
        _ => {
            let clipboard = cx.read_from_clipboard().and_then(|c| c.text());
            match field_menu::apply(&field, command, default.as_ref(), clipboard.as_deref()) {
                Some(value) if value != field.value => Some((uid.to_string(), field.clone(), value)),
                None if *command == FieldCommand::PasteValue => {
                    *parts.status = Some(format!("{name}: the clipboard holds no value for it"));
                    None
                }
                _ => None,
            }
        }
    }
}

/// A permission tree's new *value*: repainted in place, as a click is, so
/// the opened folders stay open; then committed like one.
fn set_access(
    inspector: &mut InspectorPanel,
    (uid, name): (&str, &str),
    field: &Field,
    value: J,
    cx: &mut Context<WeaveWindow>,
) -> Option<FieldEdit> {
    let Widget::PermissionTree { scope } = &field.widget else { return None };
    let ceiling = scope.ceiling.clone();
    let slots: Vec<_> = inspector.item_views.keys().filter(|k| k.is_field(uid, name)).cloned().collect();
    for slot in &slots {
        let Some(held) = inspector.item_views.get_mut(slot) else { continue };
        let (values, live, model) = (held.values.clone(), held.live, held.model.clone());
        held.shown = value.clone();
        model.update(cx, |m, cx| {
            crate::paint_permissions(m, &values, &value, ceiling.as_ref(), live);
            cx.notify();
        });
    }
    if value == field.value {
        return None;
    }
    Some((uid.to_string(), field.clone(), value))
}

// ---------------------------------------------------------------------------
// The graph commands.

/// Place, connect and remove: the canvas's own edits, one undo step each.
fn graph_command(parts: &mut MenuParts<'_>, command: GraphCommand) -> bool {
    let canvas = &mut *parts.canvas;
    let r = match command {
        GraphCommand::Place { kind, at } => canvas.add_node(&kind, at).map(drop),
        GraphCommand::PlaceConnected { kind, port, at, from: (node, from, output) } => {
            canvas.place_connected(&kind, at, (&node, &from, output), &port).map(drop)
        }
        GraphCommand::Disconnect { node, port, output } => {
            canvas.disconnect_port(&node, &port, output).map(drop)
        }
        GraphCommand::DeleteWire(wire) => canvas.remove_wire(&wire),
    };
    report(parts.status, r);
    true
}

// ---------------------------------------------------------------------------
// The window's own commands: the session, the panels and layouts, the groups,
// the theme and the relaunch banner.

/// One level, one arm to a family (`N16`): which of the window's own commands
/// *command* is, and the call that runs it on the type that owns its state --
/// the [`crate::Style`], the dock and its panels, the canvas, the session file.
/// No arm matches a second time, so this stays a router and each family's
/// handler stays small. Everything else is `false`: it was not one of these.
fn window_command(
    w: &mut WeaveWindow,
    command: MenuCommand,
    window: &mut Window,
    cx: &mut Context<WeaveWindow>,
) -> (bool, Vec<MenuCommand>) {
    let done = match command {
        MenuCommand::Session(command) => session_command(w, command, window, cx),
        MenuCommand::Panel(command) => panel_command(&mut dock_commands!(w), command, cx),
        MenuCommand::Layout(command) => {
            let waits = layout_command(&mut dock_commands!(w), command, window, cx);
            if waits {
                // An arrangement is `DockArea` work in `&mut Window`: it is the
                // one piece of the dock's work that cannot borrow its parts, so
                // it comes back here (`N6`).
                DockHost::apply_pending_layout(w, cx);
            }
            true
        }
        MenuCommand::Group(command) => {
            if let Some(group) = group_command(&mut w.canvas, &mut w.status, command) {
                w.group_dialog_action(crate::group_dialog::GroupDialogAction::Open(group), window, cx);
            }
            true
        }
        MenuCommand::Style(command) => {
            let effect = w.style.apply_command(&mut w.canvas, &command);
            let ran = effect.ran;
            w.apply_style_effect(effect, window, cx);
            ran
        }
        MenuCommand::Plugins => {
            w.plugin_dialog_action(crate::plugin_dialog::PluginDialogAction::Open, window, cx);
            true
        }
        MenuCommand::Dismiss(Note::Status) => {
            w.status = None;
            true
        }
        MenuCommand::Dismiss(Note::Plugins) => {
            w.plugins_waiting = 0;
            true
        }
        MenuCommand::Relaunch { restart } => {
            relaunch(&mut w.relaunch, &mut w.status, restart);
            true
        }
        _ => false,
    };
    (done, Vec::new())
}

/// The session commands: New, Open, Save, Save As, and a path a host named.
/// They replace the file and the scene every other handler reads from, so they
/// are the one family that runs on the window itself -- the editors' flush
/// points and the dock's new arrangement go with them -- one command at a time.
fn session_command(
    w: &mut WeaveWindow,
    command: SessionCommand,
    window: &mut Window,
    cx: &mut Context<WeaveWindow>,
) -> bool {
    match command {
        SessionCommand::New => w.new_session_asking(window, cx),
        SessionCommand::Open => w.open_asking(window, cx),
        SessionCommand::Save => w.save_then(None, window, cx),
        SessionCommand::SaveAs => w.save_as_then(None, window, cx),
        SessionCommand::OpenPath(path) => w.open_path_asking(path, window, cx),
    }
    true
}

/// The panel commands: what the Panels menu and a node's Add Mirror entry do to
/// the panels the dock places, and to the extension docks beside them.
fn panel_command(dock: &mut DockCommands<'_>, command: PanelCommand, cx: &mut Context<WeaveWindow>) -> bool {
    match command {
        PanelCommand::AddInspector => {
            DockHost::add_inspector(dock.parts.panels, cx);
        }
        PanelCommand::Toggle(key) => {
            let hidden = dock.parts.panels.get(&key).is_some_and(|p| p.hidden);
            dock.parts.panels.set_hidden(&key, !hidden);
        }
        PanelCommand::ToggleExt(id) => dock.docks.toggle_ext_panel(dock.parts.extensions, &id, cx),
        PanelCommand::ShowAll => {
            dock.parts.panels.show_all();
            DockHost::show_all_ext_panels(dock.docks);
        }
        PanelCommand::HideAll => {
            dock.parts.panels.hide_all();
            DockHost::hide_all_ext_panels(dock.docks);
        }
        PanelCommand::CloseAll => {
            dock.parts.panels.close_all();
            DockHost::hide_all_ext_panels(dock.docks);
        }
        PanelCommand::Mirror(target) => {
            DockHost::mirror_node(dock.canvas, dock.parts.panels, &target, cx);
        }
        PanelCommand::CloseMirror(target) => {
            DockHost::close_panel(dock.parts.panels, &weave_view::panels::mirror_key(&target), cx)
        }
    }
    true
}

/// The layout commands: apply one (Ctrl+1...9, Alt+1...9, the Layouts menu) and
/// keep or name them. `true` when one was applied and its arrangement waits for
/// a window, which only the window can give it.
fn layout_command(
    dock: &mut DockCommands<'_>,
    command: LayoutCommand,
    window: &mut Window,
    cx: &mut Context<WeaveWindow>,
) -> bool {
    match command {
        LayoutCommand::Apply(i) => dock.docks.apply_layout_at(dock.canvas, dock.parts.panels, i, cx),
        LayoutCommand::Add => {
            dock.docks.add_layout(dock.parts.panels, dock.file, cx);
            false
        }
        LayoutCommand::Replace => {
            dock.docks.replace_layout(dock.parts.panels, dock.file, cx);
            false
        }
        LayoutCommand::Manage => {
            DockHost::manage_layouts(dock.parts.panels, dock.inspector, window, cx);
            false
        }
    }
}

/// The group commands: the canvas's own edits (one undo step each), and the
/// one that opens a dialog, whose group it is handed back for the window to
/// open (`None` for the others).
fn group_command(
    canvas: &mut CanvasView<SharedClient>,
    status: &mut Option<String>,
    command: GroupCommand,
) -> Option<String> {
    let r = match command {
        GroupCommand::Configure(group) => return Some(group),
        GroupCommand::ToggleMinimized(group) => canvas.toggle_group_minimized(&group).map(drop),
        GroupCommand::Color { member: Some(m), color } => canvas.set_node_color(&m, color),
        GroupCommand::Color { member: None, color } => canvas.set_color(color),
    };
    report(status, r);
    None
}

/// The relaunch banner's two answers (§17.3): **Not now** drops it, and
/// **Restart** records the reason the agent gave and says what a person does
/// next. Nothing is spawned and nothing is closed here -- a launcher restarts
/// Weave (`--evaluate`, a packaged app's updater), which is what keeps a test
/// that presses it honest.
fn relaunch(relaunch: &mut Relaunch, status: &mut Option<String>, restart: bool) {
    if !restart {
        relaunch.banner = None;
        return;
    }
    if let Some(reason) = relaunch.banner.take() {
        *status = Some(format!("Restart asked for: {reason}. Save, then reopen Weave."));
        relaunch.intent = Some(reason);
    }
}

/// Put the chart on the clipboard as a PNG, drawn beside the window's work.
fn copy_chart(shot: ChartShot, cx: &mut Context<WeaveWindow>) {
    let drawn = cx.background_executor().spawn(async move { shot.draw(Format::Png) });
    cx.spawn(async move |this, cx| {
        let drawn = drawn.await;
        let _ = this.update(cx, |w, cx| {
            w.status = Some(match drawn {
                Ok(png) => {
                    let image = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, png);
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&image));
                    "Copied the chart as PNG.".into()
                }
                Err(e) => format!("Could not copy the chart: {e}"),
            });
            cx.notify();
        });
    })
    .detach();
}

/// Ask for a file, and save the chart there as the kind its ending names.
fn save_chart_asking(shot: ChartShot, window: &mut Window, cx: &mut Context<WeaveWindow>) {
    use lace_widgets::dialogs::{FileDialogOptions, pick_path};
    let options = FileDialogOptions::save("Save As").name("chart.png").filter("pictures", ["png", "svg"]);
    let chosen = pick_path(options, window, cx);
    cx.spawn_in(window, async move |this, cx| {
        let Some(path) = chosen.await else { return };
        let to = path.clone();
        let saved = cx.background_executor().spawn(async move { shot.save(&to) }).await;
        let _ = this.update(cx, |w, cx| {
            w.status = Some(match saved {
                Ok(()) => format!("Saved the chart to {}.", path.display()),
                Err(e) => format!("Could not save the chart: {e}"),
            });
            cx.notify();
        });
    })
    .detach();
}

/// Ask for a theme file, and load it: what the Styles menu's Load Theme does
/// once the style has said it should ([`crate::Style::apply_command`]).
pub(crate) fn load_theme_asking(window: &mut Window, cx: &mut Context<WeaveWindow>) {
    use lace_widgets::dialogs::{FileDialogOptions, pick_path};
    let options = FileDialogOptions::open("Load Theme").accept("Load").filter("themes", ["json"]);
    let chosen = pick_path(options, window, cx);
    cx.spawn_in(window, async move |this, cx| {
        let Some(path) = chosen.await else { return };
        let _ = this.update_in(cx, |w, window, cx| {
            w.dispatch_menu_command(MenuCommand::Style(StyleCommand::LoadThemeFile(path)), window, cx);
        });
    })
    .detach();
}

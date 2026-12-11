// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! What the window does for a [`MenuCommand`]: the other side of
//! [`menu`](crate::menu)'s boundary. The menus build their rows from a
//! read-only [`MenuSnapshot`] and send typed commands; this runs them on the
//! window -- the canvas commands (one undo step each, as the Qt canvas has
//! them), the session file, the panels and layouts, the groups, the theme --
//! and hands the open menu's own moves back to [`MenuController`].
//!
//! Only [`run`], [`step`] and [`window_command`] hold the whole
//! [`WeaveWindow`]: they unpack the fields a command's own handler needs and
//! hand those over. A handler reads and writes only what it is given (the
//! canvas, the menus, the inline editors, the panels, the status line) and
//! answers with what it cannot reach from them, so nothing here borrows the
//! window it does not draw on.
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

use crate::edit_buffer::EditBuffer;
use crate::inspector_pane::InspectorPanel;
use crate::menu::{
    GraphCommand, GroupCommand, LayoutCommand, MenuCommand, MenuController, MenuSnapshot, MenuTarget,
    PanelCommand, SessionCommand, StyleCommand, TextBox,
};
use crate::{DockHost, FieldKey, SharedClient, WeaveWindow, map::MapCommand, theme, theme_file};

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
            let screen = w.screen();
            let ran = canvas_action(&mut w.canvas, &mut w.menus, &mut w.status, screen, id);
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
            let then =
                context_menu(&mut w.canvas, &mut w.menus, &w.extensions, &w.edits, &w.inspector, p, cx);
            (true, then)
        }
        // A form edit is one `param.set`, which the canvas sends.
        MenuCommand::Field { uid, name, command } => {
            let edit = field_command(
                &w.canvas,
                &w.extensions,
                &mut w.inspector,
                &mut w.status,
                (&uid, &name),
                &command,
                cx,
            );
            if let Some((uid, field, value)) = edit {
                w.edit_field(&uid, &field, value, cx);
            }
            (true, Vec::new())
        }
        MenuCommand::Graph(command) => (graph_command(&mut w.canvas, &mut w.status, command), Vec::new()),
        MenuCommand::FocusCanvas => {
            w.focus_canvas(window, cx);
            (true, Vec::new())
        }
        MenuCommand::Text { uid, name, edit } => {
            w.text_edit(&uid, &name, edit, window, cx);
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

/// Run the canvas command *id* (`weave_view::actions`): what its key, its
/// menu entry and its toolbar button do. Not `handled` for an id that is no
/// canvas command.
fn canvas_action(
    canvas: &mut CanvasView<SharedClient>,
    menus: &mut MenuController,
    status: &mut Option<String>,
    screen: Rect,
    id: &str,
) -> Ran {
    if let Some(ran) = history_action(canvas, status, id) {
        return ran;
    }
    if let Some(ran) = graph_action(canvas, status, id) {
        return ran;
    }
    view_action(canvas, menus, screen, id).unwrap_or_default()
}

/// Undo, redo and evaluate: each changes what the title shows.
fn history_action(
    canvas: &mut CanvasView<SharedClient>,
    status: &mut Option<String>,
    id: &str,
) -> Option<Ran> {
    let r = match id {
        actions::UNDO => canvas.undo().map(drop),
        actions::REDO => canvas.redo().map(drop),
        // `graph.start` reads the graph's values: the pending ones went first.
        actions::EVALUATE => canvas.evaluate().map(drop),
        _ => return None,
    };
    reported(status, r);
    Some(Ran::TITLE)
}

/// The commands that change the graph.
fn graph_action(canvas: &mut CanvasView<SharedClient>, status: &mut Option<String>, id: &str) -> Option<Ran> {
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
    reported(status, r);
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
fn view_action(
    canvas: &mut CanvasView<SharedClient>,
    menus: &mut MenuController,
    screen: Rect,
    id: &str,
) -> Option<Ran> {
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
        actions::SELECT_ALL => {
            canvas.select_all();
        }
        actions::WIRE_STYLE => {
            let next = canvas.wire_style.next();
            canvas.set_wire_style(next);
        }
        actions::GRID_TYPE => canvas.grid_type = canvas.grid_type.next(),
        actions::GRID_SNAP => canvas.grid_snap = !canvas.grid_snap,
        actions::CANCEL => {
            canvas.cancel();
            menus.dismiss();
            return Some(Ran::PLAIN);
        }
        _ => return None,
    }
    // The wire style and the grid are kept in the settings.
    Some(if matches!(id, actions::WIRE_STYLE | actions::GRID_TYPE | actions::GRID_SNAP) {
        Ran::SETTINGS
    } else {
        Ran::PLAIN
    })
}

/// Show *r* in the status line, as [`WeaveWindow::report`] does: what a
/// handler holding the canvas and the status line can make of a refusal.
fn reported<T>(status: &mut Option<String>, r: Result<T, weave_view::ViewError>) -> Option<T> {
    match r {
        Ok(v) => {
            *status = None;
            Some(v)
        }
        Err(e) => {
            *status = Some(e.to_string());
            None
        }
    }
}

// ---------------------------------------------------------------------------
// The right-click menus.

/// The menu a right-click at the canvas point *p* opens: a field's (pressed
/// on a form row), a node's (it becomes the selection unless it is in it),
/// a port's, a wire's, or the canvas's own.
fn context_menu(
    canvas: &mut CanvasView<SharedClient>,
    menus: &mut MenuController,
    extensions: &ExtensionRegistry,
    edits: &EditBuffer,
    inspector: &InspectorPanel,
    p: Point,
    cx: &mut Context<WeaveWindow>,
) -> Vec<MenuCommand> {
    let at = canvas.viewport.to_world(p);
    let target = match field_target(canvas, menus, extensions, edits, inspector, cx) {
        Some(target) => target,
        None => {
            menus.color_member = caption_member(canvas, p, at);
            hit_target(canvas, p)
        }
    };
    vec![MenuCommand::Menu(crate::menu::MenuOp::Open { target, at })]
}

/// The field menu's target, when the right button went down on a form row
/// with a field menu.
fn field_target(
    canvas: &CanvasView<SharedClient>,
    menus: &mut MenuController,
    extensions: &ExtensionRegistry,
    edits: &EditBuffer,
    inspector: &InspectorPanel,
    cx: &mut Context<WeaveWindow>,
) -> Option<MenuTarget> {
    let (node, field) = menus.right_field.take()?;
    crate::inspector_pane::menu_field(canvas, extensions, &node, &field)?;
    let can_paste = cx.read_from_clipboard().and_then(|c| c.text()).is_some_and(|t| !t.is_empty());
    let text = edits.inputs.get(&FieldKey::node(&node, &field)).map(|state| {
        let s = state.read(cx);
        let caps = s.context_menu_capabilities();
        TextBox {
            editable: caps.is_editable(),
            copyable: caps.is_copyable(),
            has_text: !s.value().is_empty(),
        }
    });
    let row = inspector.selected_path(&node, &field, cx);
    Some(MenuTarget::Field { node, field, can_paste, text, row })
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
        weave_view::Hit::Node { uid, .. } => {
            if !canvas.selection.contains(&uid) {
                canvas.selection = canvas.layout.whole_groups([uid.clone()]);
            }
            MenuTarget::Node(uid)
        }
        weave_view::Hit::Wire(wire) => MenuTarget::Wire(wire),
        // A group's frame: its members' menu (Qt's group is one node, with a
        // node's menu).
        weave_view::Hit::Group(g) => group_target(canvas, &g),
        _ => MenuTarget::Canvas,
    }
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
    canvas: &CanvasView<SharedClient>,
    extensions: &ExtensionRegistry,
    inspector: &mut InspectorPanel,
    status: &mut Option<String>,
    (uid, name): (&str, &str),
    command: &FieldCommand,
    cx: &mut Context<WeaveWindow>,
) -> Option<FieldEdit> {
    let (field, default) = crate::inspector_pane::menu_field(canvas, extensions, uid, name)?;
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
            set_access(inspector, (uid, name), &field, value, cx)
        }
        _ => {
            let clipboard = cx.read_from_clipboard().and_then(|c| c.text());
            match field_menu::apply(&field, command, default.as_ref(), clipboard.as_deref()) {
                Some(value) if value != field.value => Some((uid.to_string(), field.clone(), value)),
                None if *command == FieldCommand::PasteValue => {
                    *status = Some(format!("{name}: the clipboard holds no value for it"));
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
fn graph_command(
    canvas: &mut CanvasView<SharedClient>,
    status: &mut Option<String>,
    command: GraphCommand,
) -> bool {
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
    reported(status, r);
    true
}

// ---------------------------------------------------------------------------
// The window's own commands: the session, the panels and layouts, the groups,
// the theme and the relaunch banner.

/// The commands no narrow handler can run: each is a call on [`WeaveWindow`]
/// or on [`DockHost`] with the whole window (the session file, the dock's
/// panels and layouts, the group dialogs, the theme and its files, the
/// relaunch banner). Everything else is `false`: it was not one of these.
fn window_command(
    w: &mut WeaveWindow,
    command: MenuCommand,
    window: &mut Window,
    cx: &mut Context<WeaveWindow>,
) -> (bool, Vec<MenuCommand>) {
    let done = match command {
        MenuCommand::Session(command) => {
            match command {
                SessionCommand::New => w.new_session_asking(window, cx),
                SessionCommand::Open => w.open_asking(window, cx),
                SessionCommand::Save => w.save_then(None, window, cx),
                SessionCommand::SaveAs => w.save_as_then(None, window, cx),
                SessionCommand::OpenPath(path) => w.open_path_asking(path, window, cx),
            }
            true
        }
        MenuCommand::Panel(command) => {
            match command {
                PanelCommand::AddInspector => {
                    DockHost::add_inspector(&mut w.panels, cx);
                }
                PanelCommand::Toggle(key) => {
                    let hidden = w.panels.get(&key).is_some_and(|p| p.hidden);
                    w.panels.set_hidden(&key, !hidden);
                }
                PanelCommand::ToggleExt(id) => w.docks.toggle_ext_panel(&w.extensions, &id, cx),
                PanelCommand::ShowAll => {
                    w.panels.show_all();
                    DockHost::show_all_ext_panels(&mut w.docks);
                }
                PanelCommand::HideAll => {
                    w.panels.hide_all();
                    DockHost::hide_all_ext_panels(&mut w.docks);
                }
                PanelCommand::CloseAll => {
                    w.panels.close_all();
                    DockHost::hide_all_ext_panels(&mut w.docks);
                }
                PanelCommand::Mirror(target) => {
                    DockHost::mirror_node(&w.canvas, &mut w.panels, &target, cx);
                }
                PanelCommand::CloseMirror(target) => {
                    DockHost::close_panel(&mut w.panels, &weave_view::panels::mirror_key(&target), cx)
                }
            }
            true
        }
        MenuCommand::Layout(command) => {
            match command {
                LayoutCommand::Apply(i) => {
                    if w.docks.apply_layout_at(&w.canvas, &mut w.panels, i, cx) {
                        DockHost::apply_pending_layout(w, cx);
                    }
                }
                LayoutCommand::Add => {
                    w.docks.add_layout(&mut w.panels, &mut w.file, cx);
                }
                LayoutCommand::Replace => w.docks.replace_layout(&mut w.panels, &mut w.file, cx),
                LayoutCommand::Manage => DockHost::manage_layouts(&w.panels, &mut w.inspector, window, cx),
            }
            true
        }
        MenuCommand::Group(command) => {
            let r = match command {
                GroupCommand::Configure(group) => {
                    w.group_dialog_action(crate::group_dialog::GroupDialogAction::Open(group), window, cx);
                    return (true, Vec::new());
                }
                GroupCommand::ToggleMinimized(group) => w.canvas.toggle_group_minimized(&group).map(drop),
                GroupCommand::Color { member: Some(m), color } => w.canvas.set_node_color(&m, color),
                GroupCommand::Color { member: None, color } => w.canvas.set_color(color),
            };
            w.report(r);
            true
        }
        MenuCommand::Style(command) => match command {
            StyleCommand::Theme(name) => {
                if w.set_theme(&name, cx) {
                    w.minimap_command(MapCommand::SaveSettings);
                }
                true
            }
            StyleCommand::LoadThemeAsking => {
                load_theme_asking(window, cx);
                true
            }
            // See [`theme_file`]: draw in it and keep it for later sessions;
            // `false`, and why in the status line, if it would not load.
            StyleCommand::LoadThemeFile(path) => match theme_file::load(&path) {
                Ok(theme) => {
                    let name = theme.name.clone();
                    w.style.file_themes.retain(|t| t.name != name);
                    w.style.file_themes.push(theme);
                    if !w.style.theme_files.iter().any(|p| p == &path) {
                        w.style.theme_files.push(path.clone());
                    }
                    w.set_theme(&name, cx);
                    w.minimap_command(MapCommand::SaveSettings);
                    true
                }
                Err(e) => {
                    w.status = Some(e);
                    false
                }
            },
            StyleCommand::Grid(g) => {
                w.canvas.grid_type = g;
                w.minimap_command(MapCommand::SaveSettings);
                true
            }
            StyleCommand::PanelAccent => {
                w.style.panel_accent = !w.style.panel_accent;
                w.minimap_command(MapCommand::SaveSettings);
                true
            }
            StyleCommand::Wires(style) => {
                w.canvas.set_wire_style(style);
                w.minimap_command(MapCommand::SaveSettings);
                true
            }
            StyleCommand::FontScale(scale) => {
                w.set_font_scale(scale, cx);
                true
            }
            StyleCommand::NextPalette => {
                let names = theme::BASIC_NAMES;
                let i =
                    names.iter().position(|n| *n == w.style.theme.lace).map_or(0, |i| (i + 1) % names.len());
                let name = if w.style.theme.neo { format!("{}_neo", names[i]) } else { names[i].to_string() };
                w.set_theme(&name, cx);
                true
            }
            StyleCommand::ToggleGeometry => {
                let name = if w.style.theme.neo {
                    w.style.theme.lace.clone()
                } else {
                    format!("{}_neo", w.style.theme.lace)
                };
                w.set_theme(&name, cx);
                true
            }
        },
        MenuCommand::Relaunch { restart } => {
            if restart {
                w.accept_relaunch()
            } else {
                w.dismiss_relaunch_banner()
            }
            true
        }
        _ => false,
    };
    (done, Vec::new())
}

/// Ask for a theme file, and load it.
fn load_theme_asking(window: &mut Window, cx: &mut Context<WeaveWindow>) {
    let paths = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Load Theme".into()),
    });
    cx.spawn_in(window, async move |this, cx| {
        let Ok(Ok(Some(paths))) = paths.await else { return };
        let Some(path) = paths.into_iter().next() else { return };
        let _ = this.update_in(cx, |w, window, cx| {
            w.dispatch_menu_command(MenuCommand::Style(StyleCommand::LoadThemeFile(path)), window, cx);
        });
    })
    .detach();
}

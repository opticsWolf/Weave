// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! What the window does for a [`MenuCommand`]: the other side of
//! [`menu`](crate::menu)'s boundary. The menus build their rows from a
//! read-only [`MenuSnapshot`] and send typed commands; this runs them on the
//! window -- the canvas commands (one undo step each, as the Qt canvas has
//! them), the session file, the panels and layouts, the groups, the theme --
//! and hands the open menu's own moves back to [`MenuController`].
//!
//! [`WeaveWindow::dispatch_menu_command`] is the only way in, and it commits
//! what an editor still holds once before it gets here; nothing here
//! flushes again.

use std::collections::VecDeque;

use gpui_kit::{Context, Window};
use weave_view::field_menu::{self, FieldCommand};
use weave_view::form::{Field, Widget};
use weave_view::{Point, actions};

use crate::menu::{
    GraphCommand, GroupCommand, LayoutCommand, MenuCommand, MenuSnapshot, MenuTarget, PanelCommand,
    SessionCommand, StyleCommand, TextBox,
};
use crate::{DockHost, FieldKey, WeaveWindow, map::MapCommand, theme, theme_file};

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
    let ok = match command {
        MenuCommand::Menu(op) => {
            // The controller is set aside while it reads the window.
            let mut menus = std::mem::take(&mut w.menus);
            let then = menus.handle(op, &MenuSnapshot::of(w), window, cx);
            w.menus = menus;
            return (true, then);
        }
        MenuCommand::Action(id) => run_action(w, id, cx),
        MenuCommand::ContextMenu(p) => return (true, context_menu(w, p, cx)),
        MenuCommand::FocusCanvas => {
            w.focus_canvas(window, cx);
            true
        }
        MenuCommand::Field { uid, name, command } => {
            field_command(w, &uid, &name, &command, cx);
            true
        }
        MenuCommand::Text { uid, name, edit } => {
            w.text_edit(&uid, &name, edit, window, cx);
            true
        }
        MenuCommand::Session(c) => session(w, c, window, cx),
        MenuCommand::Panel(c) => panel(w, c, cx),
        MenuCommand::Layout(c) => layout(w, c, window, cx),
        MenuCommand::Group(c) => group(w, c, window, cx),
        MenuCommand::Style(c) => style(w, c, window, cx),
        MenuCommand::Graph(c) => graph(w, c),
        MenuCommand::Relaunch { restart } => {
            if restart {
                w.accept_relaunch()
            } else {
                w.dismiss_relaunch_banner()
            }
            true
        }
    };
    (ok, Vec::new())
}

// ---------------------------------------------------------------------------
// The canvas commands.

/// Run the canvas command *id* (`weave_view::actions`): what its key, its
/// menu entry and its toolbar button do. `false` for an unknown id.
pub(crate) fn run_action(w: &mut WeaveWindow, id: &str, cx: &mut Context<WeaveWindow>) -> bool {
    if history_action(w, id, cx) || graph_action(w, id) || view_action(w, id) {
        return true;
    }
    match actions::LAYOUTS.iter().position(|l| *l == id) {
        Some(i) => DockHost::apply_layout_at(w, i, cx),
        None => false,
    }
}

/// Undo, redo and evaluate: each changes what the title shows.
fn history_action(w: &mut WeaveWindow, id: &str, cx: &mut Context<WeaveWindow>) -> bool {
    let r = match id {
        actions::UNDO => w.canvas.undo().map(drop),
        actions::REDO => w.canvas.redo().map(drop),
        // `graph.start` reads the graph's values: the pending ones went first.
        actions::EVALUATE => w.canvas.evaluate().map(drop),
        _ => return false,
    };
    w.report(r);
    w.refresh_title(cx);
    true
}

/// The commands that change the graph.
fn graph_action(w: &mut WeaveWindow, id: &str) -> bool {
    let c = &mut w.canvas;
    let r = match id {
        actions::COPY => c.copy().map(drop),
        actions::PASTE => {
            let at = paste_point(w);
            w.canvas.paste(at).map(drop)
        }
        actions::DELETE => c.remove_selected().map(drop),
        actions::RUN => c.run_selected().map(drop),
        actions::DUPLICATE => c.duplicate().map(drop),
        actions::GROUP => c.group_selected().map(drop),
        actions::UNGROUP => c.ungroup_selected().map(drop),
        actions::ARRANGE => c.arrange().map(drop),
        _ => return false,
    };
    w.report(r);
    true
}

/// Where Paste puts the copy: beside the selection's place (or the view's
/// corner).
fn paste_point(w: &WeaveWindow) -> Point {
    let c = &w.canvas;
    c.selection
        .iter()
        .filter_map(|u| c.graph.nodes.get(u))
        .map(|n| Point::new(n.pos.0 + 40.0, n.pos.1 + 40.0))
        .next()
        .unwrap_or_else(|| c.viewport.to_world(Point::new(40.0, 40.0)))
}

/// The commands that change the view, not the graph.
fn view_action(w: &mut WeaveWindow, id: &str) -> bool {
    let screen = w.screen();
    let c = &mut w.canvas;
    match id {
        actions::FIT => {
            c.fit(screen);
        }
        actions::RESET_ZOOM => {
            c.reset_zoom(screen);
        }
        actions::FOCUS => {
            c.focus_selection(screen);
        }
        actions::SELECT_ALL => {
            c.select_all();
        }
        actions::WIRE_STYLE => {
            let next = c.wire_style.next();
            c.set_wire_style(next);
        }
        actions::GRID_TYPE => c.grid_type = c.grid_type.next(),
        actions::GRID_SNAP => c.grid_snap = !c.grid_snap,
        actions::CANCEL => {
            c.cancel();
            w.menus.dismiss();
            return true;
        }
        _ => return false,
    }
    if matches!(id, actions::WIRE_STYLE | actions::GRID_TYPE | actions::GRID_SNAP) {
        w.minimap_command(MapCommand::SaveSettings);
    }
    true
}

// ---------------------------------------------------------------------------
// The right-click menus.

/// The menu a right-click at the canvas point *p* opens: a field's (pressed
/// on a form row), a node's (it becomes the selection unless it is in it),
/// a port's, a wire's, or the canvas's own.
fn context_menu(w: &mut WeaveWindow, p: Point, cx: &mut Context<WeaveWindow>) -> Vec<MenuCommand> {
    let at = w.canvas.viewport.to_world(p);
    let target = match field_target(w, cx) {
        Some(target) => target,
        None => {
            w.menus.color_member = caption_member(w, p, at);
            hit_target(w, p)
        }
    };
    vec![MenuCommand::Menu(crate::menu::MenuOp::Open { target, at })]
}

/// The field menu's target, when the right button went down on a form row
/// with a field menu.
fn field_target(w: &mut WeaveWindow, cx: &mut Context<WeaveWindow>) -> Option<MenuTarget> {
    let (node, field) = w.menus.right_field.take()?;
    crate::inspector_pane::menu_field(&w.canvas, &w.extensions, &node, &field)?;
    let can_paste = cx.read_from_clipboard().and_then(|c| c.text()).is_some_and(|t| !t.is_empty());
    let text = w.edits.inputs.get(&FieldKey::node(&node, &field)).map(|state| {
        let s = state.read(cx);
        let caps = s.context_menu_capabilities();
        TextBox {
            editable: caps.is_editable(),
            copyable: caps.is_copyable(),
            has_text: !s.value().is_empty(),
        }
    });
    let row = w.inspector.selected_path(&node, &field, cx);
    Some(MenuTarget::Field { node, field, can_paste, text, row })
}

/// On a group member with its caption showing (not on the group's own
/// header): the member whose caption Set Header Color colours.
fn caption_member(w: &WeaveWindow, p: Point, at: Point) -> Option<String> {
    match w.canvas.hit(p) {
        weave_view::Hit::Node { uid, .. } => w
            .canvas
            .layout
            .group_of(&uid)
            .filter(|g| g.spec.captions && !g.minimized && !g.header.contains(at))
            .map(|_| uid),
        _ => None,
    }
}

/// What is under the canvas point *p*, as a menu target; a node not in the
/// selection becomes it.
fn hit_target(w: &mut WeaveWindow, p: Point) -> MenuTarget {
    match w.canvas.hit(p) {
        weave_view::Hit::Port { node, name, output } => MenuTarget::Port { node, port: name, output },
        weave_view::Hit::Node { uid, .. } => {
            if !w.canvas.selection.contains(&uid) {
                w.canvas.selection = w.canvas.layout.whole_groups([uid.clone()]);
            }
            MenuTarget::Node(uid)
        }
        weave_view::Hit::Wire(wire) => MenuTarget::Wire(wire),
        // A group's frame: its members' menu (Qt's group is one node, with a
        // node's menu).
        weave_view::Hit::Group(g) => group_target(w, &g),
        _ => MenuTarget::Canvas,
    }
}

/// Group *g*'s members become the selection, and the menu is its first's.
fn group_target(w: &mut WeaveWindow, g: &str) -> MenuTarget {
    let members: Vec<String> = w
        .canvas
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
            w.canvas.selection = members.into_iter().collect();
            MenuTarget::Node(first)
        }
        None => MenuTarget::Canvas,
    }
}

/// Run a field menu entry on (*uid*, *name*): an edit (one `param.set`), or
/// the clipboard.
fn field_command(
    w: &mut WeaveWindow,
    uid: &str,
    name: &str,
    command: &FieldCommand,
    cx: &mut Context<WeaveWindow>,
) {
    let Some((field, default)) = crate::inspector_pane::menu_field(&w.canvas, &w.extensions, uid, name)
    else {
        return;
    };
    match command {
        FieldCommand::CopyValue => {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(field_menu::copy_text(&field)));
        }
        FieldCommand::CopyPath(path) => {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(path.clone()));
        }
        FieldCommand::SetAccess { .. } if matches!(field.widget, Widget::PermissionTree { .. }) => {
            let Some(value) = field_menu::apply(&field, command, default.as_ref(), None) else { return };
            set_access(w, (uid, name), &field, value, cx);
        }
        _ => {
            let clipboard = cx.read_from_clipboard().and_then(|c| c.text());
            match field_menu::apply(&field, command, default.as_ref(), clipboard.as_deref()) {
                Some(value) if value != field.value => w.edit_field(uid, &field, value, cx),
                None if *command == FieldCommand::PasteValue => {
                    w.status = Some(format!("{name}: the clipboard holds no value for it"));
                }
                _ => {}
            }
        }
    }
}

/// A permission tree's new *value*: repainted in place, as a click is, so
/// the opened folders stay open; then committed like one.
fn set_access(
    w: &mut WeaveWindow,
    (uid, name): (&str, &str),
    field: &Field,
    value: serde_json::Value,
    cx: &mut Context<WeaveWindow>,
) {
    let Widget::PermissionTree { scope } = &field.widget else { return };
    let ceiling = scope.ceiling.clone();
    let slots: Vec<_> = w.inspector.item_views.keys().filter(|k| k.is_field(uid, name)).cloned().collect();
    for slot in &slots {
        let Some(held) = w.inspector.item_views.get_mut(slot) else { continue };
        let (values, live, model) = (held.values.clone(), held.live, held.model.clone());
        held.shown = value.clone();
        model.update(cx, |m, cx| {
            crate::paint_permissions(m, &values, &value, ceiling.as_ref(), live);
            cx.notify();
        });
    }
    if value != field.value {
        w.edit_field(uid, field, value, cx);
    }
}

// ---------------------------------------------------------------------------
// The session, the panels, the layouts and the groups.

fn session(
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

fn panel(w: &mut WeaveWindow, command: PanelCommand, cx: &mut Context<WeaveWindow>) -> bool {
    match command {
        PanelCommand::AddInspector => {
            DockHost::add_inspector(w, cx);
        }
        PanelCommand::Toggle(key) => {
            let hidden = w.panels.get(&key).is_some_and(|p| p.hidden);
            w.panels.set_hidden(&key, !hidden);
        }
        PanelCommand::ToggleExt(id) => DockHost::toggle_ext_panel(w, &id, cx),
        PanelCommand::ShowAll => {
            w.panels.show_all();
            DockHost::show_all_ext_panels(w);
        }
        PanelCommand::HideAll => {
            w.panels.hide_all();
            DockHost::hide_all_ext_panels(w);
        }
        PanelCommand::CloseAll => {
            w.panels.close_all();
            DockHost::hide_all_ext_panels(w);
        }
        PanelCommand::Mirror(target) => {
            DockHost::mirror_node(w, &target, cx);
        }
        PanelCommand::CloseMirror(target) => {
            DockHost::close_panel(w, &weave_view::panels::mirror_key(&target), cx)
        }
    }
    true
}

fn layout(
    w: &mut WeaveWindow,
    command: LayoutCommand,
    window: &mut Window,
    cx: &mut Context<WeaveWindow>,
) -> bool {
    match command {
        LayoutCommand::Apply(i) => {
            DockHost::apply_layout_at(w, i, cx);
        }
        LayoutCommand::Add => {
            DockHost::add_layout(w, cx);
        }
        LayoutCommand::Replace => DockHost::replace_layout(w, cx),
        LayoutCommand::Manage => DockHost::manage_layouts(w, window, cx),
    }
    true
}

fn group(
    w: &mut WeaveWindow,
    command: GroupCommand,
    window: &mut Window,
    cx: &mut Context<WeaveWindow>,
) -> bool {
    let r = match command {
        GroupCommand::Configure(group) => {
            w.group_dialog_action(crate::group_dialog::GroupDialogAction::Open(group), window, cx);
            return true;
        }
        GroupCommand::ToggleMinimized(group) => w.canvas.toggle_group_minimized(&group).map(drop),
        GroupCommand::Color { member: Some(m), color } => w.canvas.set_node_color(&m, color),
        GroupCommand::Color { member: None, color } => w.canvas.set_color(color),
    };
    w.report(r);
    true
}

fn graph(w: &mut WeaveWindow, command: GraphCommand) -> bool {
    let c = &mut w.canvas;
    let r = match command {
        GraphCommand::Place { kind, at } => c.add_node(&kind, at).map(drop),
        GraphCommand::PlaceConnected { kind, port, at, from: (node, from, output) } => {
            c.place_connected(&kind, at, (&node, &from, output), &port).map(drop)
        }
        GraphCommand::Disconnect { node, port, output } => c.disconnect_port(&node, &port, output).map(drop),
        GraphCommand::DeleteWire(wire) => c.remove_wire(&wire),
    };
    w.report(r);
    true
}

// ---------------------------------------------------------------------------
// The theme and the other styles.

fn style(
    w: &mut WeaveWindow,
    command: StyleCommand,
    window: &mut Window,
    cx: &mut Context<WeaveWindow>,
) -> bool {
    match command {
        StyleCommand::Theme(name) => {
            if w.set_theme(&name, cx) {
                w.minimap_command(MapCommand::SaveSettings);
            }
        }
        StyleCommand::LoadThemeAsking => load_theme_asking(window, cx),
        StyleCommand::LoadThemeFile(path) => return load_theme_file(w, &path, cx),
        StyleCommand::Grid(g) => {
            w.canvas.grid_type = g;
            w.minimap_command(MapCommand::SaveSettings);
        }
        StyleCommand::PanelAccent => {
            w.style.panel_accent = !w.style.panel_accent;
            w.minimap_command(MapCommand::SaveSettings);
        }
        StyleCommand::Wires(style) => {
            w.canvas.set_wire_style(style);
            w.minimap_command(MapCommand::SaveSettings);
        }
        StyleCommand::FontScale(scale) => w.set_font_scale(scale, cx),
        StyleCommand::NextPalette => {
            let names = theme::BASIC_NAMES;
            let i = names.iter().position(|n| *n == w.style.theme.lace).map_or(0, |i| (i + 1) % names.len());
            let name = if w.style.theme.neo { format!("{}_neo", names[i]) } else { names[i].to_string() };
            w.set_theme(&name, cx);
        }
        StyleCommand::ToggleGeometry => {
            let name = if w.style.theme.neo {
                w.style.theme.lace.clone()
            } else {
                format!("{}_neo", w.style.theme.lace)
            };
            w.set_theme(&name, cx);
        }
    }
    true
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

/// Load the theme file at *path* (see [`theme_file`]), draw in it and keep
/// it for later sessions; `false`, and why in the status line, if it would
/// not load.
fn load_theme_file(w: &mut WeaveWindow, path: &std::path::Path, cx: &mut Context<WeaveWindow>) -> bool {
    let theme = match theme_file::load(path) {
        Ok(theme) => theme,
        Err(e) => {
            w.status = Some(e);
            return false;
        }
    };
    let name = theme.name.clone();
    w.style.file_themes.retain(|t| t.name != name);
    w.style.file_themes.push(theme);
    if !w.style.theme_files.iter().any(|p| p == path) {
        w.style.theme_files.push(path.to_path_buf());
    }
    w.set_theme(&name, cx);
    w.minimap_command(MapCommand::SaveSettings);
    true
}

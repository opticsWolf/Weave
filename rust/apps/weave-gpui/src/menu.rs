// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The canvas's menus, as the Qt canvas has them: a right-click on the
//! empty canvas (its commands, and a search over every kind), on a node or
//! the selection (duplicate, delete, group, ...), on a port (disconnect it,
//! add a node that takes it) or on a wire (delete it), and the menu a wire
//! let go over nothing opens (the kinds that take it, searchable). Their
//! entries run `weave_view::actions` commands or `CanvasView` calls, each
//! one undo step. Up, Down and Enter pick an entry; Esc closes the menu.

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::ActiveTheme as _;
use lace_widgets::controls::LineEdit;
use gpui_kit::{
    div, prelude::*, px, AnyElement, Context, MouseButton, SharedString, Window,
};
use weave_view::field_menu::{self, FieldCommand};
use weave_view::grid::GridType;
use weave_view::{actions, graph::WireView, Point, WireStyle};

use crate::{sel, WeaveWindow};

/// The key context of an open menu (and of its search field).
pub const MENU_CONTEXT: &str = "WeaveMenu";

gpui_kit::actions!(weave_menu, [MenuUp, MenuDown, MenuEnter, MenuClose]);

/// Bind Up, Down, Enter and Esc in an open menu, its search field included
/// (over the field's own bindings for them).
pub fn bind_menu_keys(cx: &mut gpui_kit::App) {
    let mut bindings = Vec::new();
    for context in [MENU_CONTEXT, "WeaveMenu > Input"] {
        bindings.push(gpui_kit::KeyBinding::new("up", MenuUp, Some(context)));
        bindings.push(gpui_kit::KeyBinding::new("down", MenuDown, Some(context)));
        bindings.push(gpui_kit::KeyBinding::new("enter", MenuEnter, Some(context)));
        bindings.push(gpui_kit::KeyBinding::new("escape", MenuClose, Some(context)));
    }
    cx.bind_keys(bindings);
}

/// What a menu was opened on.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuTarget {
    /// The empty canvas: its commands, and a search over every kind.
    Canvas,
    /// A node, and the selection it is in.
    Node(String),
    /// A port.
    Port { node: String, port: String, output: bool },
    /// A wire.
    Wire(WireView),
    /// A wire let go over nothing: the kinds that take it (the catalog).
    Drop { node: String, port: String, output: bool },
    /// The canvas's view options: grid, wire style, grid snapping.
    View,
    /// The themes, and loading a theme file.
    Themes,
    /// The header colours for the selection.
    Colors,
    /// The dock panels: add an inspector, show, hide, close.
    Panels,
    /// The session layouts: apply, add, replace, manage.
    Layouts,
    /// The session file: New, Save, Save As, Recent Files, Open.
    File,
    /// A form field (`weave_view::field_menu`); *can_paste*: the clipboard
    /// held text when it opened; *text*: its text box, if it has one;
    /// *row*: a permission tree's selected path, if any.
    Field { node: String, field: String, can_paste: bool, text: Option<TextBox>, row: Option<String> },
}

/// What a field's text box allowed when its menu opened.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextBox {
    /// Its text can change (Cut, Paste).
    pub editable: bool,
    /// Text is selected and may be copied (Cut, Copy).
    pub copyable: bool,
    /// It holds text (Select All).
    pub has_text: bool,
}

/// A text box's own edits, sent to it as the kit's actions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TextEdit {
    Cut,
    Copy,
    Paste,
    SelectAll,
}

/// What a menu entry does.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuItem {
    /// A canvas command (`weave_view::actions`).
    Action(&'static str),
    /// Place a node of this kind where the menu opened.
    Place(String),
    /// Place a node of this kind wired, through its port, to the dropped wire.
    PlaceConnected { kind: String, port: String },
    /// Remove the target port's wires.
    Disconnect,
    /// Remove the target wire.
    DeleteWire,
    /// Open the kinds that take the target port.
    AddFor,
    /// Open the view options.
    View,
    /// Draw this grid.
    Grid(GridType),
    /// Draw wires this way.
    Wires(WireStyle),
    /// Open the themes.
    Themes,
    /// Draw in this theme.
    Theme(String),
    /// Ask for a theme file and load it.
    LoadTheme,
    /// Open the header colours.
    Colors,
    /// Open the target node's group's Configure Group dialog.
    ConfigureGroup,
    /// Give the selection this header colour (`None`: the theme's own).
    Color(Option<i64>),
    /// Open the panels.
    Panels,
    /// Open the layouts.
    Layouts,
    /// A new inspector, following the selection.
    AddInspector,
    /// Show panel *key* if hidden, else hide it.
    TogglePanel(String),
    ShowAllPanels,
    HideAllPanels,
    CloseAllPanels,
    /// The target node's own panel (shown, or made).
    Mirror,
    /// Close the target node's panel.
    CloseMirror,
    /// Apply the Nth layout.
    ApplyLayout(usize),
    /// Keep the panels as a new layout.
    AddLayout,
    /// Keep the panels over the active layout.
    ReplaceLayout,
    /// Rename, reorder, duplicate or remove layouts.
    ManageLayouts,
    /// Open the File menu.
    File,
    /// A new, empty session.
    NewSession,
    /// Ask for a session file and open it.
    OpenSession,
    /// Save to the file (Save As without one).
    SaveSession,
    /// Ask where to save, and save there.
    SaveSessionAs,
    /// Open the Nth recent file.
    OpenRecent(usize),
    /// A field menu entry, on the target field.
    Field(FieldCommand),
    /// An edit of the target field's text box.
    Text(TextEdit),
    /// An entry that cannot run now: shown greyed out, not chosen by a
    /// click, Enter, or Up and Down.
    Disabled(Box<MenuItem>),
}

impl MenuItem {
    /// *self*, or greyed out unless *enabled*.
    pub fn enabled_if(self, enabled: bool) -> MenuItem {
        if enabled {
            self
        } else {
            MenuItem::Disabled(Box::new(self))
        }
    }

    pub fn is_enabled(&self) -> bool {
        !matches!(self, MenuItem::Disabled(_))
    }
}

/// An open menu.
#[derive(Clone, Debug, PartialEq)]
pub struct CanvasMenu {
    pub target: MenuTarget,
    /// Where it opened (world).
    pub at: Point,
    /// What its search field holds.
    pub query: String,
    /// The entry Enter picks.
    pub highlight: usize,
}

impl CanvasMenu {
    pub fn new(target: MenuTarget, at: Point) -> Self {
        CanvasMenu { target, at, query: String::new(), highlight: 0 }
    }

    /// Whether it has a search field.
    pub fn searchable(&self) -> bool {
        matches!(self.target, MenuTarget::Canvas | MenuTarget::Drop { .. })
    }

    /// Its debug selector: `catalog` for a dropped wire's, else `menu`.
    fn selector(&self) -> &'static str {
        if matches!(self.target, MenuTarget::Drop { .. }) {
            "catalog"
        } else {
            "menu"
        }
    }
}

/// The room (pixels) a menu needs right of and below where it opens.
const MENU_ROOM: (f64, f64) = (260.0, 380.0);

/// How many search results a menu lists.
const RESULTS: usize = 40;

/// The canvas commands the empty canvas's menu offers, in order.
const CANVAS_COMMANDS: [&str; 9] = [
    actions::PASTE,
    actions::SELECT_ALL,
    actions::UNDO,
    actions::REDO,
    actions::FIT,
    actions::RESET_ZOOM,
    actions::ARRANGE,
    actions::WIRE_STYLE,
    actions::EVALUATE,
];

/// A key in GPUI notation as a menu shows it: `secondary-shift-z` is
/// "Ctrl+Shift+Z" (Cmd on macOS).
pub fn key_hint(key: &str) -> String {
    key.split('-')
        .map(|part| match part {
            "secondary" if cfg!(target_os = "macos") => "Cmd".to_string(),
            "secondary" | "ctrl" => "Ctrl".to_string(),
            "shift" => "Shift".to_string(),
            "alt" => "Alt".to_string(),
            "escape" => "Esc".to_string(),
            "delete" => "Del".to_string(),
            "home" => "Home".to_string(),
            p if p.len() == 1 => p.to_uppercase(),
            p => p.to_uppercase(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

impl WeaveWindow {
    /// The entries of *menu*: `(label, key hint, item, selector)`.
    pub fn menu_items(&self, menu: &CanvasMenu) -> Vec<(String, String, MenuItem, String)> {
        let c = &self.canvas;
        let command = |id: &'static str, count: usize| {
            let hint = actions::action(id).and_then(|a| a.keys.first()).map(|k| key_hint(k)).unwrap_or_default();
            // Paste with nothing copied is greyed out, as in Qt.
            let item = MenuItem::Action(id).enabled_if(id != actions::PASTE || c.copied.is_some());
            (actions::label_for(id, count), hint, item, format!("menu:{id}"))
        };
        let label = |kind: &str| weave_view::kind_label(kind, c.kinds.get(kind));
        match &menu.target {
            MenuTarget::Canvas if menu.query.trim().is_empty() => {
                let mut out: Vec<_> = CANVAS_COMMANDS.iter().map(|id| command(id, 0)).collect();
                out.push(("View".to_string(), "▸".to_string(), MenuItem::View, "menu:view".into()));
                out.push(("Themes".to_string(), "▸".to_string(), MenuItem::Themes, "menu:themes".into()));
                out.push(("Panels".to_string(), "▸".to_string(), MenuItem::Panels, "menu:panels".into()));
                out.push(("Layouts".to_string(), "▸".to_string(), MenuItem::Layouts, "menu:layouts".into()));
                out.push(("File".to_string(), "▸".to_string(), MenuItem::File, "menu:file".into()));
                out
            }
            MenuTarget::Panels => {
                let mut out = vec![("Add Inspector".to_string(), String::new(), MenuItem::AddInspector, "menu:add-inspector".into())];
                // Qt's View menu: each panel, ticked while it is shown.
                out.extend(self.panels.panels.iter().map(|p| {
                    let text = format!("{} {}", if p.hidden { "☐" } else { "☑" }, p.title);
                    (text, String::new(), MenuItem::TogglePanel(p.key.clone()), format!("menu:panel:{}", p.key))
                }));
                if !self.panels.panels.is_empty() {
                    out.extend([
                        ("Show All Panels".to_string(), String::new(), MenuItem::ShowAllPanels, "menu:show-panels".into()),
                        ("Hide All Panels".to_string(), String::new(), MenuItem::HideAllPanels, "menu:hide-panels".into()),
                        ("Close All Panels".to_string(), String::new(), MenuItem::CloseAllPanels, "menu:close-panels".into()),
                    ]);
                }
                out
            }
            MenuTarget::Layouts => {
                let active = self.panels.active.as_deref();
                let mut out: Vec<_> = self
                    .panels
                    .layouts
                    .iter()
                    .enumerate()
                    .map(|(i, l)| {
                        let text = format!("{} {}", if active == Some(l.name.as_str()) { "●" } else { "○" }, l.name);
                        let hint = key_hint(actions::action(actions::LAYOUTS[i]).map_or("", |a| a.keys[0]));
                        (text, hint, MenuItem::ApplyLayout(i), format!("menu:layout:{i}"))
                    })
                    .collect();
                if self.panels.can_add_layout() {
                    out.push(("Add Layout".to_string(), String::new(), MenuItem::AddLayout, "menu:add-layout".into()));
                }
                if let Some(name) = active {
                    out.push((format!("Replace “{name}”"), String::new(), MenuItem::ReplaceLayout, "menu:replace-layout".into()));
                }
                out.push(("Manage Layouts…".to_string(), String::new(), MenuItem::ManageLayouts, "menu:manage-layouts".into()));
                out
            }
            MenuTarget::Themes => {
                // Lace's sections: the Basics, the Neos, then files.
                let current = &self.theme.name;
                let mut out: Vec<_> = self
                    .theme_names()
                    .into_iter()
                    .map(|n| {
                        let pretty = n.replace('_', " ");
                        let pretty: String = pretty
                            .split(' ')
                            .map(|w| {
                                let mut c = w.chars();
                                c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
                            })
                            .collect::<Vec<_>>()
                            .join(" ");
                        let section = if self.file_themes.iter().any(|t| t.name == n) {
                            "file"
                        } else if n.ends_with("_neo") {
                            "Neo"
                        } else {
                            "Basic"
                        };
                        let text = format!("{} {pretty}", if *current == n { "●" } else { "○" });
                        (text, section.to_string(), MenuItem::Theme(n.clone()), format!("menu:theme:{n}"))
                    })
                    .collect();
                out.push(("Load Theme File…".to_string(), String::new(), MenuItem::LoadTheme, "menu:load-theme".into()));
                out
            }
            MenuTarget::Colors => {
                let mut out =
                    vec![("Theme Default".to_string(), String::new(), MenuItem::Color(None), "menu:color:default".into())];
                out.extend((0..self.theme.headers.len()).map(|i| {
                    (format!("Color {}", i + 1), String::new(), MenuItem::Color(Some(i as i64)), format!("menu:color:{i}"))
                }));
                out
            }
            MenuTarget::View => {
                // Radio entries, as Qt's Grid and Trace Style submenus.
                let mark = |on: bool, text: &str| format!("{} {text}", if on { "●" } else { "○" });
                let mut out: Vec<_> = GridType::ALL
                    .into_iter()
                    .map(|g| {
                        let text = mark(c.grid_type == g, g.label());
                        (text, String::new(), MenuItem::Grid(g), format!("menu:grid:{}", g.name()))
                    })
                    .collect();
                out.extend(WireStyle::ALL.into_iter().map(|w| {
                    let text = mark(c.wire_style == w, &format!("{} Wires", w.label()));
                    (text, String::new(), MenuItem::Wires(w), format!("menu:wires:{}", w.name()))
                }));
                let snap = format!("{} Snap to Grid", if c.grid_snap { "☑" } else { "☐" });
                out.push((snap, String::new(), MenuItem::Action(actions::GRID_SNAP), format!("menu:{}", actions::GRID_SNAP)));
                out.push(command(actions::FOCUS, 0));
                out
            }
            MenuTarget::Canvas => c
                .search_kinds(&menu.query)
                .into_iter()
                .take(RESULTS)
                .map(|k| {
                    let place = weave_view::search::category(c.kinds.get(&k));
                    (label(&k), place, MenuItem::Place(k.clone()), format!("menu:place:{k}"))
                })
                .collect(),
            MenuTarget::Node(uid) => {
                let count = c.selection.len().max(1);
                let grouped = c.graph.groups.iter().any(|g| {
                    g["members"].as_array().is_some_and(|m| {
                        m.iter().any(|u| u.as_str().is_some_and(|u| c.selection.contains(u) || u == uid))
                    })
                });
                let mut out =
                    vec![command(actions::RUN, count), command(actions::DUPLICATE, count), command(actions::COPY, count)];
                if count >= 2 {
                    out.push(command(actions::GROUP, count));
                }
                if grouped {
                    out.push(command(actions::UNGROUP, count));
                }
                if c.group_of(uid).is_some() {
                    out.push(("Configure Group…".to_string(), String::new(), MenuItem::ConfigureGroup, "menu:configure-group".into()));
                }
                out.push(("Set Header Color".to_string(), "▸".to_string(), MenuItem::Colors, "menu:colors".into()));
                // Qt's "Mirror in Panel": the node's own panel.
                if c.selection.len() <= 1 {
                    if self.panels.has_mirror(uid) {
                        out.push(("Show Node Panel".to_string(), String::new(), MenuItem::Mirror, "menu:mirror".into()));
                        out.push(("Close Node Panel".to_string(), String::new(), MenuItem::CloseMirror, "menu:close-mirror".into()));
                    } else {
                        out.push(("Mirror in Panel".to_string(), String::new(), MenuItem::Mirror, "menu:mirror".into()));
                    }
                }
                out.extend([command(actions::DELETE, count), command(actions::UNDO, 0), command(actions::REDO, 0)]);
                out
            }
            MenuTarget::Port { node, port, output } => {
                let connected = c.graph.wires.iter().any(|w| {
                    if *output {
                        w.src == *node && w.output == *port
                    } else {
                        w.dst == *node && w.input == *port
                    }
                });
                let mut out = Vec::new();
                if connected {
                    out.push(("Disconnect".to_string(), String::new(), MenuItem::Disconnect, "menu:disconnect".into()));
                }
                out.push(("Add Connected Node…".to_string(), String::new(), MenuItem::AddFor, "menu:add-for".into()));
                out
            }
            MenuTarget::Wire(_) => {
                vec![("Delete Wire".to_string(), String::new(), MenuItem::DeleteWire, "menu:delete-wire".into())]
            }
            MenuTarget::File => {
                // The Qt canvas's File menu, in its order.
                let keys = crate::file::KEYS;
                let entry = |i: usize, item: MenuItem, id: &str| {
                    (keys[i].0.to_string(), key_hint(keys[i].1), item, format!("menu:file:{id}"))
                };
                let mut out = vec![
                    entry(0, MenuItem::NewSession, "new"),
                    entry(2, MenuItem::SaveSession, "save"),
                    entry(3, MenuItem::SaveSessionAs, "save-as"),
                ];
                out.extend(self.file.recent.iter().enumerate().map(|(i, p)| {
                    (format!("{} {}", i + 1, p.display()), "recent".to_string(), MenuItem::OpenRecent(i), format!("menu:recent:{i}"))
                }));
                out.push(entry(1, MenuItem::OpenSession, "open"));
                out
            }
            MenuTarget::Field { node, field, can_paste, text, row } => {
                let Some((f, default)) = self.menu_field(node, field) else { return Vec::new() };
                // Its text box's own edits first, as Qt's line edit and spin
                // box menus have them (the kit's own menu is off on these).
                let mut out: Vec<_> = text
                    .map(|t| {
                        [
                            ("Cut", TextEdit::Cut, "cut", t.editable && t.copyable),
                            ("Copy", TextEdit::Copy, "copy-text", t.copyable),
                            ("Paste", TextEdit::Paste, "paste-text", t.editable && *can_paste),
                            ("Select All", TextEdit::SelectAll, "select-all", t.has_text),
                        ]
                        .into_iter()
                        .map(|(label, edit, slug, on)| {
                            (label.to_string(), String::new(), MenuItem::Text(edit).enabled_if(on), format!("menu:field:{slug}"))
                        })
                        .collect()
                    })
                    .unwrap_or_default();
                let access = field_menu::access_entries(&f, row.as_deref());
                let rest = field_menu::entries(&f, default.as_ref(), *can_paste);
                out.extend(access.into_iter().chain(rest).map(|e| {
                        let slug = match &e.command {
                            FieldCommand::SetAccess { path, mode } => {
                                format!("access:{}:{mode}", if path.is_some() { "row" } else { "all" })
                            }
                            FieldCommand::CopyPath(_) => "copy-path".to_string(),
                            FieldCommand::StepUp => "step-up".to_string(),
                            FieldCommand::StepDown => "step-down".to_string(),
                            FieldCommand::Choose(i) => format!("choose:{i}"),
                            FieldCommand::Toggle => "toggle".to_string(),
                            FieldCommand::Reset => "reset".to_string(),
                            FieldCommand::CopyValue => "copy".to_string(),
                            FieldCommand::PasteValue => "paste".to_string(),
                        };
                        let text = match e.checked {
                            Some(on) => format!("{} {}", if on { "●" } else { "○" }, e.label),
                            None => e.label,
                        };
                        (text, String::new(), MenuItem::Field(e.command).enabled_if(e.enabled), format!("menu:field:{slug}"))
                    }));
                out
            }
            MenuTarget::Drop { node, port, output } => c
                .search_kinds_for(node, port, *output, &menu.query)
                .into_iter()
                .take(RESULTS)
                .map(|(k, their)| {
                    let text = format!("{} ({their})", label(&k));
                    (text, String::new(), MenuItem::PlaceConnected { kind: k.clone(), port: their }, format!("catalog:{k}"))
                })
                .collect(),
        }
    }

    /// Open a menu on *target* at the world point *at*; a searchable one
    /// takes the keyboard in its field, another in itself.
    pub fn open_menu(&mut self, target: MenuTarget, at: Point, window: &mut Window, cx: &mut Context<Self>) {
        let menu = CanvasMenu::new(target, at);
        // A new menu opens at its top, whatever the last one was scrolled to.
        self.menu_scroll.set_offset(gpui_kit::point(px(0.0), px(0.0)));
        if menu.searchable() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search nodes…"));
            let sub = cx.subscribe_in(&input, window, |this, state, ev: &InputEvent, _w, cx| {
                if matches!(ev, InputEvent::Change) {
                    let text = state.read(cx).value().to_string();
                    if let Some(m) = this.menu.as_mut() {
                        m.query = text;
                        m.highlight = 0;
                    }
                    cx.notify();
                }
            });
            self.menu_subscription = Some(sub);
            input.update(cx, |s, cx| s.focus(window, cx));
            self.menu_input = Some(input);
        } else {
            self.menu_input = None;
            self.menu_subscription = None;
            let focus = self.menu_focus.get_or_insert_with(|| cx.focus_handle()).clone();
            window.focus(&focus, cx);
        }
        // Enter picks the first entry that can run.
        let first = self.menu_items(&menu).iter().position(|(_, _, item, _)| item.is_enabled()).unwrap_or(0);
        self.menu = Some(CanvasMenu { highlight: first, ..menu });
        cx.notify();
    }

    /// Close the open menu and give the canvas the keyboard back.
    pub fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.menu_input = None;
        self.menu_subscription = None;
        self.focus_canvas(window, cx);
        cx.notify();
    }

    /// Move the highlight by *by* entries, wrapping.
    pub fn menu_step(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.clone() else { return };
        let items = self.menu_items(&menu);
        let n = items.len() as isize;
        // The next entry that can run, past greyed-out ones.
        let next = (1..=n)
            .map(|k| (menu.highlight as isize + by * k).rem_euclid(n.max(1)) as usize)
            .find(|&i| items[i].2.is_enabled());
        if let (Some(i), Some(m)) = (next, self.menu.as_mut()) {
            m.highlight = i;
        }
        cx.notify();
    }

    /// Run the menu's entry *index* (Enter: the highlighted one).
    pub fn menu_activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.clone() else { return };
        let Some((_, _, item, _)) = self.menu_items(&menu).into_iter().nth(index) else { return };
        match item {
            // Greyed out: nothing happens, and the menu stays open.
            MenuItem::Disabled(_) => return,
            MenuItem::Text(edit) => {
                self.close_menu(window, cx);
                if let MenuTarget::Field { node, field, .. } = &menu.target {
                    self.text_edit(node, field, edit, window, cx);
                }
                return;
            }
            MenuItem::AddFor => {
                if let MenuTarget::Port { node, port, output } = menu.target {
                    self.open_menu(MenuTarget::Drop { node, port, output }, menu.at, window, cx);
                }
                return;
            }
            MenuItem::Action(id) => {
                self.close_menu(window, cx);
                self.run_action(id, cx);
                return;
            }
            MenuItem::View => {
                self.open_menu(MenuTarget::View, menu.at, window, cx);
                return;
            }
            MenuItem::Themes => {
                self.open_menu(MenuTarget::Themes, menu.at, window, cx);
                return;
            }
            MenuItem::Colors => {
                self.open_menu(MenuTarget::Colors, menu.at, window, cx);
                return;
            }
            MenuItem::Panels => {
                self.open_menu(MenuTarget::Panels, menu.at, window, cx);
                return;
            }
            MenuItem::Layouts => {
                self.open_menu(MenuTarget::Layouts, menu.at, window, cx);
                return;
            }
            MenuItem::File => {
                self.open_menu(MenuTarget::File, menu.at, window, cx);
                return;
            }
            MenuItem::NewSession => {
                self.close_menu(window, cx);
                self.new_session_asking(window, cx);
                return;
            }
            MenuItem::OpenSession => {
                self.close_menu(window, cx);
                self.open_asking(window, cx);
                return;
            }
            MenuItem::SaveSession => {
                self.close_menu(window, cx);
                self.save_then(None, window, cx);
                return;
            }
            MenuItem::SaveSessionAs => {
                self.close_menu(window, cx);
                self.save_as_then(None, window, cx);
                return;
            }
            MenuItem::OpenRecent(i) => {
                self.close_menu(window, cx);
                if let Some(path) = self.file.recent.get(i).cloned() {
                    self.open_path_asking(path, window, cx);
                }
                return;
            }
            MenuItem::AddInspector => {
                self.add_inspector(cx);
            }
            MenuItem::TogglePanel(key) => {
                let hidden = self.panels.get(&key).is_some_and(|p| p.hidden);
                self.panels.set_hidden(&key, !hidden);
            }
            MenuItem::ShowAllPanels => self.panels.show_all(),
            MenuItem::HideAllPanels => self.panels.hide_all(),
            MenuItem::CloseAllPanels => self.panels.close_all(),
            MenuItem::Mirror => {
                if let MenuTarget::Node(uid) = &menu.target {
                    self.mirror_node(uid, cx);
                }
            }
            MenuItem::CloseMirror => {
                if let MenuTarget::Node(uid) = &menu.target {
                    self.close_panel(&weave_view::panels::mirror_key(uid), cx);
                }
            }
            MenuItem::ApplyLayout(i) => {
                self.apply_layout_at(i, cx);
            }
            MenuItem::AddLayout => {
                self.add_layout(cx);
            }
            MenuItem::ReplaceLayout => self.replace_layout(cx),
            MenuItem::ManageLayouts => {
                self.close_menu(window, cx);
                self.manage_layouts(window, cx);
                return;
            }
            MenuItem::ConfigureGroup => {
                self.close_menu(window, cx);
                if let MenuTarget::Node(uid) = &menu.target {
                    let group = self.canvas.group_of(uid).and_then(|g| g["uuid"].as_str()).map(str::to_string);
                    if let Some(group) = group {
                        self.configure_group(&group, window, cx);
                    }
                }
                return;
            }
            MenuItem::Field(command) => {
                if let MenuTarget::Field { node, field, .. } = &menu.target {
                    self.field_command(node, field, &command, cx);
                }
            }
            MenuItem::Theme(name) => self.choose_theme(&name, cx),
            MenuItem::Color(c) => {
                let r = self.canvas.set_color(c);
                self.report(r);
            }
            MenuItem::LoadTheme => {
                self.close_menu(window, cx);
                let paths = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("Load Theme".into()),
                });
                cx.spawn_in(window, async move |this, cx| {
                    let Ok(Ok(Some(paths))) = paths.await else { return };
                    let Some(path) = paths.into_iter().next() else { return };
                    let _ = this.update(cx, |w, cx| {
                        if let Err(e) = w.load_theme_file(&path, cx) {
                            w.status = Some(e);
                        }
                        cx.notify();
                    });
                })
                .detach();
                return;
            }
            MenuItem::Grid(g) => {
                self.canvas.grid_type = g;
                self.save_settings();
            }
            MenuItem::Wires(w) => {
                self.canvas.set_wire_style(w);
                self.save_settings();
            }
            MenuItem::Place(kind) => {
                let at = self.canvas.viewport.to_screen(menu.at);
                let r = self.canvas.add_node(&kind, at);
                self.report(r);
            }
            MenuItem::PlaceConnected { kind, port } => {
                if let MenuTarget::Drop { node, port: from, output } = &menu.target {
                    let r = self.canvas.place_connected(&kind, menu.at, (node, from, *output), &port);
                    self.report(r);
                }
            }
            MenuItem::Disconnect => {
                if let MenuTarget::Port { node, port, output } = &menu.target {
                    let r = self.canvas.disconnect_port(node, port, *output);
                    self.report(r);
                }
            }
            MenuItem::DeleteWire => {
                if let MenuTarget::Wire(w) = &menu.target {
                    let r = self.canvas.remove_wire(w);
                    self.report(r);
                }
            }
        }
        self.close_menu(window, cx);
    }

    /// The open menu, drawn where it opened.
    pub(crate) fn menu_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let items = self.menu_items(menu);
        let s = self.canvas.viewport.to_screen(menu.at);
        let theme = cx.theme();
        let (accent, accent_fg, muted, border, bg, fg) =
            (theme.accent, theme.accent_foreground, theme.muted_foreground, theme.border, theme.popover, theme.popover_foreground);
        let mut list = div()
            .id("menu-items")
            .flex()
            .flex_col()
            // Scrolls past 320 px, or past what a short canvas has room for.
            .max_h(px((self.screen().h as f32 - 72.0).clamp(96.0, 320.0)))
            .overflow_y_scroll()
            .track_scroll(&self.menu_scroll);
        if items.is_empty() {
            let empty = match menu.target {
                MenuTarget::Drop { .. } if menu.query.is_empty() => "Nothing takes this wire",
                _ => "No nodes found",
            };
            list = list.child(div().px_2().py_1().text_color(muted).child(SharedString::from(empty)));
        }
        let highlight = menu.highlight.min(items.len().saturating_sub(1));
        for (i, (label, hint, item, selector)) in items.into_iter().enumerate() {
            // Greyed out as the kit's popup menu draws a disabled entry: in
            // the muted text colour, never highlighted.
            let enabled = item.is_enabled();
            let on = i == highlight && enabled;
            let swatch = match item {
                MenuItem::Color(c) => Some(crate::hsla(self.theme.header(c))),
                _ => None,
            };
            list = list.child(
                div()
                    .id(("menu-item", i))
                    .debug_selector(sel(selector))
                    .flex()
                    .justify_between()
                    .gap_4()
                    .px_2()
                    .py(px(3.0))
                    .rounded_sm()
                    .when(on, |d| d.bg(accent).text_color(accent_fg))
                    .when(enabled, |d| d.hover(move |d| d.bg(accent).text_color(accent_fg)))
                    .when(!enabled, |d| d.text_color(muted))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when_some(swatch, |d, c| d.child(div().size(px(12.0)).rounded_sm().bg(c).border_1().border_color(border)))
                            .child(SharedString::from(label)),
                    )
                    .child(div().text_color(if on { accent_fg } else { muted }).child(SharedString::from(hint)))
                    .on_click(cx.listener(move |this, _, window, cx| this.menu_activate(i, window, cx))),
            );
        }
        let title = match menu.target {
            MenuTarget::Drop { .. } => Some("Add and connect"),
            _ => None,
        };
        let focus = (!menu.searchable()).then(|| self.menu_focus.clone()).flatten();
        // Opened near the canvas's right or bottom edge, it opens leftward or
        // upward, so it stays whole.
        let screen = self.screen();
        self.ensure_lace(cx);
        let el = div()
            .absolute()
            // The wheel scrolls the list, not the canvas under it.
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .map(|d| if s.x + MENU_ROOM.0 > screen.w { d.right(px((screen.w - s.x) as f32)) } else { d.left(px(s.x as f32)) })
            // Below where it opened, else above; on a canvas too short for
            // either (a panel docked under it), as high as it goes.
            .map(|d| {
                if s.y + MENU_ROOM.1 <= screen.h {
                    d.top(px(s.y as f32))
                } else if s.y >= MENU_ROOM.1 {
                    d.bottom(px((screen.h - s.y) as f32))
                } else {
                    d.top(px((screen.h - MENU_ROOM.1).clamp(0.0, s.y) as f32)).max_h(px(screen.h as f32)).overflow_hidden()
                }
            })
            .min_w(px(220.0))
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .rounded_md()
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_color(fg)
            .text_sm()
            .shadow_md()
            .key_context(MENU_CONTEXT)
            .when_some(focus, |d, f| d.track_focus(&f))
            .debug_selector(sel(menu.selector().into()))
            // Its own clicks are not the canvas's (which would close it).
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_action(cx.listener(|this, _: &MenuUp, _, cx| this.menu_step(-1, cx)))
            .on_action(cx.listener(|this, _: &MenuDown, _, cx| this.menu_step(1, cx)))
            .on_action(cx.listener(|this, _: &MenuEnter, window, cx| {
                let i = this.menu.as_ref().map_or(0, |m| m.highlight);
                this.menu_activate(i, window, cx);
            }))
            .on_action(cx.listener(|this, _: &MenuClose, window, cx| this.close_menu(window, cx)))
            .when_some(title, |d, t| d.child(div().px_2().pt_1().text_color(muted).child(SharedString::from(t))))
            .when_some(self.menu_input.clone().filter(|_| menu.searchable()), |d, input| {
                d.child(
                    div()
                        .mx_1()
                        .h(gpui_kit::rems(1.5))
                        .debug_selector(sel(format!("{}:search", menu.selector())))
                        .child(LineEdit::new(SharedString::from(format!("{}:search:edit", menu.selector())), &input).fill()),
                )
            })
            .child(list);
        Some(el.into_any_element())
    }
}

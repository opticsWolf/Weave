// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The canvas's menus, as the Qt canvas has them: a right-click on the
//! empty canvas (File, Layouts and Styles submenus, the canvas commands,
//! Browse Nodes by class and subclass, and at the bottom a search over
//! every kind, its results growing the menu downward), on a node or the
//! selection (duplicate,
//! delete, group, header colour, ...), on a port (disconnect it, add a node
//! that takes it), on a wire (delete it) or on a form field, and the menu a
//! wire let go over nothing opens (the kinds that take it, searchable).
//!
//! Each menu is a tree of [`Row`]s drawn by Lace's [`Menu`]: icons from the
//! icon sets Qt draws them from, submenus that fan out beside their item
//! (a moment after the pointer rests on it, at once on a click or Right).
//! Entries run `weave_view::actions` commands or `CanvasView` calls, each
//! one undo step. Up, Down, Enter, Right and Left move through it; Esc
//! closes a submenu, then the menu.
//!
//! The toolbar (undo, redo, evaluate, fit, arrange, wire style, copy, paste,
//! delete, the theme) and the relaunch banner are drawn and dispatched here too,
//! over [`MenuController`]'s input and focus and the window's own state.

use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{AnyElement, Context, Entity, MouseButton, SharedString, Window, div, px};
use lace_widgets::ActiveStyle as _;
use lace_widgets::controls::{Activation, LineEdit, Menu, MenuAction, MenuEntry, MenuNav, Slider};
use weave_view::field_menu::{self, FieldCommand};
use weave_view::grid::GridType;
use weave_view::{Point, WireStyle, actions, graph::WireView};

use super::*;
use crate::{WeaveWindow, sel};

/// The key context of an open menu (and of its search field).
pub const MENU_CONTEXT: &str = "WeaveMenu";

gpui_kit::actions!(weave_menu, [MenuUp, MenuDown, MenuEnter, MenuClose, MenuLeft, MenuRight]);

/// Bind Up, Down, Enter and Esc in an open menu, its search field included
/// (over the field's own bindings for them), and Left and Right outside the
/// field (in it they move the caret).
pub fn bind_menu_keys(cx: &mut gpui_kit::App) {
    let mut bindings = Vec::new();
    for context in [MENU_CONTEXT, "WeaveMenu > Input"] {
        bindings.push(gpui_kit::KeyBinding::new("up", MenuUp, Some(context)));
        bindings.push(gpui_kit::KeyBinding::new("down", MenuDown, Some(context)));
        bindings.push(gpui_kit::KeyBinding::new("enter", MenuEnter, Some(context)));
        bindings.push(gpui_kit::KeyBinding::new("escape", MenuClose, Some(context)));
    }
    bindings.push(gpui_kit::KeyBinding::new("left", MenuLeft, Some(MENU_CONTEXT)));
    bindings.push(gpui_kit::KeyBinding::new("right", MenuRight, Some(MENU_CONTEXT)));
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
    /// The session file (the toolbar's File button): New, Save, Save As,
    /// Recent Files, Open.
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
    PlaceConnected {
        kind: String,
        port: String,
    },
    /// Remove the target port's wires.
    Disconnect,
    /// Remove the target wire.
    DeleteWire,
    /// Open the kinds that take the target port.
    AddFor,
    /// Open its submenu.
    Submenu,
    /// Draw this grid.
    Grid(GridType),
    /// Draw wires this way.
    Wires(WireStyle),
    /// Draw in this theme.
    Theme(String),
    /// Ask for a theme file and load it.
    LoadTheme,
    /// Draw panels' widgets in their node's header colour, or not.
    PanelAccent,
    /// Open the target node's group's Configure Group dialog.
    ConfigureGroup,
    /// Minimize the group the node is in to its header, or open it.
    MinimizeGroup,
    /// Give the selection this header colour (`None`: the theme's own).
    Color(Option<i64>),
    /// A new inspector, following the selection.
    AddInspector,
    /// Show panel *key* if hidden, else hide it.
    TogglePanel(String),
    /// Show extension dock panel *id* if closed, else hide it.
    ToggleExtPanel(String),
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
        if enabled { self } else { MenuItem::Disabled(Box::new(self)) }
    }

    pub fn is_enabled(&self) -> bool {
        !matches!(self, MenuItem::Disabled(_))
    }
}

/// One menu entry: what it shows and what it does.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub label: String,
    /// Right-aligned: its key, or where a search result lives.
    pub hint: String,
    pub item: MenuItem,
    /// Its debug selector (`menu:...`).
    pub selector: String,
    /// Its icon's stem in the registered icon sets.
    pub icon: Option<&'static str>,
    /// Checkable, with its state (Qt's check in the icon column).
    pub checked: Option<bool>,
    /// A colour swatch in the icon column (Set Header Color).
    pub swatch: Option<gpui_kit::Hsla>,
    /// A node icon's stem (a kind's `meta.icon`) in the icon column.
    pub node_icon: Option<String>,
}

impl Entry {
    fn new(label: impl Into<String>, item: MenuItem, selector: impl Into<String>) -> Self {
        Entry {
            label: label.into(),
            hint: String::new(),
            item,
            selector: selector.into(),
            icon: None,
            checked: None,
            swatch: None,
            node_icon: None,
        }
    }

    fn node_icon(mut self, stem: Option<String>) -> Self {
        self.node_icon = stem;
        self
    }

    fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }

    fn icon(mut self, stem: &'static str) -> Self {
        self.icon = Some(stem);
        self
    }

    fn checked(mut self, on: bool) -> Self {
        self.checked = Some(on);
        self
    }

    fn enabled_if(mut self, on: bool) -> Self {
        self.item = self.item.enabled_if(on);
        self
    }

    fn row(self) -> Row {
        Row::Item(self)
    }

    /// A submenu item opening *rows*; greyed out when they are empty.
    fn sub(self, rows: Vec<Row>) -> Row {
        let any = rows.iter().any(|r| matches!(r, Row::Item(_) | Row::Sub(..)));
        Row::Sub(self.enabled_if(any), rows)
    }
}

/// A submenu entry called *label*.
fn submenu(label: &str, selector: &str) -> Entry {
    Entry::new(label, MenuItem::Submenu, selector)
}

/// One row of a menu.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Item(Entry),
    Sub(Entry, Vec<Row>),
    Separator,
    /// A section header (Qt's `addSection`).
    Section(String),
    /// The font size slider (a `QWidgetAction`), at this central scale.
    FontSize(f32),
    /// The search field (Qt's `SearchMenuController` bar, a
    /// `QWidgetAction`), its results listed under it; the menu's selector.
    Search(String),
}

impl Row {
    pub fn entry(&self) -> Option<&Entry> {
        match self {
            Row::Item(e) | Row::Sub(e, _) => Some(e),
            _ => None,
        }
    }
}

/// *rows* without a separator first, last or after another, as `QMenu`
/// collapses them.
fn tidy(rows: Vec<Row>) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::with_capacity(rows.len());
    for row in rows {
        let row = match row {
            Row::Sub(e, rows) => Row::Sub(e, tidy(rows)),
            r => r,
        };
        if matches!(row, Row::Separator)
            && matches!(out.last(), None | Some(Row::Separator) | Some(Row::Section(_)))
        {
            continue;
        }
        out.push(row);
    }
    if matches!(out.last(), Some(Row::Separator)) {
        out.pop();
    }
    out
}

/// The row at *path* (an index per level) of *rows*.
pub fn row_at<'a>(rows: &'a [Row], path: &[usize]) -> Option<&'a Row> {
    let (last, outer) = path.split_last()?;
    let mut level = rows;
    for &i in outer {
        match level.get(i)? {
            Row::Sub(_, rows) => level = rows,
            _ => return None,
        }
    }
    level.get(*last)
}

/// Every entry of *rows*, depth first.
fn flatten<'a>(rows: &'a [Row], out: &mut Vec<&'a Entry>) {
    for row in rows {
        match row {
            Row::Item(e) => out.push(e),
            Row::Sub(e, rows) => {
                out.push(e);
                flatten(rows, out);
            }
            _ => {}
        }
    }
}

/// *rows* as Lace's menu entries, icons looked up in the registered sets;
/// *input* is the search field's state.
fn lace_entries(
    rows: &[Row],
    input: Option<&Entity<InputState>>,
    cx: &Context<WeaveWindow>,
) -> Vec<MenuEntry> {
    let border = cx.theme().border;
    rows.iter()
        .map(|row| match row {
            Row::Separator => MenuEntry::Separator,
            Row::Section(t) => MenuEntry::section(t.clone()),
            Row::FontSize(scale) => font_size_row(*scale, cx.entity().downgrade()),
            Row::Search(selector) => search_row(selector.clone(), input.cloned()),
            Row::Item(e) | Row::Sub(e, _) => {
                let mut a = MenuAction::new(e.label.clone())
                    .disabled(!e.item.is_enabled())
                    .selector(e.selector.clone());
                if !e.hint.is_empty() {
                    a = a.shortcut(e.hint.clone());
                }
                if let Some(on) = e.checked {
                    a = a.checked(on);
                }
                if let Some(stem) = e.icon {
                    a = a.icon_named(stem, cx);
                }
                if let Some(svg) = e.node_icon.as_deref().and_then(|s| crate::icons::header_icon(s, 400)) {
                    // Tinted like the item's text, as Qt's `for_menu` tints
                    // to the body text colour.
                    a = a.icon(Rc::new(move |c: gpui_kit::Hsla| {
                        gpui_kit::svg()
                            .data(&svg)
                            .size(px(lace_widgets::icons::SIZE))
                            .text_color(c)
                            .into_any_element()
                    }));
                }
                if let Some(c) = e.swatch {
                    a = a.icon(Rc::new(move |_: gpui_kit::Hsla| {
                        div()
                            .size(px(12.0))
                            .rounded_sm()
                            .bg(c)
                            .border_1()
                            .border_color(border)
                            .into_any_element()
                    }));
                }
                match row {
                    Row::Sub(_, rows) => MenuEntry::submenu(a, lace_entries(rows, input, cx)),
                    _ => MenuEntry::action(a),
                }
            }
        })
        .collect()
}

/// The font size row: its name, a slider over the central font scale in
/// percent (steps of 5) and the percentage. It works live: the menu itself
/// grows and shrinks as it moves.
fn font_size_row(scale: f32, handle: gpui_kit::WeakEntity<WeaveWindow>) -> MenuEntry {
    MenuEntry::widget(240.0 * scale, move |_, cx| {
        let style = cx.lace().clone();
        let (lo, hi) = lace_widgets::FONT_SCALE_RANGE;
        let pct = (scale * 100.0).round();
        let handle = handle.clone();
        let muted =
            lace_widgets::style::hsla(lace_widgets::style::paint::muted(&style, lace_widgets::State::NORMAL));
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .h(px(style.control_height + 4.0))
            .px(px(8.0))
            .text_size(px(style.font_size))
            .debug_selector(sel("menu:font-size".into()))
            .child(div().flex_none().child("Font Size"))
            .child(
                div().flex_1().min_w_0().child(
                    Slider::new("menu:font-size:slider", pct as f64)
                        .range((lo * 100.0) as f64, (hi * 100.0) as f64)
                        .steps(5.0, 25.0)
                        .on_change(move |v, _, cx| {
                            let s = ((v / 5.0).round() * 5.0 / 100.0) as f32;
                            let _ = handle.update(cx, |w, cx| w.set_font_scale(s, cx));
                        }),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(style.font_size * 3.0))
                    .text_right()
                    .text_color(muted)
                    .child(format!("{pct}%")),
            )
            .into_any_element()
    })
}

/// The search field's row: the field across the menu, the keyboard's from
/// the moment the menu opens (Up, Down and Enter still move through the
/// menu and pick from it).
fn search_row(selector: String, input: Option<Entity<InputState>>) -> MenuEntry {
    MenuEntry::widget(0.0, move |_, _| {
        let Some(input) = input.as_ref() else { return div().into_any_element() };
        div()
            .px(px(4.0))
            .py(px(2.0))
            .child(
                div().h(gpui_kit::rems(1.5)).debug_selector(sel(format!("{selector}:search"))).child(
                    LineEdit::new(SharedString::from(format!("{selector}:search:edit")), input).fill(),
                ),
            )
            .into_any_element()
    })
}

/// Gives each menu its own element ids, so a new one opens scrolled to its
/// top whatever the last one was scrolled to.
static OPENED: AtomicUsize = AtomicUsize::new(0);

/// An open menu.
#[derive(Clone, Debug, PartialEq)]
pub struct CanvasMenu {
    pub target: MenuTarget,
    /// Where it opened (world).
    pub at: Point,
    /// What its search field holds.
    pub query: String,
    /// Its open submenus and current entries.
    pub nav: MenuNav,
    /// Which opening this is.
    serial: usize,
}

impl CanvasMenu {
    pub fn new(target: MenuTarget, at: Point) -> Self {
        CanvasMenu {
            target,
            at,
            query: String::new(),
            nav: MenuNav::new(),
            serial: OPENED.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// Whether it has a search field.
    pub fn searchable(&self) -> bool {
        matches!(self.target, MenuTarget::Canvas | MenuTarget::Drop { .. })
    }

    /// Its debug selector: `catalog` for a dropped wire's, else `menu`.
    fn selector(&self) -> &'static str {
        if matches!(self.target, MenuTarget::Drop { .. }) { "catalog" } else { "menu" }
    }
}

/// The room (pixels) a menu needs right of and below where it opens.
const MENU_ROOM: (f64, f64) = (340.0, 500.0);

/// The canvas menu's (and a dropped wire's) width, px: one width however
/// its results come and go.
const SEARCH_MENU_WIDTH: f32 = 330.0;

/// The least height (pixels) the canvas menu keeps below its top: it opens
/// at the click and scrolls, lifted only when the click leaves less.
const CANVAS_MENU_MIN: f64 = 200.0;

/// How many search results the canvas menu lists under its commands.
const INLINE_RESULTS: usize = 12;

/// The tallest a menu's own list grows before it scrolls, px.
const MENU_LIST: f32 = 440.0;

/// How many search results a menu lists.
const RESULTS: usize = 40;

/// How long the pointer rests on a submenu's item before it opens (Qt's
/// Fusion `SH_Menu_SubMenuPopupDelay`).
const SUBMENU_DELAY: Duration = Duration::from_millis(225);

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
            p => p.to_uppercase(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// The icon Qt's menus (or, where Qt has none, the nearest Tabler icon)
/// give canvas command *id*.
fn command_icon(id: &str) -> Option<&'static str> {
    Some(match id {
        actions::UNDO => "undo",
        actions::REDO => "redo",
        actions::DELETE => "square-minus",
        actions::DUPLICATE => "duplicate",
        actions::SELECT_ALL => "click",
        actions::COPY => "copy",
        actions::PASTE => "clipboard",
        actions::GROUP => "stack-2",
        actions::UNGROUP => "stack-pop",
        actions::EVALUATE => "refresh",
        actions::RUN => "player-play",
        actions::FIT => "zoom-scan",
        actions::RESET_ZOOM => "restore",
        actions::ARRANGE => "layout-distribute-vertical",
        actions::FOCUS => "crosshair",
        actions::WIRE_STYLE => "trace",
        _ => return None,
    })
}

/// "mocha_neo" as Qt titles it: "Mocha Neo".
fn theme_title(name: &str) -> String {
    name.split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl WeaveWindow {
    /// The canvas command *id* as an entry, labelled for *count* nodes.
    fn command(&self, id: &'static str, count: usize) -> Entry {
        let hint = actions::action(id).and_then(|a| a.keys.first()).map(|k| key_hint(k)).unwrap_or_default();
        // Paste with nothing copied is greyed out, as in Qt.
        let item = MenuItem::Action(id).enabled_if(id != actions::PASTE || self.canvas.copied.is_some());
        let mut e = Entry::new(actions::label_for(id, count), item, format!("menu:{id}")).hint(hint);
        e.icon = command_icon(id);
        e
    }

    /// The File menu, in Qt's order.
    fn file_rows(&self) -> Vec<Row> {
        let keys = crate::file::KEYS;
        let entry = |i: usize, item: MenuItem, id: &str, icon: &'static str| {
            Entry::new(keys[i].0, item, format!("menu:file:{id}")).hint(key_hint(keys[i].1)).icon(icon).row()
        };
        let mut out = vec![
            entry(0, MenuItem::NewSession, "new", "file-new"),
            entry(2, MenuItem::SaveSession, "save", "file-save"),
            entry(3, MenuItem::SaveSessionAs, "save-as", "file-save_as"),
        ];
        if !self.file.recent.is_empty() {
            let recent = self
                .file
                .recent
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    Entry::new(p.display().to_string(), MenuItem::OpenRecent(i), format!("menu:recent:{i}"))
                        .row()
                })
                .collect();
            out.push(submenu("Recent Files", "menu:recent").icon("history").sub(recent));
            out.push(Row::Separator);
        }
        out.push(entry(1, MenuItem::OpenSession, "open", "open"));
        out
    }

    /// Qt's Styles submenu: Themes, Grid Style and Trace Style.
    fn styles_rows(&self) -> Vec<Row> {
        let c = &self.canvas;
        // Lace's sections: the Basics, the Neos, then the rest.
        let current = &self.theme.name;
        let mut sections: [(&str, Vec<Row>); 3] =
            [("Basics", Vec::new()), ("Basics Neo", Vec::new()), ("Other", Vec::new())];
        for n in self.theme_names() {
            let section = if self.file_themes.iter().any(|t| t.name == n) {
                2
            } else if n.ends_with("_neo") {
                1
            } else {
                0
            };
            let e = Entry::new(theme_title(&n), MenuItem::Theme(n.clone()), format!("menu:theme:{n}"))
                .checked(*current == n);
            sections[section].1.push(e.row());
        }
        let mut themes = Vec::new();
        for (title, rows) in sections {
            if !rows.is_empty() {
                themes.push(Row::Section(title.to_string()));
                themes.extend(rows);
            }
        }
        themes.push(Row::Separator);
        themes.push(
            Entry::new("Load Theme from File…", MenuItem::LoadTheme, "menu:load-theme").icon("open").row(),
        );
        themes.push(Row::Separator);
        themes.push(
            Entry::new("Header Colour Accents in Panels", MenuItem::PanelAccent, "menu:panel-accent")
                .checked(self.panel_accent)
                .row(),
        );
        let grid = GridType::ALL
            .into_iter()
            .map(|g| {
                Entry::new(g.label(), MenuItem::Grid(g), format!("menu:grid:{}", g.name()))
                    .checked(c.grid_type == g)
                    .row()
            })
            .collect();
        let wires = WireStyle::ALL
            .into_iter()
            .map(|w| {
                Entry::new(w.label(), MenuItem::Wires(w), format!("menu:wires:{}", w.name()))
                    .checked(c.wire_style == w)
                    .row()
            })
            .collect();
        vec![
            submenu("Themes", "menu:themes").icon("brush").sub(themes),
            submenu("Grid Style", "menu:grid-style").icon("grid").sub(grid),
            submenu("Trace Style", "menu:trace-style").icon("trace").sub(wires),
            Row::Separator,
            Row::FontSize(self.font_scale),
        ]
    }

    /// Qt's Layouts submenu: Dock Panels, the inspectors, every panel at
    /// once, then the session layouts.
    fn layouts_rows(&self) -> Vec<Row> {
        let mut panels: Vec<Row> = self
            .panels
            .panels
            .iter()
            // No icon: the check takes the icon column, as in Qt.
            .map(|p| {
                Entry::new(
                    p.title.clone(),
                    MenuItem::TogglePanel(p.key.clone()),
                    format!("menu:panel:{}", p.key),
                )
                .checked(!p.hidden)
                .row()
            })
            .collect();
        for ext in self.extensions.dock_extensions() {
            let open = self.ext_open.get(ext.id()).copied().unwrap_or(false);
            panels.push(
                Entry::new(
                    ext.title().to_string(),
                    MenuItem::ToggleExtPanel(ext.id().to_string()),
                    format!("menu:ext-panel:{}", ext.id()),
                )
                .checked(open)
                .row(),
            );
        }
        let any = !panels.is_empty();
        let active = self.panels.active.as_deref();
        let mut out = vec![
            submenu("Dock Panels", "menu:dock-panels").icon("layout-2").sub(panels),
            Row::Separator,
            Entry::new("Add Inspector", MenuItem::AddInspector, "menu:add-inspector").icon("eye-plus").row(),
            Row::Separator,
            Entry::new("Show All Panels", MenuItem::ShowAllPanels, "menu:show-panels")
                .icon("layout")
                .enabled_if(any)
                .row(),
            Entry::new("Hide All Panels", MenuItem::HideAllPanels, "menu:hide-panels")
                .icon("layout-off")
                .enabled_if(any)
                .row(),
            Entry::new("Close All Panels", MenuItem::CloseAllPanels, "menu:close-panels")
                .icon("square-x")
                .enabled_if(any)
                .row(),
            Row::Separator,
            Entry::new("Add Layout", MenuItem::AddLayout, "menu:add-layout")
                .icon("plus")
                .enabled_if(self.panels.can_add_layout())
                .row(),
            Entry::new(
                active.map_or("Replace Current".to_string(), |n| format!("Replace “{n}”")),
                MenuItem::ReplaceLayout,
                "menu:replace-layout",
            )
            .icon("replace")
            .enabled_if(active.is_some())
            .row(),
            Entry::new("Manage Layouts…", MenuItem::ManageLayouts, "menu:manage-layouts")
                .icon("settings")
                .enabled_if(!self.panels.layouts.is_empty())
                .row(),
            Row::Separator,
        ];
        out.extend(self.panels.layouts.iter().enumerate().map(|(i, l)| {
            let hint = key_hint(actions::action(actions::LAYOUTS[i]).map_or("", |a| a.keys[0]));
            Entry::new(l.name.clone(), MenuItem::ApplyLayout(i), format!("menu:layout:{i}"))
                .hint(hint)
                .checked(active == Some(l.name.as_str()))
                .row()
        }));
        out
    }

    /// The header colours for the selection, each with its swatch.
    fn color_rows(&self) -> Vec<Row> {
        let mut out = vec![
            Entry::new("Theme Default", MenuItem::Color(None), "menu:color:default").icon("restore").row(),
        ];
        out.extend((0..self.theme.headers.len()).map(|i| {
            let mut e = Entry::new(
                format!("Color {}", i + 1),
                MenuItem::Color(Some(i as i64)),
                format!("menu:color:{i}"),
            );
            e.swatch = Some(crate::hsla(self.theme.header(Some(i as i64))));
            e.row()
        }));
        out
    }

    /// Qt's Browse Nodes: a submenu per class, its kinds without a
    /// subclass first, then a submenu per subclass; kinds without a class
    /// under Other. Each places its kind where the menu opened.
    fn browse_rows(&self) -> Vec<Row> {
        use std::collections::BTreeMap;
        let mut tree: BTreeMap<String, BTreeMap<String, Vec<(String, String)>>> = BTreeMap::new();
        for (kind, d) in &self.canvas.kinds {
            let part = |k: &str| d["meta"][k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
            let class = part("class").unwrap_or_else(|| "Other".into());
            let sub = part("subclass").unwrap_or_default();
            tree.entry(class)
                .or_default()
                .entry(sub)
                .or_default()
                .push((weave_view::kind_label(kind, Some(d)), kind.clone()));
        }
        let place = |(label, kind): (String, String)| {
            Entry::new(label, MenuItem::Place(kind.clone()), format!("menu:browse:place:{kind}"))
                .node_icon(self.kind_icon(&kind, &["icon"]))
                .row()
        };
        // A class's (subclass's) icon, as Qt's `_populate_browse_menu`
        // picks it: the first of its kinds naming one, else the first
        // kind's own icon.
        let pick = |kinds: &[&(String, String)], keys: &[&[&str]]| {
            keys.iter().find_map(|keys| kinds.iter().find_map(|(_, k)| self.kind_icon(k, keys)))
        };
        tree.into_iter()
            .map(|(class, mut subs)| {
                for kinds in subs.values_mut() {
                    kinds.sort();
                }
                let all: Vec<&(String, String)> = subs.values().flatten().collect();
                let class_icon = pick(&all, &[&["class_icon"], &["icon"]]);
                let mut rows = Vec::new();
                if let Some(direct) = subs.remove("") {
                    rows.extend(direct.into_iter().map(place));
                    rows.push(Row::Separator);
                }
                for (sub, kinds) in subs {
                    let refs: Vec<&(String, String)> = kinds.iter().collect();
                    let icon = pick(&refs, &[&["subclass_icon"], &["class_icon"], &["icon"]]);
                    rows.push(
                        submenu(&sub, &format!("menu:browse:{class}:{sub}"))
                            .node_icon(icon)
                            .sub(kinds.into_iter().map(place).collect()),
                    );
                }
                submenu(&class, &format!("menu:browse:{class}")).node_icon(class_icon).sub(rows)
            })
            .collect()
    }

    /// The first of *keys* that kind *kind*'s meta names an icon under,
    /// when Weave has that icon.
    pub(crate) fn kind_icon(&self, kind: &str, keys: &[&str]) -> Option<String> {
        let meta = &self.canvas.kinds.get(kind)?["meta"];
        keys.iter()
            .filter_map(|k| meta[*k].as_str().filter(|s| !s.is_empty()))
            .find(|s| crate::icons::header_icon(s, 400).is_some())
            .map(str::to_string)
    }

    /// The rows of *menu*: its entries, submenus, separators and sections.
    pub fn menu_rows(&self, menu: &CanvasMenu) -> Vec<Row> {
        let c = &self.canvas;
        let label = |kind: &str| weave_view::kind_label(kind, c.kinds.get(kind));
        let rows = match &menu.target {
            // Qt's background menu: the commands, Browse Nodes (every kind
            // by class and subclass), then the search field, its results
            // added under it so the menu grows downward, as Qt's
            // `SearchMenuController` inserts them.
            MenuTarget::Canvas => {
                let view = vec![
                    self.command(actions::FIT, 0).row(),
                    self.command(actions::RESET_ZOOM, 0).row(),
                    self.command(actions::FOCUS, 0).row(),
                    Row::Separator,
                    Entry { label: "Snap to Grid".into(), ..self.command(actions::GRID_SNAP, 0) }
                        .checked(c.grid_snap)
                        .row(),
                ];
                let mut out = vec![
                    submenu("File", "menu:file").icon("file").sub(self.file_rows()),
                    Row::Separator,
                    self.command(actions::PASTE, 0).row(),
                    self.command(actions::SELECT_ALL, 0).row(),
                    Row::Separator,
                    self.command(actions::UNDO, 0).row(),
                    self.command(actions::REDO, 0).row(),
                    Row::Separator,
                    submenu("View", "menu:view").icon("eye").sub(view),
                    self.command(actions::ARRANGE, 0).row(),
                    self.command(actions::EVALUATE, 0).row(),
                    Row::Separator,
                    submenu("Layouts", "menu:layouts").icon("layout").sub(self.layouts_rows()),
                    submenu("Styles", "menu:styles").icon("themes").sub(self.styles_rows()),
                    Row::Separator,
                    submenu("Browse Nodes", "menu:browse").icon("list-tree").sub(self.browse_rows()),
                    Row::Separator,
                    Row::Search("menu".into()),
                ];
                if !menu.query.trim().is_empty() {
                    let found: Vec<Row> = c
                        .search_kinds(&menu.query)
                        .into_iter()
                        .take(INLINE_RESULTS)
                        .map(|k| {
                            let place = weave_view::search::category(c.kinds.get(&k));
                            Entry::new(label(&k), MenuItem::Place(k.clone()), format!("menu:place:{k}"))
                                .hint(place)
                                .node_icon(self.kind_icon(&k, &["icon"]))
                                .row()
                        })
                        .collect();
                    if found.is_empty() {
                        out.push(
                            Entry::new(
                                "No nodes found",
                                MenuItem::Disabled(Box::new(MenuItem::Submenu)),
                                "menu:no-results",
                            )
                            .row(),
                        );
                    }
                    out.extend(found);
                }
                out
            }
            MenuTarget::Node(uid) => {
                // Qt's node menu, in its order.
                let count = c.selection.len().max(1);
                let grouped = c.graph.groups.iter().any(|g| {
                    g["members"].as_array().is_some_and(|m| {
                        m.iter().any(|u| u.as_str().is_some_and(|u| c.selection.contains(u) || u == uid))
                    })
                });
                let mut out = vec![
                    self.command(actions::RUN, count).row(),
                    self.command(actions::DUPLICATE, count).row(),
                    self.command(actions::COPY, count).row(),
                    self.command(actions::DELETE, count).row(),
                ];
                // The group commands, set off from Delete. "Group" only
                // where there is more than the one group to put together:
                // another group, or a node of none.
                let mut group_rows = Vec::new();
                if c.group_of(uid).is_some() {
                    group_rows.push(
                        Entry::new("Configure Group…", MenuItem::ConfigureGroup, "menu:configure-group")
                            .icon("adjustments")
                            .row(),
                    );
                }
                if let Some(g) = c.layout.group_of(uid) {
                    let (label, icon) = if g.minimized {
                        ("Expand Group", "layout-2")
                    } else {
                        ("Minimize Group", "layout-off")
                    };
                    group_rows.push(
                        Entry::new(label, MenuItem::MinimizeGroup, "menu:minimize-group").icon(icon).row(),
                    );
                }
                if count >= 2 && self.selection_units() >= 2 {
                    group_rows.push(self.command(actions::GROUP, count).row());
                }
                if grouped {
                    group_rows.push(self.command(actions::UNGROUP, count).row());
                }
                if !group_rows.is_empty() {
                    out.push(Row::Separator);
                    out.extend(group_rows);
                }
                out.extend([
                    Row::Separator,
                    self.command(actions::UNDO, 0).row(),
                    self.command(actions::REDO, 0).row(),
                    Row::Separator,
                ]);
                // Qt's "Mirror to Panel": the node's own panel, or the
                // group's when the selection is just that group.
                let lone_group = self.selected_group();
                if c.selection.len() <= 1 || lone_group.is_some() {
                    let (what, target) = match &lone_group {
                        Some(g) => ("Group", g.clone()),
                        None => ("Node", uid.clone()),
                    };
                    if self.panels.has_mirror(&target) {
                        out.push(
                            Entry::new(format!("Show {what} Panel"), MenuItem::Mirror, "menu:mirror")
                                .icon("eye")
                                .row(),
                        );
                        out.push(
                            Entry::new(
                                format!("Close {what} Panel"),
                                MenuItem::CloseMirror,
                                "menu:close-mirror",
                            )
                            .icon("remove-mirror")
                            .row(),
                        );
                    } else {
                        let label =
                            if lone_group.is_some() { "Mirror Group in Panel" } else { "Mirror in Panel" };
                        out.push(Entry::new(label, MenuItem::Mirror, "menu:mirror").icon("add-mirror").row());
                    }
                }
                out.push(Row::Separator);
                out.push(submenu("Set Header Color", "menu:colors").icon("palette").sub(self.color_rows()));
                out.push(Row::Separator);
                out.push(submenu("Styles", "menu:styles").icon("themes").sub(self.styles_rows()));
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
                    out.push(
                        Entry::new("Disconnect", MenuItem::Disconnect, "menu:disconnect")
                            .icon("plug-off")
                            .row(),
                    );
                }
                out.push(
                    Entry::new("Add Connected Node…", MenuItem::AddFor, "menu:add-for").icon("plus").row(),
                );
                out
            }
            MenuTarget::Wire(_) => {
                vec![Entry::new("Delete Wire", MenuItem::DeleteWire, "menu:delete-wire").icon("trash").row()]
            }
            MenuTarget::File => self.file_rows(),
            MenuTarget::Field { node, field, can_paste, text, row } => {
                self.field_rows(node, field, *can_paste, *text, row.as_deref())
            }
            MenuTarget::Drop { node, port, output } => c
                .search_kinds_for(node, port, *output, &menu.query)
                .into_iter()
                .take(RESULTS)
                .map(|(k, their)| {
                    let text = format!("{} ({their})", label(&k));
                    Entry::new(
                        text,
                        MenuItem::PlaceConnected { kind: k.clone(), port: their },
                        format!("catalog:{k}"),
                    )
                    .node_icon(self.kind_icon(&k, &["icon"]))
                    .row()
                })
                .collect(),
        };
        tidy(rows)
    }

    /// A form field's menu, as Qt's `widgetcore.menus` builds it: its text
    /// box's edits, a permission tree's levels, then the value's own.
    fn field_rows(
        &self,
        node: &str,
        field: &str,
        can_paste: bool,
        text: Option<TextBox>,
        row: Option<&str>,
    ) -> Vec<Row> {
        let Some((f, default)) =
            crate::inspector_pane::menu_field(&self.canvas, &self.extensions, node, field)
        else {
            return Vec::new();
        };
        let slug = |command: &FieldCommand| match command {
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
        let entry = |e: field_menu::FieldEntry| {
            let icon = match e.command {
                FieldCommand::StepUp => Some("chevron-up"),
                FieldCommand::StepDown => Some("chevron-down"),
                FieldCommand::Toggle => Some("square-check"),
                FieldCommand::Reset => Some("restore"),
                FieldCommand::CopyValue => Some("copy-plus"),
                FieldCommand::PasteValue => Some("clipboard-data"),
                _ => None,
            };
            let mut out = Entry::new(
                e.label,
                MenuItem::Field(e.command.clone()).enabled_if(e.enabled),
                format!("menu:field:{}", slug(&e.command)),
            );
            out.icon = icon;
            out.checked = e.checked;
            out
        };
        // Its text box's own edits first, as Qt's line edit and spin box
        // menus have them (the kit's own menu is off on these).
        let mut out = Vec::new();
        if let Some(t) = text {
            for (label, edit, slug, key, icon, on) in [
                ("Cut", TextEdit::Cut, "cut", "secondary-x", "cut", t.editable && t.copyable),
                ("Copy", TextEdit::Copy, "copy-text", "secondary-c", "copy", t.copyable),
                ("Paste", TextEdit::Paste, "paste-text", "secondary-v", "clipboard", t.editable && can_paste),
                ("Select All", TextEdit::SelectAll, "select-all", "secondary-a", "scan-position", t.has_text),
            ] {
                if edit == TextEdit::SelectAll {
                    out.push(Row::Separator);
                }
                out.push(
                    Entry::new(label, MenuItem::Text(edit).enabled_if(on), format!("menu:field:{slug}"))
                        .hint(key_hint(key))
                        .icon(icon)
                        .row(),
                );
            }
            out.push(Row::Separator);
        }
        out.extend(field_menu::access_entries(&f, row).into_iter().map(|e| entry(e).row()));
        out.push(Row::Separator);
        // Qt's combo box menu puts its options in a Choose… submenu, the
        // reset and the clipboard each behind a line.
        let mut choose = Vec::new();
        for e in field_menu::entries(&f, default.as_ref(), can_paste) {
            match e.command {
                FieldCommand::Choose(_) => choose.push(entry(e).row()),
                FieldCommand::Reset | FieldCommand::CopyValue => {
                    if !choose.is_empty() {
                        out.push(
                            submenu("Choose…", "menu:field:choose")
                                .icon("list")
                                .sub(std::mem::take(&mut choose)),
                        );
                    }
                    out.push(Row::Separator);
                    out.push(entry(e).row());
                }
                _ => out.push(entry(e).row()),
            }
        }
        out
    }

    /// Every entry of *menu*, its submenus' included, depth first:
    /// `(label, hint, item, selector)`.
    pub fn menu_items(&self, menu: &CanvasMenu) -> Vec<(String, String, MenuItem, String)> {
        let rows = self.menu_rows(menu);
        let mut all = Vec::new();
        flatten(&rows, &mut all);
        all.into_iter()
            .map(|e| (e.label.clone(), e.hint.clone(), e.item.clone(), e.selector.clone()))
            .collect()
    }

    /// The selector of the open menu's current entry (the one Enter picks).
    pub fn menu_current(&self) -> Option<String> {
        let menu = self.menu.as_ref()?;
        let path = menu.nav.current_path()?;
        Some(row_at(&self.menu_rows(menu), &path)?.entry()?.selector.clone())
    }

    /// Open a menu on *target* at the world point *at*; a searchable one
    /// takes the keyboard in its field, another in itself.
    pub fn open_menu(&mut self, target: MenuTarget, at: Point, window: &mut Window, cx: &mut Context<Self>) {
        let menu = CanvasMenu::new(target, at);
        if menu.searchable() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search nodes…"));
            let sub = cx.subscribe_in(&input, window, |this, state, ev: &InputEvent, _w, cx| {
                if matches!(ev, InputEvent::Change) {
                    let text = state.read(cx).value().to_string();
                    if let Some(m) = this.menu.as_mut() {
                        m.query = text;
                    }
                    this.menu_first(cx);
                    cx.notify();
                }
            });
            self.menus.menu_subscription = Some(sub);
            input.update(cx, |s, cx| s.focus(window, cx));
            self.menus.menu_input = Some(input);
        } else {
            self.menus.menu_input = None;
            self.menus.menu_subscription = None;
            let focus = self.menus.menu_focus.get_or_insert_with(|| cx.focus_handle()).clone();
            window.focus(&focus, cx);
        }
        self.menu = Some(menu);
        // Enter picks the first entry that can run.
        self.menu_first(cx);
        cx.notify();
    }

    /// Make the open menu's first entry that can run current, its
    /// submenus closed.
    /// A query typed into the canvas menu makes its best result current,
    /// so Enter places it.
    fn menu_first(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.as_ref() else { return };
        let rows = self.menu_rows(menu);
        let entries = lace_entries(&rows, self.menus.menu_input.as_ref(), cx);
        let mut nav = MenuNav::first(&entries);
        if !menu.query.trim().is_empty() {
            let result = rows.iter().position(|r| matches!(r, Row::Search(_))).and_then(|s| {
                (s + 1..rows.len()).find(|&i| matches!(&rows[i], Row::Item(e) if e.item.is_enabled()))
            });
            if let Some(i) = result {
                nav.hover(&[i]);
            }
        }
        if let Some(m) = self.menu.as_mut() {
            m.nav = nav;
        }
    }

    /// Close the open menu and give the canvas the keyboard back.
    pub fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.menus.menu_input = None;
        self.menus.menu_subscription = None;
        self.focus_canvas(window, cx);
        cx.notify();
    }

    /// Update the open menu's place with *f*, given its entries.
    fn menu_nav<R>(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut MenuNav, &[MenuEntry]) -> R,
    ) -> Option<R> {
        let menu = self.menu.as_ref()?;
        let entries = lace_entries(&self.menu_rows(menu), self.menus.menu_input.as_ref(), cx);
        let out = f(&mut self.menu.as_mut()?.nav, &entries);
        cx.notify();
        Some(out)
    }

    /// Up (-1) or Down (1): the next entry that can run, wrapping.
    pub fn menu_step(&mut self, by: isize, cx: &mut Context<Self>) {
        self.menu_nav(cx, |nav, entries| nav.step(entries, by));
    }

    /// The pointer entered the entry at *path*: it becomes current, and a
    /// moment later, if it is still there, its submenu opens (or another's
    /// closes).
    fn menu_hover(&mut self, path: Vec<usize>, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.as_mut() else { return };
        if menu.nav.current(path.len() - 1) == path.last().copied() {
            return;
        }
        menu.nav.hover(&path);
        let serial = menu.serial;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SUBMENU_DELAY).await;
            let _ = this.update(cx, |w, cx| {
                if w.menu.as_ref().is_some_and(|m| m.serial == serial) {
                    w.menu_nav(cx, |nav, entries| nav.settle(entries, &path));
                }
            });
        })
        .detach();
    }

    /// A click on the entry at *path*: open its submenu, or run it.
    fn menu_click(&mut self, path: Vec<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.as_ref() else { return };
        match row_at(&self.menu_rows(menu), &path) {
            Some(Row::Sub(..)) => {
                self.menu_nav(cx, |nav, entries| nav.open(entries, &path));
            }
            Some(Row::Item(_)) => self.menu_run(&path, window, cx),
            _ => {}
        }
    }

    /// Enter: open the current entry's submenu, or run it.
    pub fn menu_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Activation::Run(path)) = self.menu_nav(cx, |nav, entries| nav.activate(entries)) {
            self.menu_run(&path, window, cx);
        }
    }

    /// Run the open menu's entry at *path*. Each category's handler says
    /// whether the menu closes after it (one that closes it first, or keeps
    /// it, says no); a greyed-out entry (or a submenu's) does nothing, and
    /// the menu stays open.
    pub fn menu_run(&mut self, path: &[usize], window: &mut Window, cx: &mut Context<Self>) {
        use MenuItem as M;
        let Some(menu) = self.menu.clone() else { return };
        let Some(Row::Item(entry)) = row_at(&self.menu_rows(&menu), path).cloned() else { return };
        // A menu entry is a state change that reads or replaces the graph (a
        // save, Open Recent, a layout, a panel): what an editor still holds
        // goes first (`09` §A5.2 — zero lost edits).
        self.flush_all_edits(cx);
        let close_after = match entry.item {
            M::Disabled(_) | M::Submenu => false,
            item
            @ (M::NewSession | M::OpenSession | M::SaveSession | M::SaveSessionAs | M::OpenRecent(_)) => {
                self.menu_run_file(item, window, cx)
            }
            item @ (M::Text(_) | M::AddFor | M::Action(_) | M::Field(_)) => {
                self.menu_run_edit(item, &menu, window, cx)
            }
            item @ (M::AddInspector
            | M::TogglePanel(_)
            | M::ToggleExtPanel(_)
            | M::ShowAllPanels
            | M::HideAllPanels
            | M::CloseAllPanels
            | M::Mirror
            | M::CloseMirror) => self.menu_run_panels(item, &menu, cx),
            item @ (M::ApplyLayout(_) | M::AddLayout | M::ReplaceLayout | M::ManageLayouts) => {
                self.menu_run_layout(item, window, cx)
            }
            item @ (M::ConfigureGroup | M::MinimizeGroup | M::Color(_)) => {
                self.menu_run_group(item, &menu, window, cx)
            }
            item @ (M::Theme(_) | M::LoadTheme | M::Grid(_) | M::PanelAccent | M::Wires(_)) => {
                self.menu_run_view(item, window, cx)
            }
            item @ (M::Place(_) | M::PlaceConnected { .. } | M::Disconnect | M::DeleteWire) => {
                self.menu_run_graph(item, &menu)
            }
        };
        if close_after {
            self.close_menu(window, cx);
        }
    }

    /// The File entries: each closes the menu before it runs (they may ask).
    fn menu_run_file(&mut self, item: MenuItem, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.close_menu(window, cx);
        match item {
            MenuItem::NewSession => self.new_session_asking(window, cx),
            MenuItem::OpenSession => self.open_asking(window, cx),
            MenuItem::SaveSession => self.save_then(None, window, cx),
            MenuItem::SaveSessionAs => self.save_as_then(None, window, cx),
            MenuItem::OpenRecent(i) => {
                if let Some(path) = self.file.recent.get(i).cloned() {
                    self.open_path_asking(path, window, cx);
                }
            }
            _ => {}
        }
        false
    }

    /// The editing entries: a field's text edit or command, an action, or
    /// a port's Add menu.
    fn menu_run_edit(
        &mut self,
        item: MenuItem,
        menu: &CanvasMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match item {
            MenuItem::Text(edit) => {
                self.close_menu(window, cx);
                if let MenuTarget::Field { node, field, .. } = &menu.target {
                    self.text_edit(node, field, edit, window, cx);
                }
                false
            }
            // The menu turns into the port's Add menu.
            MenuItem::AddFor => {
                if let MenuTarget::Port { node, port, output } = menu.target.clone() {
                    self.open_menu(MenuTarget::Drop { node, port, output }, menu.at, window, cx);
                }
                false
            }
            MenuItem::Action(id) => {
                self.close_menu(window, cx);
                self.run_action(id, cx);
                false
            }
            MenuItem::Field(command) => {
                if let MenuTarget::Field { node, field, .. } = &menu.target {
                    self.field_command(node, field, &command, cx);
                }
                true
            }
            _ => true,
        }
    }

    /// The panel entries: inspectors, mirrors, and showing or hiding panels.
    fn menu_run_panels(&mut self, item: MenuItem, menu: &CanvasMenu, cx: &mut Context<Self>) -> bool {
        match item {
            MenuItem::AddInspector => {
                self.add_inspector(cx);
            }
            MenuItem::TogglePanel(key) => {
                let hidden = self.panels.get(&key).is_some_and(|p| p.hidden);
                self.panels.set_hidden(&key, !hidden);
            }
            MenuItem::ToggleExtPanel(id) => self.toggle_ext_panel(&id, cx),
            MenuItem::ShowAllPanels => {
                self.panels.show_all();
                self.show_all_ext_panels();
            }
            MenuItem::HideAllPanels => {
                self.panels.hide_all();
                self.hide_all_ext_panels();
            }
            MenuItem::CloseAllPanels => {
                self.panels.close_all();
                self.hide_all_ext_panels();
            }
            MenuItem::Mirror => {
                if let MenuTarget::Node(uid) = &menu.target {
                    let target = self.selected_group().unwrap_or_else(|| uid.clone());
                    self.mirror_node(&target, cx);
                }
            }
            MenuItem::CloseMirror => {
                if let MenuTarget::Node(uid) = &menu.target {
                    let target = self.selected_group().unwrap_or_else(|| uid.clone());
                    self.close_panel(&weave_view::panels::mirror_key(&target), cx);
                }
            }
            _ => {}
        }
        true
    }

    /// The Layouts entries.
    fn menu_run_layout(&mut self, item: MenuItem, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match item {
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
                return false;
            }
            _ => {}
        }
        true
    }

    /// The group entries, and a node or group's colour.
    fn menu_run_group(
        &mut self,
        item: MenuItem,
        menu: &CanvasMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let node = match &menu.target {
            MenuTarget::Node(uid) => Some(uid.as_str()),
            _ => None,
        };
        match item {
            MenuItem::ConfigureGroup => {
                self.close_menu(window, cx);
                let group = node
                    .and_then(|uid| self.canvas.group_of(uid))
                    .and_then(|g| g["uuid"].as_str())
                    .map(str::to_string);
                if let Some(group) = group {
                    self.group_dialog_action(crate::group_dialog::GroupDialogAction::Open(group), window, cx);
                }
                return false;
            }
            MenuItem::MinimizeGroup => {
                let group = node.and_then(|uid| self.canvas.layout.group_of(uid)).map(|g| g.uid.clone());
                if let Some(group) = group {
                    let r = self.canvas.toggle_group_minimized(&group);
                    self.report(r);
                }
            }
            MenuItem::Color(c) => {
                // A member's caption when it was right-clicked showing one;
                // else the selection (a group: its own header).
                let r = match self.menus.color_member.take().filter(|_| node.is_some()) {
                    Some(m) => self.canvas.set_node_color(&m, c),
                    None => self.canvas.set_color(c),
                };
                self.report(r);
            }
            _ => {}
        }
        true
    }

    /// The View entries: theme, grid, wires and the panel accent.
    fn menu_run_view(&mut self, item: MenuItem, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match item {
            MenuItem::Theme(name) => self.choose_theme(&name, cx),
            MenuItem::LoadTheme => {
                self.close_menu(window, cx);
                self.load_theme_asking(window, cx);
                return false;
            }
            MenuItem::Grid(g) => {
                self.canvas.grid_type = g;
                self.minimap_command(crate::map::MapCommand::SaveSettings);
            }
            MenuItem::PanelAccent => {
                self.panel_accent = !self.panel_accent;
                self.minimap_command(crate::map::MapCommand::SaveSettings);
            }
            MenuItem::Wires(w) => {
                self.canvas.set_wire_style(w);
                self.minimap_command(crate::map::MapCommand::SaveSettings);
            }
            _ => {}
        }
        true
    }

    /// Ask for a theme file and load it.
    fn load_theme_asking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    }

    /// The graph entries: placing nodes and taking wires off.
    fn menu_run_graph(&mut self, item: MenuItem, menu: &CanvasMenu) -> bool {
        let r = match (item, &menu.target) {
            (MenuItem::Place(kind), _) => {
                let at = self.canvas.viewport.to_screen(menu.at);
                self.canvas.add_node(&kind, at).map(|_| ())
            }
            (MenuItem::PlaceConnected { kind, port }, MenuTarget::Drop { node, port: from, output }) => {
                self.canvas.place_connected(&kind, menu.at, (node, from, *output), &port).map(|_| ())
            }
            (MenuItem::Disconnect, MenuTarget::Port { node, port, output }) => {
                self.canvas.disconnect_port(node, port, *output).map(|_| ())
            }
            (MenuItem::DeleteWire, MenuTarget::Wire(w)) => self.canvas.remove_wire(w).map(|_| ()),
            _ => return true,
        };
        self.report(r);
        true
    }

    /// The open menu, drawn where it opened.
    pub(crate) fn menu_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        ensure_lace(&self.theme, cx);
        let rows = self.menu_rows(menu);
        let entries = lace_entries(&rows, self.menus.menu_input.as_ref(), cx);
        let s = self.canvas.viewport.to_screen(menu.at);
        let empty = match menu.target {
            MenuTarget::Drop { .. } if menu.query.is_empty() => "Nothing takes this wire",
            _ => "No nodes found",
        };
        let screen = self.screen();
        let handle = cx.entity().downgrade();
        let (hover, click) = (handle.clone(), handle);
        let canvas_menu = matches!(menu.target, MenuTarget::Canvas);
        let mut lace =
            Menu::new(SharedString::from(format!("weave-menu-{}", menu.serial)), entries, menu.nav.clone())
                .empty_text(empty)
                .min_width(160.0)
                // Scrolls past MENU_LIST, or past what a short canvas has room
                // for; the canvas menu, its search at the bottom, as tall as
                // the canvas lets it grow.
                .max_height(if canvas_menu {
                    let top = s.y.min(screen.h - CANVAS_MENU_MIN).max(0.0);
                    ((screen.h - top) as f32 - 8.0).max(96.0)
                } else {
                    (screen.h as f32 - 72.0).clamp(96.0, MENU_LIST)
                })
                .on_hover(move |path, _, cx| {
                    let path = path.to_vec();
                    let _ = hover.update(cx, |w, cx| w.menu_hover(path, cx));
                })
                .on_activate(move |path, window, cx| {
                    let path = path.to_vec();
                    let _ = click.update(cx, |w, cx| w.menu_click(path, window, cx));
                });
        if matches!(menu.target, MenuTarget::Drop { .. }) {
            lace = lace.title("Add and connect");
        }
        // The menu itself one width, its submenus their own.
        if menu.searchable() {
            lace = lace.width(SEARCH_MENU_WIDTH);
        }
        // A dropped wire's catalog keeps its search on top, over the list
        // it filters; the canvas menu's is a row of its own at the bottom.
        if let Some(input) = self.menus.menu_input.clone().filter(|_| menu.searchable() && !canvas_menu) {
            lace = lace.header(
                div()
                    .h(gpui_kit::rems(1.5))
                    .debug_selector(sel(format!("{}:search", menu.selector())))
                    .child(
                        LineEdit::new(SharedString::from(format!("{}:search:edit", menu.selector())), &input)
                            .fill(),
                    ),
            );
        }
        let focus = (!menu.searchable()).then(|| self.menus.menu_focus.clone()).flatten();
        // Opened near the canvas's right or bottom edge, it opens leftward or
        // upward, so it stays whole.
        let el = div()
            .absolute()
            // The wheel scrolls the list, not the canvas under it.
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .map(|d| {
                if s.x + MENU_ROOM.0 > screen.w {
                    d.right(px((screen.w - s.x) as f32))
                } else {
                    d.left(px(s.x as f32))
                }
            })
            // Below where it opened, else above; on a canvas too short for
            // either (a panel docked under it), as high as it goes.
            .map(|d| {
                if canvas_menu {
                    // At the click, results growing it downward; what
                    // does not fit below scrolls. Only a click in the
                    // last CANVAS_MENU_MIN px lifts it.
                    d.top(px(s.y.min(screen.h - CANVAS_MENU_MIN).max(0.0) as f32))
                } else if s.y + MENU_ROOM.1 <= screen.h {
                    d.top(px(s.y as f32))
                } else if s.y >= MENU_ROOM.1 {
                    d.bottom(px((screen.h - s.y) as f32))
                } else {
                    d.top(px((screen.h - MENU_ROOM.1).clamp(0.0, s.y) as f32))
                }
            })
            .key_context(MENU_CONTEXT)
            .when_some(focus, |d, f| d.track_focus(&f))
            .debug_selector(sel(menu.selector().into()))
            // Its own clicks are not the canvas's (which would close it).
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_action(cx.listener(|this, _: &MenuUp, _, cx| this.menu_step(-1, cx)))
            .on_action(cx.listener(|this, _: &MenuDown, _, cx| this.menu_step(1, cx)))
            .on_action(cx.listener(|this, _: &MenuEnter, window, cx| this.menu_enter(window, cx)))
            .on_action(cx.listener(|this, _: &MenuRight, _, cx| {
                this.menu_nav(cx, |nav, entries| nav.enter(entries));
            }))
            .on_action(cx.listener(|this, _: &MenuLeft, _, cx| {
                this.menu_nav(cx, |nav, _| nav.back());
            }))
            // Esc closes a submenu, then the menu.
            .on_action(cx.listener(|this, _: &MenuClose, window, cx| {
                if this.menu_nav(cx, |nav, _| nav.back()) != Some(true) {
                    this.close_menu(window, cx);
                }
            }))
            .child(lace);
        Some(el.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(label: &str) -> Row {
        Entry::new(label, MenuItem::Submenu, "").row()
    }

    #[test]
    fn separators_collapse_as_qmenu_collapses_them() {
        let rows = tidy(vec![
            Row::Separator,
            item("a"),
            Row::Separator,
            Row::Separator,
            Row::Section("S".into()),
            Row::Separator,
            item("b"),
            Row::Separator,
        ]);
        assert_eq!(rows, vec![item("a"), Row::Separator, Row::Section("S".into()), item("b")]);
    }

    #[test]
    fn an_empty_submenu_is_greyed_out() {
        let Row::Sub(e, _) = submenu("Dock Panels", "x").sub(vec![Row::Separator]) else { panic!() };
        assert!(!e.item.is_enabled());
    }
}

/// The menu controller's state: the menu's own input and focus, and where the
/// right button went down.
#[derive(Default)]
pub(crate) struct MenuController {
    pub(crate) menu_input: Option<Entity<InputState>>,
    pub(crate) menu_subscription: Option<Subscription>,
    pub(crate) menu_focus: Option<gpui_kit::FocusHandle>,
    /// Where the right button went down (a click there opens a menu).
    pub(crate) right_down: Option<Point>,
    /// The form row (node, field) the right button went down on.
    pub(crate) right_field: Option<(String, String)>,
    /// The group member whose caption the open menu's Set Header Color
    /// colours (right-clicked with its caption showing).
    pub(crate) color_member: Option<String>,
}

/// The window's menus and the actions they run: the canvas's right-click
/// menus and the catalog a dropped wire opens ([`CanvasMenu`]), the toolbar,
/// the relaunch banner, and the canvas and theme actions each of them
/// dispatches -- one undo step per action, as the Qt canvas has them.
impl WeaveWindow {
    pub fn undo(&mut self, cx: &mut Context<Self>) {
        // Undo undoes what was typed, so what was typed goes first.
        self.flush_all_edits(cx);
        let r = self.canvas.undo();
        self.report(r);
        self.refresh_title(cx);
        cx.notify();
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.flush_all_edits(cx);
        let r = self.canvas.redo();
        self.report(r);
        self.refresh_title(cx);
        cx.notify();
    }

    pub fn evaluate(&mut self, cx: &mut Context<Self>) {
        // `graph.start` reads the graph's values: the pending ones count.
        self.flush_all_edits(cx);
        let r = self.canvas.evaluate();
        self.report(r);
        self.refresh_title(cx);
        cx.notify();
    }

    pub fn fit(&mut self, cx: &mut Context<Self>) {
        let screen = self.screen();
        self.canvas.fit(screen);
        cx.notify();
    }

    pub fn arrange(&mut self, cx: &mut Context<Self>) {
        let r = self.canvas.arrange();
        self.report(r);
        cx.notify();
    }

    pub fn toggle_wires(&mut self, cx: &mut Context<Self>) {
        let next = self.canvas.wire_style.next();
        self.canvas.set_wire_style(next);
        self.minimap_command(crate::map::MapCommand::SaveSettings);
        cx.notify();
    }

    pub fn copy(&mut self, cx: &mut Context<Self>) {
        let r = self.canvas.copy();
        self.report(r);
        cx.notify();
    }

    /// Paste the copy beside the selection's place (or the view's corner).
    pub fn paste(&mut self, cx: &mut Context<Self>) {
        let at = self
            .canvas
            .selection
            .iter()
            .filter_map(|u| self.canvas.graph.nodes.get(u))
            .map(|n| Point::new(n.pos.0 + 40.0, n.pos.1 + 40.0))
            .next()
            .unwrap_or_else(|| self.canvas.viewport.to_world(Point::new(40.0, 40.0)));
        let r = self.canvas.paste(at);
        self.report(r);
        cx.notify();
    }

    pub fn delete(&mut self, cx: &mut Context<Self>) {
        let r = self.canvas.remove_selected();
        self.report(r);
        cx.notify();
    }

    /// Run the canvas command *id* (`weave_view::actions`): what its key,
    /// its menu entry and its toolbar button do. `false` for an unknown id.
    pub fn run_action(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        match id {
            actions::UNDO => self.undo(cx),
            actions::REDO => self.redo(cx),
            actions::COPY => self.copy(cx),
            actions::PASTE => self.paste(cx),
            actions::DELETE => self.delete(cx),
            actions::EVALUATE => self.evaluate(cx),
            actions::RUN => {
                let r = self.canvas.run_selected();
                self.report(r);
            }
            actions::FIT => self.fit(cx),
            actions::ARRANGE => self.arrange(cx),
            actions::WIRE_STYLE => self.toggle_wires(cx),
            actions::DUPLICATE => {
                let r = self.canvas.duplicate();
                self.report(r);
            }
            actions::SELECT_ALL => self.canvas.select_all(),
            actions::GROUP => {
                let r = self.canvas.group_selected();
                self.report(r);
            }
            actions::UNGROUP => {
                let r = self.canvas.ungroup_selected();
                self.report(r);
            }
            actions::RESET_ZOOM => {
                let screen = self.screen();
                self.canvas.reset_zoom(screen);
            }
            actions::FOCUS => {
                let screen = self.screen();
                self.canvas.focus_selection(screen);
            }
            actions::GRID_TYPE => {
                self.canvas.grid_type = self.canvas.grid_type.next();
                self.minimap_command(crate::map::MapCommand::SaveSettings);
            }
            actions::GRID_SNAP => {
                self.canvas.grid_snap = !self.canvas.grid_snap;
                self.minimap_command(crate::map::MapCommand::SaveSettings);
            }
            actions::CANCEL => {
                self.canvas.cancel();
                self.menu = None;
                self.menus.menu_input = None;
                self.menus.menu_subscription = None;
            }
            id => match actions::LAYOUTS.iter().position(|l| *l == id) {
                Some(i) => return self.apply_layout_at(i, cx),
                None => return false,
            },
        }
        cx.notify();
        true
    }

    /// The menu a right-click at the canvas point *p* opens: a node's (it
    /// becomes the selection unless it is in it), a port's, a wire's, or
    /// the canvas's own.
    pub fn context_menu(&mut self, p: Point, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.canvas.viewport.to_world(p);
        // Pressed on a form row: that field's own menu.
        if let Some((node, field)) = self.menus.right_field.take()
            && crate::inspector_pane::menu_field(&self.canvas, &self.extensions, &node, &field).is_some()
        {
            let can_paste = cx.read_from_clipboard().and_then(|c| c.text()).is_some_and(|t| !t.is_empty());
            let text = self.edits.inputs.get(&FieldKey::node(&node, &field)).map(|state| {
                let s = state.read(cx);
                let caps = s.context_menu_capabilities();
                menu::TextBox {
                    editable: caps.is_editable(),
                    copyable: caps.is_copyable(),
                    has_text: !s.value().is_empty(),
                }
            });
            let row = self.inspector.selected_path(&node, &field, cx);
            self.open_menu(MenuTarget::Field { node, field, can_paste, text, row }, at, window, cx);
            return;
        }
        // On a group member with its caption showing (not on the group's
        // own header): Set Header Color colours that member's caption.
        self.menus.color_member = match self.canvas.hit(p) {
            weave_view::Hit::Node { uid, .. } => self
                .canvas
                .layout
                .group_of(&uid)
                .filter(|g| g.spec.captions && !g.minimized && !g.header.contains(at))
                .map(|_| uid),
            _ => None,
        };
        let target = match self.canvas.hit(p) {
            weave_view::Hit::Port { node, name, output } => MenuTarget::Port { node, port: name, output },
            weave_view::Hit::Node { uid, .. } => {
                if !self.canvas.selection.contains(&uid) {
                    self.canvas.selection = self.canvas.layout.whole_groups([uid.clone()]);
                }
                MenuTarget::Node(uid)
            }
            weave_view::Hit::Wire(w) => MenuTarget::Wire(w),
            // A group's frame: its members' menu (Qt's group is one node,
            // with a node's menu).
            weave_view::Hit::Group(g) => {
                let members: Vec<String> = self
                    .canvas
                    .graph
                    .groups
                    .iter()
                    .find(|s| s["uuid"].as_str() == Some(g.as_str()))
                    .and_then(|s| s["members"].as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|m| m.as_str().map(str::to_string))
                    .collect();
                match members.first().cloned() {
                    Some(first) => {
                        self.canvas.selection = members.into_iter().collect();
                        MenuTarget::Node(first)
                    }
                    None => MenuTarget::Canvas,
                }
            }
            _ => MenuTarget::Canvas,
        };
        self.open_menu(target, at, window, cx);
    }

    /// Give the canvas the keyboard (a click on it, a toolbar button).
    pub fn focus_canvas(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        window.focus(&focus, cx);
    }

    /// Run a field menu entry on (*uid*, *name*): an edit (one `param.set`),
    /// or the clipboard.
    pub fn field_command(&mut self, uid: &str, name: &str, command: &FieldCommand, cx: &mut Context<Self>) {
        let Some((field, default)) =
            crate::inspector_pane::menu_field(&self.canvas, &self.extensions, uid, name)
        else {
            return;
        };
        if *command == FieldCommand::CopyValue {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(field_menu::copy_text(&field)));
            return;
        }
        if let FieldCommand::CopyPath(path) = command {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(path.clone()));
            return;
        }
        if let (FieldCommand::SetAccess { .. }, Widget::PermissionTree { scope }) = (command, &field.widget) {
            // Repainted in place, as a click is, so the opened folders stay
            // open; then committed like one.
            let Some(value) = field_menu::apply(&field, command, default.as_ref(), None) else { return };
            let ceiling = scope.ceiling.clone();
            let slots: Vec<_> =
                self.inspector.item_views.keys().filter(|k| k.is_field(uid, name)).cloned().collect();
            for slot in &slots {
                let Some(held) = self.inspector.item_views.get_mut(slot) else { continue };
                let (values, live, model) = (held.values.clone(), held.live, held.model.clone());
                held.shown = value.clone();
                model.update(cx, |m, cx| {
                    paint_permissions(m, &values, &value, ceiling.as_ref(), live);
                    cx.notify();
                });
            }
            if value != field.value {
                self.edit_field(uid, &field, value, cx);
            }
            cx.notify();
            return;
        }
        let clipboard = cx.read_from_clipboard().and_then(|c| c.text());
        match field_menu::apply(&field, command, default.as_ref(), clipboard.as_deref()) {
            Some(value) if value != field.value => self.edit_field(uid, &field, value, cx),
            Some(_) => {}
            None if *command == FieldCommand::PasteValue => {
                self.status = Some(format!("{name}: the clipboard holds no value for it"));
                cx.notify();
            }
            None => {}
        }
    }

    pub(crate) fn toolbar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let style = format!("Wires: {}", self.canvas.wire_style.label());
        div()
            .h(px(TOOLBAR))
            .w_full()
            .flex()
            .gap_2()
            .items_center()
            .px_2()
            .bg(cx.theme().title_bar)
            .text_color(cx.theme().foreground)
            .border_b_1()
            .border_color(cx.theme().border)
            .child(self.file_tool(cx))
            .child(tool(&self.theme, "undo", "Undo", |w, cx| w.undo(cx), cx))
            .child(tool(&self.theme, "redo", "Redo", |w, cx| w.redo(cx), cx))
            .child(tool(&self.theme, "evaluate", "Evaluate", |w, cx| w.evaluate(cx), cx))
            .child(tool(&self.theme, "fit", "Fit", |w, cx| w.fit(cx), cx))
            .child(tool(&self.theme, "arrange", "Arrange", |w, cx| w.arrange(cx), cx))
            .child(tool(&self.theme, "wires", &style, |w, cx| w.toggle_wires(cx), cx))
            .child(tool(&self.theme, "copy", "Copy", |w, cx| w.copy(cx), cx))
            .child(tool(&self.theme, "paste", "Paste", |w, cx| w.paste(cx), cx))
            .child(tool(&self.theme, "delete", "Delete", |w, cx| w.delete(cx), cx))
            .child(tool(
                &self.theme,
                "theme",
                &format!("Theme: {}", self.theme.lace),
                |w, cx| w.next_palette(cx),
                cx,
            ))
            .child(tool(
                &self.theme,
                "geometry",
                if self.theme.neo { "Neo" } else { "Basic" },
                |w, cx| w.toggle_geometry(cx),
                cx,
            ))
            .child(SharedString::from(format!(
                "rev {}{}",
                self.canvas.graph.revision,
                if self.unsaved() { " *" } else { "" }
            )))
            .children(self.status.clone().map(|s| {
                div()
                    .text_color(cx.theme().danger)
                    .debug_selector(sel("status".into()))
                    .child(SharedString::from(s))
            }))
            .into_any_element()
    }

    /// The toolbar over the dock.
    /// §17.3's relaunch banner: what an agent asked for, and the two answers a
    /// person has — **Restart** and **Not now**. Drawn above the dock while
    /// [`WeaveWindow::relaunch_banner`] is set; Weave never restarts on its own
    /// (D79).
    pub(crate) fn relaunch_banner_element(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let reason = self.relaunch_banner.clone()?;
        ensure_lace(&self.theme, cx);
        let handle = cx.entity().downgrade();
        let restart =
            banner_button("banner:relaunch:restart", "Restart", handle.clone(), |w| w.accept_relaunch());
        let dismiss =
            banner_button("banner:relaunch:dismiss", "Not now", handle, |w| w.dismiss_relaunch_banner());
        Some(
            div()
                .id("banner:relaunch")
                .debug_selector(sel("banner:relaunch".into()))
                .w_full()
                .flex()
                .gap_2()
                .items_center()
                .px_2()
                .py_1()
                .bg(cx.theme().title_bar)
                .text_color(cx.theme().foreground)
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .flex_1()
                        .child(SharedString::from(format!("An agent asks to restart Weave: {reason}"))),
                )
                .child(restart)
                .child(dismiss)
                .into_any_element(),
        )
    }

    /// Draw every widget, menu and panel at central font scale *scale*
    /// (clamped to Lace's range), and keep it in the settings. The canvas's
    /// nodes draw their text at it too, times the zoom, their rows grown
    /// to fit.
    pub fn set_font_scale(&mut self, scale: f32, cx: &mut gpui_kit::App) {
        let (lo, hi) = lace_widgets::FONT_SCALE_RANGE;
        let scale = scale.clamp(lo, hi);
        lace_widgets::set_font_scale(scale, cx);
        if self.font_scale != scale {
            self.font_scale = scale;
            self.canvas.set_metrics(metrics_for(&self.theme, scale));
            // Rows and bodies grow with it, so their measures do too.
            self.install_measures();
            self.minimap_command(crate::map::MapCommand::SaveSettings);
        }
    }

    /// Draw in theme *name* (`dark`, `dark_neo`, ...; see
    /// [`theme::theme_names`]): the canvas and the kit chrome, which
    /// `lace-gpui` skins from the same Lace palette. `false` for a name
    /// that is not one of the sixteen.
    pub fn set_theme(&mut self, name: &str, cx: &mut gpui_kit::App) -> bool {
        let file = self.file_themes.iter().find(|t| t.name == name).cloned();
        let Some(theme) = file.or_else(|| NodeTheme::by_name(name)) else { return false };
        lace_gpui::skin::apply_spec(&theme.chrome, cx);
        lace_widgets::install(
            lace_widgets::LaceStyle::new(&theme.chrome, &lace_gpui::engine::build(&theme.chrome)),
            cx,
        );
        if self.font.is_none() {
            let installed = cx.text_system().all_font_names();
            self.font =
                NODE_FONTS.iter().find(|f| installed.iter().any(|n| n == *f)).map(|f| SharedString::from(*f));
        }
        self.canvas.set_metrics(metrics_for(&theme, self.font_scale));
        self.theme = theme;
        self.install_measures();
        self.restyle_dock(cx);
        true
    }

    /// Every theme the window can draw in: the sixteen, then those loaded
    /// from files.
    pub fn theme_names(&self) -> Vec<String> {
        let mut names: Vec<String> = theme::theme_names();
        for t in &self.file_themes {
            if !names.contains(&t.name) {
                names.push(t.name.clone());
            }
        }
        names
    }

    /// Load the theme file at *path* (see [`theme_file`]), draw in it and
    /// keep it for later sessions; its name, or why not.
    pub fn load_theme_file(
        &mut self,
        path: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let theme = theme_file::load(path)?;
        let name = theme.name.clone();
        self.file_themes.retain(|t| t.name != name);
        self.file_themes.push(theme);
        if !self.theme_files.iter().any(|p| p == path) {
            self.theme_files.push(path.to_path_buf());
        }
        self.set_theme(&name, cx);
        self.minimap_command(crate::map::MapCommand::SaveSettings);
        cx.notify();
        Ok(name)
    }

    /// Draw in theme *name*, as a menu picks it, and keep the choice.
    pub fn choose_theme(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.set_theme(name, cx) {
            self.minimap_command(crate::map::MapCommand::SaveSettings);
        }
        cx.notify();
    }

    /// The next Lace palette, on the same geometry.
    pub fn next_palette(&mut self, cx: &mut Context<Self>) {
        let names = theme::BASIC_NAMES;
        let i = names.iter().position(|n| *n == self.theme.lace).map_or(0, |i| (i + 1) % names.len());
        let name = if self.theme.neo { format!("{}_neo", names[i]) } else { names[i].to_string() };
        self.set_theme(&name, cx);
        cx.notify();
    }

    /// Basic <-> Neo, on the same palette.
    pub fn toggle_geometry(&mut self, cx: &mut Context<Self>) {
        let name = if self.theme.neo { self.theme.lace.clone() } else { format!("{}_neo", self.theme.lace) };
        self.set_theme(&name, cx);
        cx.notify();
    }
}

/// A toolbar button labelled *label* that runs *on* on the window, then
/// gives the canvas the keyboard back.
fn tool(
    theme: &crate::theme::NodeTheme,
    id: &str,
    label: &str,
    on: impl Fn(&mut WeaveWindow, &mut Context<WeaveWindow>) + 'static,
    cx: &mut Context<WeaveWindow>,
) -> AnyElement {
    let handle = cx.entity().downgrade();
    let button =
        crate::push_button(theme, format!("tool:{id}"), label, true, cx).on_click(move |window, cx| {
            let _ = handle.update(cx, |w, cx| {
                on(w, cx);
                w.focus_canvas(window, cx);
            });
        });
    div().debug_selector(sel(format!("tool:{id}"))).child(button).into_any_element()
}

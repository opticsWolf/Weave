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
//! The notes in the window's corner and the relaunch banner are drawn here
//! too, by [`Notices`].
//!
//! None of it changes the window. The rows are built from a read-only
//! [`MenuSnapshot`] of it; the open menu's own state (its place, search
//! field and focus) is [`MenuController`]'s; and what an entry, a key or a
//! button asks for is a typed [`MenuCommand`] the window runs through
//! `WeaveWindow::dispatch_menu_command`, which commits what an editor still
//! holds first (`09` §A5.2).

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::chart_view::{ChartMenuCommand, ChartMenuInfo};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{AnyElement, Context, Entity, MouseButton, SharedString, Window, div, px};
use lace_widgets::ActiveStyle as _;
use lace_widgets::controls::{
    Activation, Alert, Icon, LineEdit, Menu, MenuAction, MenuEntry, MenuHover, MenuNav, MenuWait, Slider,
    Tone, ToolButton,
};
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
        bindings.push(crate::key_binding(cx, "up", MenuUp, context));
        bindings.push(crate::key_binding(cx, "down", MenuDown, context));
        bindings.push(crate::key_binding(cx, "enter", MenuEnter, context));
        bindings.push(crate::key_binding(cx, "escape", MenuClose, context));
    }
    bindings.push(crate::key_binding(cx, "left", MenuLeft, MENU_CONTEXT));
    bindings.push(crate::key_binding(cx, "right", MenuRight, MENU_CONTEXT));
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
    /// A form field (`weave_view::field_menu`); *can_paste*: the clipboard
    /// held text when it opened; *text*: its text box, if it has one;
    /// *row*: a permission tree's selected path, if any; *without*: its value
    /// without the graph point it opened on; *place*: where it was clicked,
    /// `node` or a panel's key (its text box is that place's).
    Field {
        node: String,
        field: String,
        place: String,
        can_paste: bool,
        text: Option<TextBox>,
        row: Option<String>,
        without: Option<J>,
    },
    /// A chart display field (line, scatter, bar, histogram, heatmap, box, or
    /// legacy plot), with its read-only menu snapshot.
    Chart { node: String, field: String, place: String, info: ChartMenuInfo },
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
    /// Give the target field this value.
    SetField(J),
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
    /// Lace's modern look, on or off.
    ModernLook,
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
    /// Open the Plugins dialog.
    Plugins,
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
    /// A chart menu entry, on the target chart.
    Chart(ChartMenuCommand),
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
    /// Two overlapping dots in the icon column: a theme's main colour and,
    /// over it, its highlight colour.
    pub dots: Option<[gpui_kit::Hsla; 2]>,
    /// A node icon's SVG, in the icon column: a kind's own, or its
    /// first-party plugin's.
    pub node_icon: Option<Rc<[u8]>>,
    /// What it does, shown on hover: a kind's summary, on a row placing one.
    pub tooltip: Option<String>,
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
            dots: None,
            node_icon: None,
            tooltip: None,
        }
    }

    fn node_icon(mut self, svg: Option<Rc<[u8]>>) -> Self {
        self.node_icon = svg;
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

    fn dots(mut self, dots: Option<[gpui_kit::Hsla; 2]>) -> Self {
        self.dots = dots;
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
/// *field* is the search field.
fn lace_entries(
    rows: &[Row],
    field: Option<&SearchField>,
    emit: &MenuEmitter,
    cx: &gpui_kit::App,
) -> Vec<MenuEntry> {
    let border = cx.theme().border;
    rows.iter()
        .map(|row| match row {
            Row::Separator => MenuEntry::Separator,
            Row::Section(t) => MenuEntry::section(t.clone()),
            Row::FontSize(scale) => {
                font_size_row(*scale, lace_widgets::icons::named("text-size", cx), emit.clone())
            }
            Row::Search(selector) => {
                search_row(selector.clone(), field, lace_widgets::icons::named("search", cx))
            }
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
                if let Some(text) = &e.tooltip {
                    a = a.tooltip(text.clone());
                }
                if let Some(stem) = e.icon {
                    a = a.icon_named(stem, cx);
                }
                if let Some(svg) = e.node_icon.clone() {
                    // Tinted like the item's text, as Qt's `for_menu` tints
                    // to the body text colour.
                    a = a.icon(Rc::new(move |c: gpui_kit::Hsla| {
                        gpui_kit::svg()
                            .data(&svg)
                            .size(menu_px(lace_widgets::icons::SIZE))
                            .text_color(c)
                            .into_any_element()
                    }));
                }
                if let Some(dots) = e.dots {
                    a = a.icon(two_dots(dots));
                }
                if let Some(c) = e.swatch {
                    a = a.icon(Rc::new(move |_: gpui_kit::Hsla| {
                        div()
                            .size(menu_px(12.0))
                            .rounded_sm()
                            .bg(c)
                            .border_1()
                            .border_color(border)
                            .into_any_element()
                    }));
                }
                match row {
                    Row::Sub(_, rows) => MenuEntry::submenu(a, lace_entries(rows, field, emit, cx)),
                    _ => MenuEntry::action(a),
                }
            }
        })
        .collect()
}

/// *size* px at the default font size, growing with it as a menu's text does.
fn menu_px(size: f32) -> gpui_kit::Rems {
    gpui_kit::rems(size / 16.0)
}

/// Two overlapping dots, the second over the first, each with a thin rim
/// that shows it on a menu of its own colour.
fn two_dots(dots: [gpui_kit::Hsla; 2]) -> Icon {
    const DOT: f32 = 10.0;
    Rc::new(move |ink: gpui_kit::Hsla| {
        let dot = |c: gpui_kit::Hsla| {
            div()
                .absolute()
                .top(menu_px((lace_widgets::icons::SIZE - DOT) / 2.0))
                .size(menu_px(DOT))
                .rounded_full()
                .bg(c)
                .border_1()
                .border_color(ink.opacity(0.45))
        };
        div()
            .relative()
            .size(menu_px(lace_widgets::icons::SIZE))
            .child(dot(dots[0]).left_0())
            .child(dot(dots[1]).right_0())
            .into_any_element()
    })
}

/// The font size row: its *icon* and name, a slider over the central font scale in
/// percent (steps of 5) and the percentage. It works live: the menu itself
/// grows and shrinks as it moves.
fn font_size_row(scale: f32, icon: Option<Icon>, emit: MenuEmitter) -> MenuEntry {
    use lace_widgets::controls::container::{MENU_INSET, MENU_LEAD};
    MenuEntry::widget((240.0 + MENU_LEAD) * scale, move |_, cx| {
        let style = cx.lace().clone();
        let (lo, hi) = lace_widgets::FONT_SCALE_RANGE;
        let pct = (scale * 100.0).round();
        let emit = emit.clone();
        let muted =
            lace_widgets::style::hsla(lace_widgets::style::paint::muted(&style, lace_widgets::State::NORMAL));
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .h(px(style.control_height + 4.0))
            .pl(px(MENU_INSET))
            .pr(px(8.0))
            .text_size(px(style.font_size))
            .debug_selector(sel("menu:font-size".into()))
            // Icon and name in line with the entries above.
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .w(px(MENU_LEAD * scale))
                            .flex()
                            .justify_center()
                            .children(icon.as_ref().map(|icon| icon(cx.theme().foreground))),
                    )
                    .child("Font Size"),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Slider::new("menu:font-size:slider", pct as f64)
                        .range((lo * 100.0) as f64, (hi * 100.0) as f64)
                        .steps(5.0, 25.0)
                        .on_change(move |v, window, cx| {
                            let s = ((v / 5.0).round() * 5.0 / 100.0) as f32;
                            emit.emit(MenuCommand::Style(StyleCommand::FontScale(s)), window, cx);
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

/// A menu's search field.
struct SearchField {
    input: Entity<InputState>,
    /// Where the canvas menu it is a row of was last drawn (window px): a
    /// search opens there, in the menu's place.
    at: Rc<Cell<Option<gpui_kit::Point<gpui_kit::Pixels>>>>,
    _changes: Subscription,
}

impl SearchField {
    fn new(window: &mut Window, cx: &mut Context<WeaveWindow>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search nodes…"));
        let changes =
            cx.subscribe_in(&input, window, |this: &mut WeaveWindow, state, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::Change) {
                    let text = state.read(cx).value().to_string();
                    this.dispatch_menu_command(MenuCommand::Menu(MenuOp::Query(text)), window, cx);
                }
            });
        SearchField { input, at: Rc::default(), _changes: changes }
    }
}

/// The search field's row: the field across the menu, the keyboard's from
/// the moment the menu opens (Up, Down and Enter still move through the
/// menu and pick from it).
fn search_row(selector: String, field: Option<&SearchField>, icon: Option<Icon>) -> MenuEntry {
    let field = field.map(|f| f.input.clone());
    MenuEntry::widget(0.0, move |_, _| {
        let Some(input) = field.clone() else { return div().into_any_element() };
        div()
            .px(px(4.0))
            .py(px(2.0))
            .child(
                div()
                    .h(gpui_kit::rems(1.5))
                    .debug_selector(sel(format!("{selector}:search")))
                    .child(search_edit(&selector, &input, icon.clone())),
            )
            .into_any_element()
    })
}

/// A menu's search field over *input*, the magnifier *icon* in front.
fn search_edit(selector: &str, input: &Entity<InputState>, icon: Option<Icon>) -> LineEdit {
    let edit = LineEdit::new(SharedString::from(format!("{selector}:search:edit")), input).fill();
    match icon {
        Some(icon) => edit.icon(icon),
        None => edit,
    }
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
    /// Where it opened in the window, for a menu of a panel: it is drawn over
    /// the whole window, not in the canvas.
    pub over: Option<Point>,
    /// What its search field holds.
    pub query: String,
    /// Where the canvas menu's results open (window px): where the menu was.
    found_at: Option<gpui_kit::Point<gpui_kit::Pixels>>,
    /// Its open submenus and current entries.
    pub nav: MenuNav,
    /// Which opening this is.
    serial: usize,
}

impl CanvasMenu {
    /// What it says when nothing matches.
    fn empty_text(&self) -> &'static str {
        match self.target {
            MenuTarget::Drop { .. } if self.query.is_empty() => "Nothing takes this wire",
            _ => "No nodes found",
        }
    }

    /// Whether it is a search field over a list of nodes: a dropped wire's
    /// catalog, and the canvas menu while something is typed into it.
    pub fn lists_nodes(&self) -> bool {
        match self.target {
            MenuTarget::Canvas => !self.query.trim().is_empty(),
            MenuTarget::Drop { .. } => true,
            _ => false,
        }
    }

    /// How tall its list grows before it scrolls, in a window *window* px
    /// high with rows of *row* px: LISTED nodes, or a menu's every entry as
    /// long as the window has room.
    fn max_height(&self, window: f32, row: f32) -> f32 {
        let room = (window - 2.0 * MENU_MARGIN).max(96.0);
        if self.lists_nodes() { (LISTED as f32 * row).min(room - 2.0 * row) } else { room }
    }

    pub fn new(target: MenuTarget, at: Point) -> Self {
        CanvasMenu {
            target,
            at,
            over: None,
            query: String::new(),
            found_at: None,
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

/// Room left between a menu and the window's edges, px.
const MENU_MARGIN: f32 = 8.0;

/// The canvas menu's (and a dropped wire's) width, px: one width however
/// its results come and go, at a font size of 100 %.
const SEARCH_MENU_WIDTH: f32 = 330.0;

/// How many nodes a search shows at once; it scrolls to the others.
const LISTED: usize = 12;

/// How many nodes a search finds.
const RESULTS: usize = 100;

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
        actions::INVERT_SELECTION => "arrows-shuffle",
        actions::COPY => "copy",
        actions::PASTE => "clipboard",
        actions::GROUP => "stack-2",
        actions::UNGROUP => "stack-pop",
        actions::EVALUATE => "refresh",
        actions::RUN => "player-play",
        actions::FIT => "zoom-scan",
        actions::RESET_ZOOM => "restore",
        actions::ARRANGE => "layout-distribute-vertical",
        actions::FOCUS => "fit-to-content",
        actions::GRID_SNAP => "snapping",
        actions::ALIGN => "align",
        actions::WIRE_STYLE => "trace",
        _ => return None,
    })
}

/// A grid's icon.
fn grid_icon(grid: GridType) -> &'static str {
    match grid {
        GridType::None => "square",
        GridType::Lines => "grid-4x4",
        GridType::Dots => "grid-dots",
        GridType::LinesAccent => "grid-lines-accent",
        GridType::DotsAccent => "grid-dots-accent",
    }
}

/// A wire style's icon: the shape it draws.
fn wire_icon(style: WireStyle) -> &'static str {
    match style {
        WireStyle::Curve => "wire-curve",
        WireStyle::Straight => "line",
        WireStyle::Angular => "wire-angular",
        WireStyle::Orthogonal => "wire-routed",
    }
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

// ---------------------------------------------------------------------------
// What the menus ask the window for.

/// A move through, or a change to, the open menu: its own state, which
/// [`MenuController`] keeps.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuOp {
    /// Open a menu on *target* at the world point *at*; a searchable one
    /// takes the keyboard in its field, another in itself.
    Open { target: MenuTarget, at: Point },
    /// Open a menu on *target* at the window point *over*: a panel's.
    OpenOver { target: MenuTarget, over: Point },
    /// Close the open menu and give the canvas the keyboard back.
    Close,
    /// The search field now holds this.
    Query(String),
    /// Up (-1) or Down (1): the next entry that can run, wrapping.
    Step(isize),
    /// The pointer entered the entry at this path.
    Hover(Vec<usize>),
    /// The pointer has been on an entry for a while: its submenu opens (or
    /// another's closes).
    Settle(MenuWait),
    /// A click on the entry at this path: open its submenu, or run it.
    Click(Vec<usize>),
    /// Enter: open the current entry's submenu, or run it.
    Enter,
    /// Left: close the innermost submenu.
    Left,
    /// Right: open the current entry's submenu.
    Right,
    /// Esc: close a submenu, then the menu.
    Escape,
    /// Run the open menu's entry at this path.
    Run(Vec<usize>),
}

/// The session file's commands.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionCommand {
    New,
    Open,
    Save,
    SaveAs,
    /// Open this (recent) file.
    OpenPath(std::path::PathBuf),
}

/// The dock's panels.
#[derive(Clone, Debug, PartialEq)]
pub enum PanelCommand {
    /// A new inspector, following the selection.
    AddInspector,
    /// Show panel *key* if hidden, else hide it.
    Toggle(String),
    /// Show extension dock panel *id* if closed, else hide it.
    ToggleExt(String),
    ShowAll,
    HideAll,
    CloseAll,
    /// The node's (or group's) own panel, shown or made.
    Mirror(String),
    /// Close the node's (or group's) own panel.
    CloseMirror(String),
}

/// The session layouts.
#[derive(Clone, Debug, PartialEq)]
pub enum LayoutCommand {
    /// Apply the Nth layout.
    Apply(usize),
    /// Keep the panels as a new layout.
    Add,
    /// Keep the panels over the active layout.
    Replace,
    /// Rename, reorder, duplicate or remove layouts.
    Manage,
}

/// The node groups, and the header colours.
#[derive(Clone, Debug, PartialEq)]
pub enum GroupCommand {
    /// Open group *uuid*'s Configure Group dialog.
    Configure(String),
    /// Minimize group *uid* to its header, or open it.
    ToggleMinimized(String),
    /// Give *member*'s caption (else the selection) this header colour
    /// (`None`: the theme's own).
    Color { member: Option<String>, color: Option<i64> },
}

/// How the window draws: theme, font size, grid, wires.
#[derive(Clone, Debug, PartialEq)]
pub enum StyleCommand {
    /// Draw in this theme, and keep the choice.
    Theme(String),
    /// Ask for a theme file and load it.
    LoadThemeAsking,
    /// Load this theme file, draw in it and keep it.
    LoadThemeFile(std::path::PathBuf),
    /// Draw this grid.
    Grid(GridType),
    /// Draw panels' widgets in their node's header colour, or not.
    PanelAccent,
    /// Lace's modern look, on or off.
    ModernLook,
    /// Draw wires this way.
    Wires(WireStyle),
    /// The central font scale.
    FontScale(f32),
    /// The next Lace palette, on the same geometry.
    NextPalette,
}

/// Placing nodes and taking wires off.
#[derive(Clone, Debug, PartialEq)]
pub enum GraphCommand {
    /// Place a node of *kind* at the canvas point *at*.
    Place { kind: String, at: Point },
    /// Place a node of *kind* at the world point *at*, wired through its
    /// *port* to (node, port, output) *from*.
    PlaceConnected { kind: String, port: String, at: Point, from: (String, String, bool) },
    /// Remove a port's wires.
    Disconnect { node: String, port: String, output: bool },
    /// Remove a wire.
    DeleteWire(WireView),
}

/// What a menu, a note or the relaunch banner asks the window to do.
/// The window runs each through [`WeaveWindow::dispatch_menu_command`], which
/// first commits what an editor still holds (`09` §A5.2); the menus never
/// change the window themselves.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuCommand {
    /// The open menu's own state.
    Menu(MenuOp),
    /// A canvas command (`weave_view::actions`): what its key, its menu entry
    /// and its toolbar button do.
    Action(&'static str),
    /// The menu a right-click at the canvas point opens.
    ContextMenu(Point),
    /// The menu a right-click in a panel at the window point *at* opens: the
    /// pressed field's, or that of the node or group *shown* there.
    PanelMenu {
        shown: String,
        at: Point,
    },
    /// Give the canvas the keyboard.
    FocusCanvas,
    /// A field menu entry on (*uid*, *name*).
    Field {
        uid: String,
        name: String,
        command: FieldCommand,
    },
    /// A chart menu entry on (*uid*, *name*) at *place*.
    Chart {
        uid: String,
        name: String,
        place: String,
        command: ChartMenuCommand,
        pointer_text: Option<String>,
    },
    /// A new value for field (*uid*, *name*).
    SetField {
        uid: String,
        name: String,
        value: J,
    },
    /// An edit of field (*uid*, *name*)'s text box at *place* (`node`, or a
    /// panel's key).
    Text {
        uid: String,
        name: String,
        place: String,
        edit: TextEdit,
    },
    Session(SessionCommand),
    Panel(PanelCommand),
    Layout(LayoutCommand),
    Group(GroupCommand),
    Style(StyleCommand),
    Graph(GraphCommand),
    /// Open the Plugins dialog.
    Plugins,
    /// Put a note away.
    Dismiss(Note),
    /// The relaunch banner's answers: Restart, or Not now.
    Relaunch {
        restart: bool,
    },
}

/// The notes the window shows in its corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Note {
    /// The last refusal or failure.
    Status,
    /// Plugins wait for a person's OK.
    Plugins,
}

/// Sends [`MenuCommand`]s to the window from the menus' own handlers.
#[derive(Clone)]
pub(crate) struct MenuEmitter(gpui_kit::WeakEntity<WeaveWindow>);

impl MenuEmitter {
    pub(crate) fn of(cx: &Context<WeaveWindow>) -> Self {
        MenuEmitter(cx.weak_entity())
    }

    pub(crate) fn emit(&self, command: MenuCommand, window: &mut Window, cx: &mut gpui_kit::App) {
        let _ = self.0.update(cx, |w, cx| w.dispatch_menu_command(command, window, cx));
    }

    fn emit_in(&self, command: MenuCommand, cx: &mut gpui_kit::AsyncWindowContext) {
        let _ = self.0.update_in(cx, |w, window, cx| w.dispatch_menu_command(command, window, cx));
    }
}

// ---------------------------------------------------------------------------
// The rows, from a read-only view of the window.

/// What the menus are built from: the window's state, read only.
pub struct MenuSnapshot<'a> {
    pub(crate) canvas: &'a CanvasView<crate::SharedClient>,
    pub(crate) theme: &'a NodeTheme,
    pub(crate) file_themes: &'a [NodeTheme],
    pub(crate) recent: &'a [std::path::PathBuf],
    pub(crate) panels: &'a weave_view::panels::Panels,
    pub(crate) extensions: &'a weave_gpui_ext::ExtensionRegistry,
    pub(crate) ext_open: &'a std::collections::BTreeMap<String, bool>,
    pub(crate) panel_accent: bool,
    pub(crate) modern_look: bool,
    pub(crate) font_scale: f32,
    /// How many things the selection is (`WeaveWindow::selection_units`).
    pub(crate) selection_units: usize,
    /// The group the selection is, if just one (`WeaveWindow::selected_group`).
    pub(crate) selected_group: Option<String>,
}

impl<'a> MenuSnapshot<'a> {
    /// A read-only view of window *w*.
    pub fn of(w: &'a WeaveWindow) -> Self {
        MenuSnapshot {
            canvas: &w.canvas,
            theme: &w.style.theme,
            file_themes: &w.style.file_themes,
            recent: &w.file.recent,
            panels: &w.panels,
            extensions: &w.extensions,
            ext_open: &w.docks.ext_open,
            panel_accent: w.style.panel_accent,
            modern_look: w.style.modern_look,
            font_scale: w.style.font_scale,
            selection_units: DockHost::selection_units(&w.canvas),
            selected_group: DockHost::selected_group(&w.canvas),
        }
    }

    /// The canvas command *id* as an entry, labelled for *count* nodes.
    fn command(&self, id: &'static str, count: usize) -> Entry {
        let hint = actions::action(id).and_then(|a| a.keys.first()).map(|k| key_hint(k)).unwrap_or_default();
        // Paste with nothing copied is greyed out, as in Qt.
        let item = MenuItem::Action(id).enabled_if(id != actions::PASTE || self.canvas.copied.is_some());
        let mut e = Entry::new(actions::label_for(id, count), item, format!("menu:{id}")).hint(hint);
        e.icon = command_icon(id);
        e
    }

    /// The File menu: what opens a file, a line, what writes one.
    fn file_rows(&self) -> Vec<Row> {
        let keys = crate::file::KEYS;
        let entry = |i: usize, item: MenuItem, id: &str, icon: &'static str| {
            Entry::new(keys[i].0, item, format!("menu:file:{id}")).hint(key_hint(keys[i].1)).icon(icon).row()
        };
        let mut out = vec![
            entry(0, MenuItem::NewSession, "new", "file-new"),
            entry(1, MenuItem::OpenSession, "open", "open"),
        ];
        if !self.recent.is_empty() {
            let recent = self
                .recent
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    Entry::new(p.display().to_string(), MenuItem::OpenRecent(i), format!("menu:recent:{i}"))
                        .row()
                })
                .collect();
            out.push(submenu("Recent Files", "menu:recent").icon("history").sub(recent));
        }
        out.push(Row::Separator);
        out.push(entry(2, MenuItem::SaveSession, "save", "file-save"));
        out.push(entry(3, MenuItem::SaveSessionAs, "save-as", "file-save_as"));
        out
    }

    /// The Themes submenu: Lace's sections (the Basics, the Neos, then the
    /// rest), loading one from a file, and the panel accent.
    fn theme_rows(&self) -> Vec<Row> {
        let current = &self.theme.name;
        let mut sections: [(&str, Vec<Row>); 3] =
            [("Basics", Vec::new()), ("Basics Neo", Vec::new()), ("Other", Vec::new())];
        for n in theme_names(self.file_themes) {
            let section = if self.file_themes.iter().any(|t| t.name == n) {
                2
            } else if n.ends_with("_neo") {
                1
            } else {
                0
            };
            let e = Entry::new(theme_title(&n), MenuItem::Theme(n.clone()), format!("menu:theme:{n}"))
                .checked(*current == n)
                .dots(self.theme_dots(&n));
            sections[section].1.push(e.row());
        }
        let mut themes = Vec::new();
        for (title, rows) in sections.into_iter().filter(|(_, rows)| !rows.is_empty()) {
            themes.push(Row::Section(title.to_string()));
            themes.extend(rows);
        }
        themes.extend([
            Row::Separator,
            Entry::new("Load Theme from File…", MenuItem::LoadTheme, "menu:load-theme").icon("open").row(),
            Row::Separator,
            Entry::new("Modern Look", MenuItem::ModernLook, "menu:modern-look")
                .icon("sparkles")
                .checked(self.modern_look)
                .row(),
            Entry::new("Accent Colour in Panel", MenuItem::PanelAccent, "menu:panel-accent")
                .icon("color-filter")
                .checked(self.panel_accent)
                .row(),
        ]);
        themes
    }

    /// Theme *name*'s main colour and its highlight colour.
    fn theme_dots(&self, name: &str) -> Option<[gpui_kit::Hsla; 2]> {
        /// The built-in themes' colours, by name: they never change.
        static BUILT_IN: std::sync::OnceLock<std::collections::HashMap<String, [gpui_kit::Hsla; 2]>> =
            std::sync::OnceLock::new();
        let dots = |t: &NodeTheme| [t.palette.base, t.palette.accent].map(crate::hsla);
        if let Some(t) = self.file_themes.iter().find(|t| t.name == name) {
            return Some(dots(t));
        }
        let built_in = BUILT_IN.get_or_init(|| {
            theme::theme_names()
                .into_iter()
                .filter_map(|n| NodeTheme::by_name(&n).map(|t| (n, dots(&t))))
                .collect()
        });
        built_in.get(name).copied()
    }

    /// Qt's Styles submenu: Themes, Grid Style and Trace Style.
    fn styles_rows(&self) -> Vec<Row> {
        let c = self.canvas;
        let grid = GridType::ALL
            .into_iter()
            .map(|g| {
                Entry::new(g.label(), MenuItem::Grid(g), format!("menu:grid:{}", g.name()))
                    .icon(grid_icon(g))
                    .checked(c.grid_type == g)
                    .row()
            })
            .collect();
        let wires = WireStyle::ALL
            .into_iter()
            .map(|w| {
                Entry::new(w.label(), MenuItem::Wires(w), format!("menu:wires:{}", w.name()))
                    .icon(wire_icon(w))
                    .checked(c.wire_style == w)
                    .row()
            })
            .collect();
        vec![
            submenu("Themes", "menu:themes").icon("brush").sub(self.theme_rows()),
            submenu("Grid Style", "menu:grid-style").icon("grid").sub(grid),
            submenu("Trace Style", "menu:trace-style").icon("trace").sub(wires),
            Row::Separator,
            Row::FontSize(self.font_scale),
        ]
    }

    /// The Dock Panels submenu: each panel and extension panel, checked
    /// while shown.
    fn dock_panel_rows(&self) -> Vec<Row> {
        use weave_view::panels::PanelKind;
        let panels = self.panels.panels.iter().map(|p| {
            let icon = match p.kind {
                PanelKind::Inspector { .. } => "eye",
                PanelKind::Mirror { .. } => "mirror-to-panel",
            };
            Entry::new(p.title.clone(), MenuItem::TogglePanel(p.key.clone()), format!("menu:panel:{}", p.key))
                .icon(icon)
                .checked(!p.hidden)
                .row()
        });
        let ext = self.extensions.dock_extensions().map(|ext| {
            let open = self.ext_open.get(ext.id()).copied().unwrap_or(false);
            let entry = Entry::new(
                ext.title().to_string(),
                MenuItem::ToggleExtPanel(ext.id().to_string()),
                format!("menu:ext-panel:{}", ext.id()),
            );
            let entry = match ext.icon().and_then(|stem| crate::icons::header_icon(stem, 400)) {
                Some(svg) => entry.node_icon(Some(svg)),
                None => entry.icon("layout-sidebar-right"),
            };
            entry.checked(open).row()
        });
        panels.chain(ext).collect()
    }

    /// Qt's Layouts submenu: Dock Panels, the inspectors, every panel at
    /// once, then the session layouts.
    fn layouts_rows(&self) -> Vec<Row> {
        let panels = self.dock_panel_rows();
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
                .icon("layout-dashboard")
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
            // Demo nodes stay searchable (with "Demo" beside their name), not listed in Browse Nodes.
            if class.eq_ignore_ascii_case("Demo") {
                continue;
            }
            let sub = part("subclass").unwrap_or_default();
            tree.entry(class)
                .or_default()
                .entry(sub)
                .or_default()
                .push((weave_view::kind_label(kind, Some(d)), kind.clone()));
        }
        tree.into_iter().map(|(class, subs)| self.browse_class(class, subs)).collect()
    }

    /// One class's Browse Nodes submenu.
    fn browse_class(
        &self,
        class: String,
        mut subs: std::collections::BTreeMap<String, Vec<(String, String)>>,
    ) -> Row {
        let place = |(label, kind): (String, String)| {
            let e = Entry::new(label, MenuItem::Place(kind.clone()), format!("menu:browse:place:{kind}"));
            self.of_kind(e, &kind).row()
        };
        // A class's (subclass's) icon, as Qt's `_populate_browse_menu`
        // picks it: the first of its kinds naming one, else the first
        // kind's own icon. A class that is all one plugin's has its icon.
        let pick = |kinds: &[&(String, String)], keys: &[&[&str]]| {
            keys.iter().find_map(|keys| kinds.iter().find_map(|(_, k)| self.kind_icon(k, keys)))
        };
        for kinds in subs.values_mut() {
            kinds.sort();
        }
        let all: Vec<&(String, String)> = subs.values().flatten().collect();
        let plugin = crate::icons::one_plugin_of(all.iter().map(|(_, k)| k.as_str()));
        let class_icon = pick(&all, &[&["class_icon"]])
            .or_else(|| plugin.and_then(crate::icons::menu_icon))
            .or_else(|| standard_class_icon(&class).and_then(crate::icons::menu_icon))
            .or_else(|| pick(&all, &[&["icon"]]));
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
    }

    /// *entry*, a row placing a node of kind *kind*, with that kind's icon
    /// and, as its tooltip, what the kind says it does.
    fn of_kind(&self, mut entry: Entry, kind: &str) -> Entry {
        entry.tooltip = self.canvas.kind_summary(kind).map(str::to_string);
        entry.node_icon(self.row_icon(kind))
    }

    /// Kind *kind*'s icon in a list of kinds: its own, or its plugin's when
    /// it names none that Weave has.
    fn row_icon(&self, kind: &str) -> Option<Rc<[u8]>> {
        self.kind_icon(kind, &["icon"])
            .or_else(|| crate::icons::plugin_of(kind).and_then(crate::icons::menu_icon))
    }

    /// The icon of the first of *keys* that kind *kind*'s meta names one
    /// under, when Weave or the kind's plugin has it.
    pub(crate) fn kind_icon(&self, kind: &str, keys: &[&str]) -> Option<Rc<[u8]>> {
        let meta = &self.canvas.kinds.get(kind)?["meta"];
        keys.iter()
            .filter_map(|k| meta[*k].as_str().filter(|s| !s.is_empty()))
            .find_map(|s| crate::icons::kind_svg(&self.canvas.plugin_icons, kind, s, 400))
    }

    /// The rows of *menu*: its entries, submenus, separators and sections.
    pub fn rows(&self, menu: &CanvasMenu) -> Vec<Row> {
        let rows = match &menu.target {
            MenuTarget::Canvas => self.canvas_rows(&menu.query),
            MenuTarget::Node(uid) => self.node_rows(uid),
            MenuTarget::Port { node, port, output } => self.port_rows(node, port, *output),
            MenuTarget::Wire(_) => {
                vec![Entry::new("Delete Wire", MenuItem::DeleteWire, "menu:delete-wire").icon("trash").row()]
            }
            MenuTarget::Field { node, field, can_paste, text, row, without, .. } => {
                let mut rows = Vec::new();
                if let Some(value) = without {
                    let item = MenuItem::SetField(value.clone());
                    rows.push(
                        Entry::new("Remove Point", item, "menu:field:remove-point").icon("trash").row(),
                    );
                    rows.push(Row::Separator);
                }
                rows.extend(self.field_rows(node, field, *can_paste, *text, row.as_deref()));
                rows
            }
            MenuTarget::Chart { node, field, info, .. } => self.chart_rows(node, field, info),
            MenuTarget::Drop { node, port, output } => self.drop_rows(node, port, *output, &menu.query),
        };
        tidy(rows)
    }

    /// Every entry of *menu*, its submenus' included, depth first:
    /// `(label, hint, item, selector)`.
    pub fn items(&self, menu: &CanvasMenu) -> Vec<(String, String, MenuItem, String)> {
        let rows = self.rows(menu);
        let mut all = Vec::new();
        flatten(&rows, &mut all);
        all.into_iter()
            .map(|e| (e.label.clone(), e.hint.clone(), e.item.clone(), e.selector.clone()))
            .collect()
    }

    /// The canvas menu's Edit submenu: the clipboard and the selection.
    fn edit_rows(&self) -> Vec<Row> {
        let count = self.canvas.selection.len();
        let on_selection = |id| self.command(id, count).enabled_if(count > 0).row();
        vec![
            on_selection(actions::COPY),
            self.command(actions::PASTE, 0).row(),
            on_selection(actions::DUPLICATE),
            on_selection(actions::DELETE),
            Row::Separator,
            self.command(actions::SELECT_ALL, 0).row(),
            self.command(actions::INVERT_SELECTION, 0).row(),
        ]
    }

    /// Qt's background menu: the commands, Browse Nodes (every kind by
    /// class and subclass), then the search field. While something is typed
    /// into it, what it finds, under the field, in the menu's place.
    fn canvas_rows(&self, query: &str) -> Vec<Row> {
        if !query.trim().is_empty() {
            return self.search_rows(query);
        }
        let view = vec![
            self.command(actions::FIT, 0).row(),
            self.command(actions::RESET_ZOOM, 0).row(),
            self.command(actions::FOCUS, 0).row(),
            Row::Separator,
            Entry { label: "Snap to Grid".into(), ..self.command(actions::GRID_SNAP, 0) }
                .checked(self.canvas.grid_snap)
                .row(),
            Entry { label: "Auto-Align to Nodes".into(), ..self.command(actions::ALIGN, 0) }
                .checked(self.canvas.snap)
                .row(),
        ];
        vec![
            submenu("File", "menu:file").icon("file").sub(self.file_rows()),
            submenu("Edit", "menu:edit").icon("pencil").sub(self.edit_rows()),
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
            // With what sets Weave up, not with what adds a node.
            Entry::new("Plugins", MenuItem::Plugins, "menu:plugins").icon("weave-plugins").row(),
            Row::Separator,
            submenu("Browse Nodes", "menu:browse").icon("list-tree").sub(self.browse_rows()),
            Row::Separator,
            Row::Search("menu".into()),
        ]
    }

    /// The nodes the canvas menu's search finds for *query*, best first.
    fn search_rows(&self, query: &str) -> Vec<Row> {
        let c = self.canvas;
        c.search_kinds(query)
            .into_iter()
            .take(RESULTS)
            .map(|k| {
                let place = weave_view::search::category(c.kinds.get(&k));
                let label = weave_view::kind_label(&k, c.kinds.get(&k));
                let e = Entry::new(label, MenuItem::Place(k.clone()), format!("menu:place:{k}")).hint(place);
                self.of_kind(e, &k).row()
            })
            .collect()
    }

    /// Qt's node menu, in its order.
    fn node_rows(&self, uid: &str) -> Vec<Row> {
        let count = self.canvas.selection.len().max(1);
        let mut out = vec![
            self.command(actions::RUN, count).row(),
            self.command(actions::DUPLICATE, count).row(),
            self.command(actions::COPY, count).row(),
            self.command(actions::DELETE, count).row(),
        ];
        let group_rows = self.node_group_rows(uid, count);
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
        out.extend(self.mirror_rows(uid));
        out.extend([
            Row::Separator,
            submenu("Set Header Color", "menu:colors").icon("palette").sub(self.color_rows()),
            Row::Separator,
            submenu("Styles", "menu:styles").icon("themes").sub(self.styles_rows()),
        ]);
        out
    }

    /// The node menu's group commands, set off from Delete. "Group" only
    /// where there is more than the one group to put together: another
    /// group, or a node of none.
    fn node_group_rows(&self, uid: &str, count: usize) -> Vec<Row> {
        let c = self.canvas;
        let grouped = c.graph.groups.iter().any(|g| {
            g["members"].as_array().is_some_and(|m| {
                m.iter().any(|u| u.as_str().is_some_and(|u| c.selection.contains(u) || u == uid))
            })
        });
        let mut rows = Vec::new();
        if c.group_of(uid).is_some() {
            rows.push(
                Entry::new("Configure Group…", MenuItem::ConfigureGroup, "menu:configure-group")
                    .icon("adjustments")
                    .row(),
            );
        }
        if let Some(g) = c.layout.group_of(uid) {
            let (label, icon) =
                if g.minimized { ("Expand Group", "layout-2") } else { ("Minimize Group", "layout-off") };
            rows.push(Entry::new(label, MenuItem::MinimizeGroup, "menu:minimize-group").icon(icon).row());
        }
        if count >= 2 && self.selection_units >= 2 {
            rows.push(self.command(actions::GROUP, count).row());
        }
        if grouped {
            rows.push(self.command(actions::UNGROUP, count).row());
        }
        rows
    }

    /// Qt's "Mirror to Panel": the node's own panel, or the group's when
    /// the selection is just that group.
    fn mirror_rows(&self, uid: &str) -> Vec<Row> {
        let lone_group = self.selected_group.as_deref();
        if self.canvas.selection.len() > 1 && lone_group.is_none() {
            return Vec::new();
        }
        let (what, target) = match lone_group {
            Some(g) => ("Group", g),
            None => ("Node", uid),
        };
        if !self.panels.has_mirror(target) {
            let label = if lone_group.is_some() { "Mirror Group in Panel" } else { "Mirror in Panel" };
            return vec![Entry::new(label, MenuItem::Mirror, "menu:mirror").icon("add-mirror").row()];
        }
        vec![
            Entry::new(format!("Show {what} Panel"), MenuItem::Mirror, "menu:mirror").icon("eye").row(),
            Entry::new(format!("Close {what} Panel"), MenuItem::CloseMirror, "menu:close-mirror")
                .icon("remove-mirror")
                .row(),
        ]
    }

    /// A port's menu: Disconnect (when wired) and Add Connected Node.
    fn port_rows(&self, node: &str, port: &str, output: bool) -> Vec<Row> {
        let connected = self.canvas.graph.wires.iter().any(|w| {
            if output { w.src == node && w.output == port } else { w.dst == node && w.input == port }
        });
        let mut out = Vec::new();
        if connected {
            out.push(
                Entry::new("Disconnect", MenuItem::Disconnect, "menu:disconnect").icon("plug-off").row(),
            );
        }
        out.push(Entry::new("Add Connected Node…", MenuItem::AddFor, "menu:add-for").icon("plus").row());
        out
    }

    /// A dropped wire's catalog: the kinds that take it, matching *query*.
    fn drop_rows(&self, node: &str, port: &str, output: bool, query: &str) -> Vec<Row> {
        let c = self.canvas;
        c.search_kinds_for(node, port, output, query)
            .into_iter()
            .take(RESULTS)
            .map(|(k, their)| {
                let text = format!("{} ({their})", weave_view::kind_label(&k, c.kinds.get(&k)));
                let item = MenuItem::PlaceConnected { kind: k.clone(), port: their };
                self.of_kind(Entry::new(text, item, format!("catalog:{k}")), &k).row()
            })
            .collect()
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
        let Some((f, default)) = crate::inspector_pane::menu_field(self.canvas, self.extensions, node, field)
        else {
            return Vec::new();
        };
        // Its text box's own edits first, as Qt's line edit and spin box
        // menus have them (the kit's own menu is off on these).
        let mut out = text.map(|t| text_edit_rows(t, can_paste)).unwrap_or_default();
        out.extend(field_menu::access_entries(&f, row).into_iter().map(|e| field_entry(e).row()));
        out.push(Row::Separator);
        out.extend(value_rows(field_menu::entries(&f, default.as_ref(), can_paste)));
        out
    }

    /// A chart's context menu: view/zoom commands, toggles, copy commands,
    /// and the display field's own Copy value entry.
    fn chart_rows(&self, node: &str, field: &str, info: &ChartMenuInfo) -> Vec<Row> {
        let mut rows = vec![
            Entry::new(
                "Reset view",
                MenuItem::Chart(ChartMenuCommand::ResetView).enabled_if(info.is_changed()),
                "menu:chart:reset-view",
            )
            .icon("restore")
            .row(),
            Entry::new("Zoom in", MenuItem::Chart(ChartMenuCommand::ZoomIn), "menu:chart:zoom-in")
                .icon("zoom-in")
                .row(),
            Entry::new("Zoom out", MenuItem::Chart(ChartMenuCommand::ZoomOut), "menu:chart:zoom-out")
                .icon("zoom-out")
                .row(),
            Row::Separator,
            Entry::new(
                "Reset X axis",
                MenuItem::Chart(ChartMenuCommand::ResetXAxis).enabled_if(info.x_changed),
                "menu:chart:reset-x",
            )
            .icon("arrow-autofit-width")
            .row(),
            Entry::new(
                "Reset Y axis",
                MenuItem::Chart(ChartMenuCommand::ResetYAxis).enabled_if(info.y_changed),
                "menu:chart:reset-y",
            )
            .icon("arrow-autofit-height")
            .row(),
            Row::Separator,
            Entry::new(
                "Show crosshair",
                MenuItem::Chart(ChartMenuCommand::ToggleCrosshair),
                "menu:chart:crosshair",
            )
            .icon("crosshair")
            .checked(info.show_crosshair)
            .row(),
            Entry::new(
                "Show tooltips",
                MenuItem::Chart(ChartMenuCommand::ToggleTooltips),
                "menu:chart:tooltips",
            )
            .icon("eye")
            .checked(info.show_tooltips)
            .row(),
            Entry::new("Show grid", MenuItem::Chart(ChartMenuCommand::ToggleGrid), "menu:chart:grid")
                .icon("layout-grid")
                .checked(info.show_grid)
                .row(),
        ];
        if info.has_legend {
            rows.push(
                Entry::new(
                    "Show legend",
                    MenuItem::Chart(ChartMenuCommand::ToggleLegend),
                    "menu:chart:legend",
                )
                .icon("list")
                .checked(info.show_legend)
                .row(),
            );
        }
        rows.push(Row::Separator);
        rows.push(
            Entry::new(
                "Copy as PNG",
                MenuItem::Chart(ChartMenuCommand::CopyPicture).enabled_if(info.has_data),
                "menu:chart:copy-png",
            )
            .icon("photo")
            .row(),
        );
        rows.push(
            Entry::new(
                "Save as PNG or SVG",
                MenuItem::Chart(ChartMenuCommand::SavePicture).enabled_if(info.has_data),
                "menu:chart:save-picture",
            )
            .icon("device-floppy")
            .row(),
        );
        rows.push(Row::Separator);
        rows.push(
            Entry::new(
                "Copy values at pointer",
                MenuItem::Chart(ChartMenuCommand::CopyAtPointer).enabled_if(info.pointer_text.is_some()),
                "menu:chart:copy-pointer",
            )
            .icon("focus-2")
            .row(),
        );
        rows.push(
            Entry::new(
                "Copy data",
                MenuItem::Chart(ChartMenuCommand::CopyData).enabled_if(info.has_data),
                "menu:chart:copy-data",
            )
            .icon("table")
            .row(),
        );
        // Keep the full JSON copy in the same group as the other copy actions,
        // without changing Copy value on other controls' field menus.
        if crate::inspector_pane::menu_field(self.canvas, self.extensions, node, field).is_some() {
            rows.push(
                Entry::new("Copy as JSON", MenuItem::Field(FieldCommand::CopyValue), "menu:chart:copy-json")
                    .icon("copy-plus")
                    .row(),
            );
        }
        rows
    }
}

/// Every theme the window can draw in: the sixteen, then those loaded from
/// files (*file_themes*).
pub fn theme_names(file_themes: &[NodeTheme]) -> Vec<String> {
    let mut names: Vec<String> = theme::theme_names();
    for t in file_themes {
        if !names.contains(&t.name) {
            names.push(t.name.clone());
        }
    }
    names
}

/// A field menu command's selector slug.
fn field_slug(command: &FieldCommand) -> String {
    match command {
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
    }
}

/// A field menu command's icon, where Qt gives it one.
fn field_icon(command: &FieldCommand) -> Option<&'static str> {
    match command {
        FieldCommand::StepUp => Some("chevron-up"),
        FieldCommand::StepDown => Some("chevron-down"),
        FieldCommand::Toggle => Some("square-check"),
        FieldCommand::Reset => Some("restore"),
        FieldCommand::CopyValue => Some("copy-plus"),
        FieldCommand::PasteValue => Some("clipboard-data"),
        _ => None,
    }
}

/// A field menu entry as a menu entry.
fn field_entry(e: field_menu::FieldEntry) -> Entry {
    let mut out = Entry::new(
        e.label,
        MenuItem::Field(e.command.clone()).enabled_if(e.enabled),
        format!("menu:field:{}", field_slug(&e.command)),
    );
    out.icon = field_icon(&e.command);
    out.checked = e.checked;
    out
}

/// A field's text box edits: Cut, Copy, Paste, then Select All, each where
/// the box (*t*) and the clipboard (*can_paste*) allow it.
fn text_edit_rows(t: TextBox, can_paste: bool) -> Vec<Row> {
    let mut out = Vec::new();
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
    out
}

/// A field's value entries. Qt's combo box menu puts its options in a
/// Choose… submenu, the reset and the clipboard each behind a line.
fn value_rows(entries: Vec<field_menu::FieldEntry>) -> Vec<Row> {
    let mut out = Vec::new();
    let mut choose = Vec::new();
    for e in entries {
        match e.command {
            FieldCommand::Choose(_) => choose.push(field_entry(e).row()),
            FieldCommand::Reset | FieldCommand::CopyValue => {
                if !choose.is_empty() {
                    let options = std::mem::take(&mut choose);
                    out.push(submenu("Choose…", "menu:field:choose").icon("list").sub(options));
                }
                out.push(Row::Separator);
                out.push(field_entry(e).row());
            }
            _ => out.push(field_entry(e).row()),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// What a picked entry asks for.

/// When a picked entry closes its menu.
enum Closes {
    /// Before it runs (it may ask, or open something of its own).
    Before,
    /// After it runs.
    After,
    /// Not at all (a submenu's or greyed-out entry, or one that opens
    /// another menu in its place).
    Never,
}

/// What picking *item* in *menu* asks the window for, and when the menu
/// closes; *member* is the group member whose caption Set Header Color
/// colours.
fn picked(
    item: MenuItem,
    menu: &CanvasMenu,
    snap: &MenuSnapshot,
    member: &mut Option<String>,
) -> (Option<MenuCommand>, Closes) {
    use MenuItem as M;
    match item {
        M::Disabled(_) | M::Submenu => (None, Closes::Never),
        M::NewSession | M::OpenSession | M::SaveSession | M::SaveSessionAs | M::OpenRecent(_) => {
            (session_command(item, snap).map(MenuCommand::Session), Closes::Before)
        }
        M::Text(_) | M::AddFor | M::Action(_) | M::Field(_) | M::Chart(_) | M::SetField(_) => {
            target_command(item, menu)
        }
        M::AddInspector
        | M::TogglePanel(_)
        | M::ToggleExtPanel(_)
        | M::ShowAllPanels
        | M::HideAllPanels
        | M::CloseAllPanels
        | M::Mirror
        | M::CloseMirror => (panel_command(item, menu, snap).map(MenuCommand::Panel), Closes::After),
        M::ApplyLayout(_) | M::AddLayout | M::ReplaceLayout | M::ManageLayouts => layout_command(item),
        M::Plugins => (Some(MenuCommand::Plugins), Closes::Before),
        M::ConfigureGroup | M::MinimizeGroup | M::Color(_) => group_command(item, menu, snap, member),
        M::Theme(_) | M::LoadTheme | M::Grid(_) | M::PanelAccent | M::ModernLook | M::Wires(_) => {
            style_command(item)
        }
        M::Place(_) | M::PlaceConnected { .. } | M::Disconnect | M::DeleteWire => {
            (graph_command(item, menu, snap).map(MenuCommand::Graph), Closes::After)
        }
    }
}

/// The File entries (each closes the menu before it runs: they may ask).
fn session_command(item: MenuItem, snap: &MenuSnapshot) -> Option<SessionCommand> {
    Some(match item {
        MenuItem::NewSession => SessionCommand::New,
        MenuItem::OpenSession => SessionCommand::Open,
        MenuItem::SaveSession => SessionCommand::Save,
        MenuItem::SaveSessionAs => SessionCommand::SaveAs,
        MenuItem::OpenRecent(i) => SessionCommand::OpenPath(snap.recent.get(i)?.clone()),
        _ => return None,
    })
}

/// The entries on what the menu opened on: a field's text edit or command,
/// a canvas command, or a port's Add menu (which the menu turns into).
fn target_command(item: MenuItem, menu: &CanvasMenu) -> (Option<MenuCommand>, Closes) {
    let field = match &menu.target {
        MenuTarget::Field { node, field, .. } | MenuTarget::Chart { node, field, .. } => {
            Some((node.clone(), field.clone()))
        }
        _ => None,
    };
    match item {
        MenuItem::Text(edit) => {
            let place = match &menu.target {
                MenuTarget::Field { place, .. } => place.clone(),
                _ => String::new(),
            };
            (field.map(|(uid, name)| MenuCommand::Text { uid, name, place, edit }), Closes::Before)
        }
        MenuItem::AddFor => (add_for(menu), Closes::Never),
        MenuItem::Action(id) => (Some(MenuCommand::Action(id)), Closes::Before),
        MenuItem::SetField(value) => {
            (field.map(|(uid, name)| MenuCommand::SetField { uid, name, value }), Closes::After)
        }
        MenuItem::Field(command) => {
            (field.map(|(uid, name)| MenuCommand::Field { uid, name, command }), Closes::After)
        }
        MenuItem::Chart(command) => {
            let chart_cmd = match &menu.target {
                MenuTarget::Chart { node, field, place, info } => Some(MenuCommand::Chart {
                    uid: node.clone(),
                    name: field.clone(),
                    place: place.clone(),
                    command,
                    pointer_text: info.pointer_text.clone(),
                }),
                _ => None,
            };
            (chart_cmd, Closes::After)
        }
        _ => (None, Closes::After),
    }
}

/// A port menu's Add Connected Node: the port's Add menu, in its place.
fn add_for(menu: &CanvasMenu) -> Option<MenuCommand> {
    let MenuTarget::Port { node, port, output } = menu.target.clone() else { return None };
    let target = MenuTarget::Drop { node, port, output };
    Some(MenuCommand::Menu(MenuOp::Open { target, at: menu.at }))
}

/// The panel entries: inspectors, mirrors, and showing or hiding panels.
fn panel_command(item: MenuItem, menu: &CanvasMenu, snap: &MenuSnapshot) -> Option<PanelCommand> {
    // A node's panel, or its group's when the selection is just that group.
    let mirrored = || match &menu.target {
        MenuTarget::Node(uid) => Some(snap.selected_group.clone().unwrap_or_else(|| uid.clone())),
        _ => None,
    };
    Some(match item {
        MenuItem::AddInspector => PanelCommand::AddInspector,
        MenuItem::TogglePanel(key) => PanelCommand::Toggle(key),
        MenuItem::ToggleExtPanel(id) => PanelCommand::ToggleExt(id),
        MenuItem::ShowAllPanels => PanelCommand::ShowAll,
        MenuItem::HideAllPanels => PanelCommand::HideAll,
        MenuItem::CloseAllPanels => PanelCommand::CloseAll,
        MenuItem::Mirror => PanelCommand::Mirror(mirrored()?),
        MenuItem::CloseMirror => PanelCommand::CloseMirror(mirrored()?),
        _ => return None,
    })
}

/// The Layouts entries (Manage closes the menu first: it opens a dialog).
fn layout_command(item: MenuItem) -> (Option<MenuCommand>, Closes) {
    let (command, closes) = match item {
        MenuItem::ApplyLayout(i) => (LayoutCommand::Apply(i), Closes::After),
        MenuItem::AddLayout => (LayoutCommand::Add, Closes::After),
        MenuItem::ReplaceLayout => (LayoutCommand::Replace, Closes::After),
        MenuItem::ManageLayouts => (LayoutCommand::Manage, Closes::Before),
        _ => return (None, Closes::After),
    };
    (Some(MenuCommand::Layout(command)), closes)
}

/// The group entries, and a node or group's colour.
fn group_command(
    item: MenuItem,
    menu: &CanvasMenu,
    snap: &MenuSnapshot,
    member: &mut Option<String>,
) -> (Option<MenuCommand>, Closes) {
    let node = match &menu.target {
        MenuTarget::Node(uid) => Some(uid.as_str()),
        _ => None,
    };
    let c = snap.canvas;
    match item {
        MenuItem::ConfigureGroup => {
            let group = node.and_then(|uid| c.group_of(uid)).and_then(|g| g["uuid"].as_str());
            (group.map(|g| MenuCommand::Group(GroupCommand::Configure(g.to_string()))), Closes::Before)
        }
        MenuItem::MinimizeGroup => {
            let group = node.and_then(|uid| c.layout.group_of(uid)).map(|g| g.uid.clone());
            (group.map(|g| MenuCommand::Group(GroupCommand::ToggleMinimized(g))), Closes::After)
        }
        // A member's caption when it was right-clicked showing one; else
        // the selection (a group: its own header).
        MenuItem::Color(color) => {
            let member = member.take().filter(|_| node.is_some());
            (Some(MenuCommand::Group(GroupCommand::Color { member, color })), Closes::After)
        }
        _ => (None, Closes::After),
    }
}

/// The Styles entries: theme, grid, wires and the panel accent (Load Theme
/// closes the menu first: it asks for a file).
fn style_command(item: MenuItem) -> (Option<MenuCommand>, Closes) {
    let (command, closes) = match item {
        MenuItem::Theme(name) => (StyleCommand::Theme(name), Closes::After),
        MenuItem::LoadTheme => (StyleCommand::LoadThemeAsking, Closes::Before),
        MenuItem::Grid(g) => (StyleCommand::Grid(g), Closes::After),
        MenuItem::PanelAccent => (StyleCommand::PanelAccent, Closes::After),
        MenuItem::ModernLook => (StyleCommand::ModernLook, Closes::After),
        MenuItem::Wires(w) => (StyleCommand::Wires(w), Closes::After),
        _ => return (None, Closes::After),
    };
    (Some(MenuCommand::Style(command)), closes)
}

/// The graph entries: placing nodes and taking wires off.
fn graph_command(item: MenuItem, menu: &CanvasMenu, snap: &MenuSnapshot) -> Option<GraphCommand> {
    Some(match (item, &menu.target) {
        (MenuItem::Place(kind), _) => {
            GraphCommand::Place { kind, at: snap.canvas.viewport.to_screen(menu.at) }
        }
        (MenuItem::PlaceConnected { kind, port }, MenuTarget::Drop { node, port: from, output }) => {
            GraphCommand::PlaceConnected {
                kind,
                port,
                at: menu.at,
                from: (node.clone(), from.clone(), *output),
            }
        }
        (MenuItem::Disconnect, MenuTarget::Port { node, port, output }) => {
            GraphCommand::Disconnect { node: node.clone(), port: port.clone(), output: *output }
        }
        (MenuItem::DeleteWire, MenuTarget::Wire(w)) => GraphCommand::DeleteWire(w.clone()),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// The open menu.

/// A right press on a form row: the field, where it was pressed (`node`, or
/// a panel's key), and its value without the graph point the press was on.
#[derive(Clone, Debug)]
pub(crate) struct FieldPress {
    pub node: String,
    pub field: String,
    pub place: String,
    pub without: Option<J>,
}

/// A right press on a chart display field, with its read-only menu snapshot.
#[derive(Clone, Debug)]
pub(crate) struct ChartPress {
    pub node: String,
    pub field: String,
    pub place: String,
    pub info: ChartMenuInfo,
}

/// A right press in a panel: the node (or group) shown there, and where it
/// was (window px).
#[derive(Clone, Debug)]
pub(crate) struct PanelPress {
    pub shown: String,
    pub at: Point,
}

/// The menus' own state: the open menu, its search field and focus, and
/// where the right button went down. It draws the menu from a
/// [`MenuSnapshot`] and turns what is picked into [`MenuCommand`]s for the
/// window.
#[derive(Default)]
pub struct MenuController {
    /// The open menu: a right-click's, or the catalog a wire let go over
    /// nothing opened.
    menu: Option<CanvasMenu>,
    /// What the open menu, or the next one, gives the keyboard to.
    keyboard: Keyboard,
    /// Where the right button went down (a click there opens a menu).
    pub(crate) right_down: Option<Point>,
    /// The form row the right button went down on.
    pub(crate) right_field: Option<FieldPress>,
    /// The chart the right button went down on.
    pub(crate) right_chart: Option<ChartPress>,
    /// The panel content it went down on.
    pub(crate) right_panel: Option<PanelPress>,
    /// The pointer's rest on an entry, before a submenu opens or closes.
    hover: MenuHover,
    /// The group member whose caption the open menu's Set Header Color
    /// colours (right-clicked with its caption showing).
    pub(crate) color_member: Option<String>,
}

/// What a menu gives the keyboard to: its search field, or itself.
#[derive(Default)]
struct Keyboard {
    /// The open menu's search field, or the next one's ([`Self::ready`]).
    field: Option<SearchField>,
    /// The keyboard's place in a menu without one.
    focus: Option<gpui_kit::FocusHandle>,
}

impl Keyboard {
    /// Give the keyboard to *menu*: a searchable one takes it in its field,
    /// another in itself.
    fn take(&mut self, menu: &CanvasMenu, window: &mut Window, cx: &mut Context<WeaveWindow>) {
        if menu.searchable() {
            let field = self.field.get_or_insert_with(|| SearchField::new(window, cx));
            field.input.update(cx, |s, cx| s.focus(window, cx));
            return;
        }
        self.field = None;
        // A panel's menu is not the canvas's, where the last one's was.
        if menu.over.is_some() {
            self.focus = None;
        }
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        window.focus(&focus, cx);
    }

    /// While no menu is open, what the next one on the canvas gives the
    /// keyboard to, unseen. A panel's frame lights up for a focus that was in
    /// it when it was last drawn: one the canvas had not drawn yet would put
    /// its frame out until the frame after.
    fn ready(&mut self, window: &mut Window, cx: &mut Context<WeaveWindow>) -> AnyElement {
        let field = self.field.get_or_insert_with(|| SearchField::new(window, cx));
        let input = field.input.focus_handle(cx).tab_stop(false);
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle());
        let place = |f: &gpui_kit::FocusHandle| div().absolute().size_0().track_focus(f);
        div().absolute().size_0().child(place(&input)).child(place(focus)).into_any_element()
    }
}

/// Send *wait* back to the menu once its time is up.
fn settle_later(wait: MenuWait, window: &mut Window, cx: &mut Context<WeaveWindow>) {
    let emit = MenuEmitter::of(cx);
    cx.spawn_in(window, async move |_, cx| {
        cx.background_executor().timer(wait.after()).await;
        emit.emit_in(MenuCommand::Menu(MenuOp::Settle(wait)), cx);
    })
    .detach();
}

impl MenuController {
    /// The open menu, if any.
    pub fn menu(&self) -> Option<&CanvasMenu> {
        self.menu.as_ref()
    }

    /// Drop the open menu (a click outside it, a new session), leaving the
    /// keyboard where it is.
    pub fn dismiss(&mut self) {
        self.menu = None;
        self.keyboard.field = None;
    }

    /// The selector of the open menu's current entry (the one Enter picks).
    pub fn current(&self, snap: &MenuSnapshot) -> Option<String> {
        let menu = self.menu.as_ref()?;
        let path = menu.nav.current_path()?;
        Some(row_at(&snap.rows(menu), &path)?.entry()?.selector.clone())
    }

    /// Run *op* on the open menu; what it asks the window for in turn.
    pub(crate) fn handle(
        &mut self,
        op: MenuOp,
        snap: &MenuSnapshot,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> Vec<MenuCommand> {
        match op {
            MenuOp::Open { target, at } => self.open(CanvasMenu::new(target, at), snap, window, cx),
            MenuOp::OpenOver { target, over } => {
                let menu = CanvasMenu { over: Some(over), ..CanvasMenu::new(target, Point::new(0.0, 0.0)) };
                self.open(menu, snap, window, cx);
            }
            MenuOp::Close => {
                self.dismiss();
                return vec![MenuCommand::FocusCanvas];
            }
            MenuOp::Query(text) => {
                if let Some(m) = self.menu.as_mut() {
                    let listed = m.lists_nodes();
                    m.query = text;
                    if !listed {
                        m.found_at = self.keyboard.field.as_ref().and_then(|f| f.at.get());
                    }
                }
                self.first(snap, cx);
            }
            MenuOp::Hover(path) => self.hover(path, window, cx),
            MenuOp::Settle(wait) => self.settle(wait, snap, window, cx),
            MenuOp::Click(path) => return self.click(path, snap, cx),
            MenuOp::Run(path) => return self.run(&path, snap),
            key => return self.key(key, snap, cx),
        }
        Vec::new()
    }

    /// The menu keys: Up, Down, Enter, Left, Right and Esc.
    fn key(&mut self, op: MenuOp, snap: &MenuSnapshot, cx: &Context<WeaveWindow>) -> Vec<MenuCommand> {
        match op {
            MenuOp::Step(by) => {
                self.nav(snap, cx, |nav, entries| nav.step(entries, by));
            }
            MenuOp::Enter => {
                if let Some(Activation::Run(path)) = self.nav(snap, cx, |nav, entries| nav.activate(entries))
                {
                    return self.run(&path, snap);
                }
            }
            MenuOp::Right => {
                self.nav(snap, cx, |nav, entries| nav.enter(entries));
            }
            MenuOp::Left => {
                self.nav(snap, cx, |nav, _| nav.back());
            }
            MenuOp::Escape if self.nav(snap, cx, |nav, _| nav.back()) != Some(true) => {
                return vec![MenuCommand::Menu(MenuOp::Close)];
            }
            _ => {}
        }
        Vec::new()
    }

    /// Open *menu*; a searchable one takes the keyboard in its field, another
    /// in itself.
    fn open(
        &mut self,
        menu: CanvasMenu,
        snap: &MenuSnapshot,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) {
        self.keyboard.take(&menu, window, cx);
        self.menu = Some(menu);
        // Enter picks the first entry that can run.
        self.first(snap, cx);
    }

    /// Make the open menu's first entry that can run current, its
    /// submenus closed. Of what a search finds that is the best.
    fn first(&mut self, snap: &MenuSnapshot, cx: &Context<WeaveWindow>) {
        self.hover.cancel();
        let Some(menu) = self.menu.as_ref() else { return };
        let entries = lace_entries(&snap.rows(menu), self.keyboard.field.as_ref(), &MenuEmitter::of(cx), cx);
        let nav = MenuNav::first(&entries);
        if let Some(m) = self.menu.as_mut() {
            m.nav = nav;
        }
    }

    /// Update the open menu's place with *f*, given its entries.
    fn nav<R>(
        &mut self,
        snap: &MenuSnapshot,
        cx: &Context<WeaveWindow>,
        f: impl FnOnce(&mut MenuNav, &[MenuEntry]) -> R,
    ) -> Option<R> {
        let menu = self.menu.as_mut()?;
        let entries = lace_entries(&snap.rows(menu), self.keyboard.field.as_ref(), &MenuEmitter::of(cx), cx);
        Some(f(&mut menu.nav, &entries))
    }

    /// The pointer entered the entry at *path*: it becomes current, and a
    /// moment later, if it is still there, its submenu opens (or another's
    /// closes).
    fn hover(&mut self, path: Vec<usize>, window: &mut Window, cx: &mut Context<WeaveWindow>) {
        let Some(menu) = self.menu.as_mut() else { return };
        if let Some(wait) = self.hover.enter(&mut menu.nav, &path) {
            settle_later(wait, window, cx);
        }
    }

    /// The time of *wait* is up: open the submenu of the entry the pointer is
    /// on and close another's, or wait on for a pointer on its way into that.
    fn settle(
        &mut self,
        wait: MenuWait,
        snap: &MenuSnapshot,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) {
        let x = window.mouse_position().x;
        let mut hover = std::mem::take(&mut self.hover);
        let again = self.nav(snap, cx, |nav, entries| hover.settle(nav, entries, wait, x));
        self.hover = hover;
        if let Some(wait) = again.flatten() {
            settle_later(wait, window, cx);
        }
    }

    /// A click on the entry at *path*: open its submenu, or run it.
    fn click(
        &mut self,
        path: Vec<usize>,
        snap: &MenuSnapshot,
        cx: &Context<WeaveWindow>,
    ) -> Vec<MenuCommand> {
        let Some(menu) = self.menu.as_ref() else { return Vec::new() };
        match row_at(&snap.rows(menu), &path) {
            Some(Row::Sub(..)) => {
                self.nav(snap, cx, |nav, entries| nav.open(entries, &path));
                Vec::new()
            }
            Some(Row::Item(_)) => self.run(&path, snap),
            _ => Vec::new(),
        }
    }

    /// Run the open menu's entry at *path*: what it asks the window for,
    /// with the menu closed before or after it as the entry wants; a
    /// greyed-out entry (or a submenu's) does nothing, and the menu stays
    /// open.
    fn run(&mut self, path: &[usize], snap: &MenuSnapshot) -> Vec<MenuCommand> {
        let Some(menu) = self.menu.clone() else { return Vec::new() };
        let Some(Row::Item(entry)) = row_at(&snap.rows(&menu), path).cloned() else { return Vec::new() };
        let (command, closes) = picked(entry.item, &menu, snap, &mut self.color_member);
        let close = MenuCommand::Menu(MenuOp::Close);
        match closes {
            Closes::Before => std::iter::once(close).chain(command).collect(),
            Closes::After => command.into_iter().chain(std::iter::once(close)).collect(),
            Closes::Never => command.into_iter().collect(),
        }
    }

    /// While no menu is open, the next one's place for the keyboard
    /// ([`Keyboard::ready`]).
    pub(crate) fn ready(&mut self, window: &mut Window, cx: &mut Context<WeaveWindow>) -> Option<AnyElement> {
        self.menu.is_none().then(|| self.keyboard.ready(window, cx))
    }

    /// The open menu, drawn where it opened on the canvas.
    pub(crate) fn overlay(
        &self,
        snap: &MenuSnapshot,
        window: &Window,
        cx: &mut Context<WeaveWindow>,
    ) -> Option<AnyElement> {
        let menu = self.menu.as_ref().filter(|m| m.over.is_none())?;
        let s = snap.canvas.viewport.to_screen(menu.at);
        Some(self.drawn(menu, snap, s, window, cx))
    }

    /// The open menu of a panel, over the whole window: a left or middle press
    /// beside it only closes it, a right press closes it and goes on to what is
    /// there, which opens its own menu. The wheel does nothing until then.
    pub(crate) fn window_overlay(
        &self,
        snap: &MenuSnapshot,
        window: &Window,
        cx: &mut Context<WeaveWindow>,
    ) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let at = menu.over?;
        let el = self.drawn(menu, snap, at, window, cx);
        let close = |this: &mut WeaveWindow, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<_>| {
            this.menus.dismiss();
            cx.stop_propagation();
            cx.notify();
        };
        let go_on = |this: &mut WeaveWindow, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<_>| {
            this.menus.dismiss();
            cx.notify();
        };
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .debug_selector(sel("menu:backdrop".into()))
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, cx.listener(close))
                .on_mouse_down(MouseButton::Middle, cx.listener(close))
                .on_mouse_down(MouseButton::Right, cx.listener(go_on))
                .child(el)
                .into_any_element(),
        )
    }

    /// *menu* opened at *s* of what it is drawn on.
    fn drawn(
        &self,
        menu: &CanvasMenu,
        snap: &MenuSnapshot,
        s: Point,
        window: &Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        ensure_lace(snap.theme, cx);
        let emit = MenuEmitter::of(cx);
        let entries = lace_entries(&snap.rows(menu), self.keyboard.field.as_ref(), &emit, cx);
        let row = cx.lace().control_height;
        let height = menu.max_height(f32::from(window.viewport_size().height), row);
        let search = lace_widgets::icons::named("search", cx);
        let input = self.keyboard.field.as_ref().map(|f| &f.input);
        let scale = cx.lace().font_scale;
        let lace = lace_menu(menu, input, entries, (height, scale), search, &emit);
        // Where the canvas menu is, for a search to open in its place.
        let at = self.keyboard.field.as_ref().filter(|_| !menu.lists_nodes()).map(|f| f.at.clone());
        let here = at.map(|at| {
            let see = gpui_kit::canvas(move |b, _, _| at.set(Some(b.origin)), |_, _, _, _| {});
            see.absolute().top_0().left_0().size_full()
        });
        let focus = (!menu.searchable()).then(|| self.keyboard.focus.clone()).flatten();
        let key = |op: fn() -> MenuOp| {
            let emit = emit.clone();
            move |window: &mut Window, cx: &mut gpui_kit::App| emit.emit(MenuCommand::Menu(op()), window, cx)
        };
        let (up, down, enter) = (key(|| MenuOp::Step(-1)), key(|| MenuOp::Step(1)), key(|| MenuOp::Enter));
        let (right, left, close) = (key(|| MenuOp::Right), key(|| MenuOp::Left), key(|| MenuOp::Escape));
        let el = div()
            // The wheel scrolls the list, not the canvas under it.
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .key_context(MENU_CONTEXT)
            .when_some(focus, |d, f| d.track_focus(&f))
            .debug_selector(sel(menu.selector().into()))
            // Its own clicks are not the canvas's (which would close it).
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_action(move |_: &MenuUp, window, cx| up(window, cx))
            .on_action(move |_: &MenuDown, window, cx| down(window, cx))
            .on_action(move |_: &MenuEnter, window, cx| enter(window, cx))
            .on_action(move |_: &MenuRight, window, cx| right(window, cx))
            .on_action(move |_: &MenuLeft, window, cx| left(window, cx))
            // Esc closes a submenu, then the menu.
            .on_action(move |_: &MenuClose, window, cx| close(window, cx))
            .relative()
            .children(here)
            .child(lace);
        placed(menu, s, height + 3.0 * row, el)
    }
}

/// Lace's menu for *menu*, its *entries* given, its list *height* px at most, at
/// the font size *scale*;
/// *input* is its search field, *search* the icon in it.
fn lace_menu(
    menu: &CanvasMenu,
    input: Option<&Entity<InputState>>,
    entries: Vec<MenuEntry>,
    (height, scale): (f32, f32),
    search: Option<Icon>,
    emit: &MenuEmitter,
) -> Menu {
    let (hover, click) = (emit.clone(), emit.clone());
    let mut lace =
        Menu::new(SharedString::from(format!("weave-menu-{}", menu.serial)), entries, menu.nav.clone())
            .empty_text(menu.empty_text())
            .min_width(160.0 * scale)
            .max_height(height)
            .on_hover(move |path, window, cx| {
                hover.emit(MenuCommand::Menu(MenuOp::Hover(path.to_vec())), window, cx);
            })
            .on_activate(move |path, window, cx| {
                click.emit(MenuCommand::Menu(MenuOp::Click(path.to_vec())), window, cx);
            });
    let catalog = matches!(menu.target, MenuTarget::Drop { .. });
    if catalog {
        lace = lace.title("Add and connect");
    }
    // The menu itself one width, its submenus their own.
    if menu.searchable() {
        lace = lace.width(SEARCH_MENU_WIDTH * scale);
    }
    // A search keeps its field on top, over the list it filters, which
    // scrolls; the canvas menu's is a row of its own at the bottom.
    if let Some(input) = input.filter(|_| menu.lists_nodes()) {
        lace = lace.header(
            div()
                .h(gpui_kit::rems(1.5))
                .debug_selector(sel(format!("{}:search", menu.selector())))
                .child(search_edit(menu.selector(), input, search)),
        );
    }
    lace
}

/// *menu*, drawn as *el*, at *s* of what it is drawn on, over everything and
/// whole within the window.
fn placed(menu: &CanvasMenu, s: Point, room: f32, el: impl IntoElement) -> AnyElement {
    let at = gpui_kit::point(px(s.x as f32), px(s.y as f32));
    let popup = gpui_kit::anchored();
    let popup = if menu.lists_nodes() {
        // Its list grows and shrinks as it is typed into: it has the *room* of
        // a full one from the start, so its field does not move.
        let popup = popup.snap_to_window_with_margin(px(MENU_MARGIN));
        let popup = match menu.found_at {
            Some(p) => popup.position(p),
            None => popup.position(at).position_mode(gpui_kit::AnchoredPositionMode::Local),
        };
        popup.child(div().min_h(px(room)).child(el))
    } else {
        // Down and right of the click, else up or left of it; where neither
        // has room, moved until it fits.
        popup.position(at).position_mode(gpui_kit::AnchoredPositionMode::Local).child(el)
    };
    div().absolute().top_0().left_0().child(gpui_kit::deferred(popup)).into_any_element()
}

// ---------------------------------------------------------------------------
// The notes and the relaunch banner.

/// What the window tells a person outside its menus: notes in its corner (the
/// last refusal or failure, plugins that wait for an OK) and the relaunch
/// banner, drawn from the window's state, read only; each of their buttons
/// sends a [`MenuCommand`].
pub(crate) struct Notices<'a> {
    theme: &'a NodeTheme,
    status: Option<&'a str>,
    relaunch: Option<&'a str>,
    plugins_waiting: usize,
}

/// A note's greatest width, px.
const NOTE_WIDTH: f32 = 460.0;

impl<'a> Notices<'a> {
    pub(crate) fn of(w: &'a WeaveWindow) -> Self {
        Notices {
            theme: &w.style.theme,
            status: w.status.as_deref(),
            relaunch: w.relaunch_banner(),
            plugins_waiting: w.plugins_waiting,
        }
    }

    /// The notes at the window's bottom left, over what is there; none
    /// while there is nothing to say.
    pub(crate) fn notes(&self, cx: &mut Context<WeaveWindow>) -> Option<AnyElement> {
        if self.status.is_none() && self.plugins_waiting == 0 {
            return None;
        }
        ensure_lace(self.theme, cx);
        let emit = MenuEmitter::of(cx);
        let waiting = (self.plugins_waiting > 0).then(|| {
            let label = match self.plugins_waiting {
                1 => "1 plugin needs your OK".to_string(),
                n => format!("{n} plugins need your OK"),
            };
            let open = command_button("note:plugins:open", "Plugins", MenuCommand::Plugins, emit.clone());
            note("note:plugins", Alert::new(Tone::Info, label), Some(open), Note::Plugins, &emit, cx)
        });
        let status = self
            .status
            .map(|s| note("status", Alert::new(Tone::Danger, s.to_string()), None, Note::Status, &emit, cx));
        let notes = div()
            .absolute()
            .left(px(16.0))
            .bottom(px(16.0))
            .max_w(px(NOTE_WIDTH))
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .children(waiting)
            .children(status);
        Some(notes.into_any_element())
    }

    /// §17.3's relaunch banner: what an agent asked for, and the two answers
    /// a person has — **Restart** and **Not now**. Drawn above the dock while
    /// the window's `relaunch_banner` is set; Weave never restarts on its own
    /// (D79).
    pub(crate) fn banner(&self, cx: &mut Context<WeaveWindow>) -> Option<AnyElement> {
        let reason = self.relaunch?;
        ensure_lace(self.theme, cx);
        let emit = MenuEmitter::of(cx);
        let answer = |restart| MenuCommand::Relaunch { restart };
        let restart = command_button("banner:relaunch:restart", "Restart", answer(true), emit.clone());
        let dismiss = command_button("banner:relaunch:dismiss", "Not now", answer(false), emit);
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
}

/// A note: *alert*, a button of its own, and a cross that puts it away. What
/// lies under it gets no clicks through it.
fn note(
    selector: &'static str,
    alert: Alert,
    button: Option<AnyElement>,
    which: Note,
    emit: &MenuEmitter,
    cx: &gpui_kit::App,
) -> AnyElement {
    let emit = emit.clone();
    let ink = cx.theme().foreground;
    let cross = lace_widgets::glyph::painter(move |b, window, _| {
        lace_widgets::glyph::paint_cross(window, b, ink, 8.0);
    });
    let close = ToolButton::new(SharedString::from(format!("{selector}:close:button")), "")
        .auto_raise()
        .icon(div().size(menu_px(lace_widgets::icons::SIZE)).child(cross))
        .on_click(move |window, cx| emit.emit(MenuCommand::Dismiss(which), window, cx));
    div()
        .id(selector)
        .debug_selector(sel(selector.to_string()))
        .occlude()
        .max_w_full()
        .flex()
        .items_center()
        .gap_2()
        .pr_2()
        .rounded(px(cx.lace().frame_radius))
        .bg(cx.theme().popover)
        .border_1()
        .border_color(cx.theme().border)
        .shadow_md()
        .child(div().flex_1().min_w_0().child(alert))
        .children(button)
        .child(div().debug_selector(sel(format!("{selector}:close"))).child(close))
        .into_any_element()
}

/// A Lace `PushButton` labelled *label*, under the debug selector *selector*
/// (the button's own element id is `selector:button`), that sends *command*
/// and leaves the keyboard where that puts it: the relaunch banner's two
/// answers (§17.3), and the way to the Plugins dialog from its note.
fn command_button(selector: &str, label: &str, command: MenuCommand, emit: MenuEmitter) -> AnyElement {
    let button = crate::lace_button(format!("{selector}:button"), label).on_click(move |window, cx| {
        emit.emit(command.clone(), window, cx);
    });
    div().debug_selector(sel(selector.to_string())).child(button).into_any_element()
}

/// The icon for each of Weave's standard node classes in the Browse menu.
fn standard_class_icon(class: &str) -> Option<&'static str> {
    Some(match class {
        "Input" => "number-123",
        "Math" => "math-symbols",
        "List" => "list-numbers",
        "Logic" => "binary-tree-2",
        "Array" => "matrix",
        "Statistics" => "chart-covariate",
        "Signal" => "wave-sine",
        "Table" => "table",
        "Text" => "file-text",
        "File" => "folder-open",
        "Search" => "search",
        "Display" => "device-desktop-analytics",
        "Utility" => "tool",
        "Demo" => "stopwatch",
        _ => return None,
    })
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

    #[test]
    fn every_standard_class_has_an_embedded_icon() {
        for class in [
            "Input",
            "Math",
            "List",
            "Array",
            "Statistics",
            "Signal",
            "Table",
            "Text",
            "File",
            "Search",
            "Display",
            "Utility",
            "Demo",
        ] {
            let stem = standard_class_icon(class).unwrap_or_else(|| panic!("{class}: no class icon"));
            assert!(crate::icons::header_icon(stem, 400).is_some(), "{class}: missing icon {stem}");
        }
        assert_eq!(standard_class_icon("UnknownClass"), None);
    }
}

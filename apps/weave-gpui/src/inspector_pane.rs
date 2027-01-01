// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The inspector: the window's node panels, which draw the selected node's (or
//! the node they are pinned to) `Form` as GPUI Kit widgets -- text inputs with
//! steppers, checkboxes, drop-downs, buttons, progress bars, read-outs, path
//! pickers, Markdown, code and diff boxes, plots, trees and tables -- each edit
//! one `param.set`, and the layouts that put the panels back. The views a tree
//! or table field shows are kept here, with the folders open in them, so a
//! node's tree opens and closes as one wherever it shows.
//!
//! [`InspectorPanel`] is a component the window owns. It draws from a
//! read-only [`InspectorCtx`] -- the canvas's graph and forms, the theme, the
//! extensions and the panels, plus the window's inline editors -- and never
//! sees the window itself: what a person does in it comes back as an
//! [`InspectorCommand`] (`SetParam`, `Press`, `TogglePin`, a list edit, ...),
//! which the window runs in its one dispatch method,
//! [`WeaveWindow::inspector_command`].

use lace_widgets::dialogs::{FileDialogOptions, pick_path};

use super::*;
use crate::option_dialog::OptionTarget;

mod component_pane;
mod component_parts;
mod drawn_pane;
pub(crate) use drawn_pane::bind_point_keys;

/// A field as the shell's callers and its tests name it: `(uid, field,
/// place)`, the place `node` or a panel's key.
pub type Slot = (String, String, String);

/// What the inspector asks of the window: an edit to send, an action to
/// press, a panel to pin; and, routed back to the inspector through the
/// window's dispatch, what its own views reported.
#[derive(Clone)]
pub enum InspectorCommand {
    /// A form edit: *value* is the field's widget value (one `param.set`).
    SetParam { uid: String, field: Field, value: J },
    /// Press action *name* of node *uid* (`CanvasView::press`).
    Press { uid: String, name: String },
    /// Select node *uid* and bring it into view on the canvas.
    FocusNode(String),
    /// Pin panel *key* to what it shows, or unpin it.
    TogglePin(String),
    /// The pointer took hold of a slider, a dial or a handle of node *uid*:
    /// what it changes until [`EndDrag`](Self::EndDrag) is one undo step.
    BeginDrag { uid: String, commit: weave_view::component::Commit },
    /// A slider, dial or handle moved to *value* (a widget value): part of
    /// the drag under way, or an edit of its own (an arrow key).
    Slide { uid: String, field: Field, value: J },
    /// The pointer let go.
    EndDrag,
    /// Give the drag up: back to the values it started with.
    CancelDrag,
    /// Set view state *name* of component *control*: a section, a tab.
    ViewState { uid: String, control: String, name: String, value: J },
    /// A click in a drawing: set these controls, then press that button,
    /// as one undo step.
    Choose { uid: String, choice: weave_view::component::Choose },
    /// The right button went down on what shows field *name*: the menu
    /// that opens is that field's.
    /// Its menu also offers to remove the point the press was on: the field's
    /// value `without` it. *place* is where: `node`, or a panel's key.
    FieldMenu { uid: String, name: String, place: String, without: Option<J> },
    /// The right button went down at the window point *at* in a panel, on
    /// what shows node or group *shown*: the menu that opens is that one's,
    /// unless a field was pressed.
    PanelMenu { shown: String, at: weave_view::Point },
    /// A path field's value set to *path* (the dialog's pick or a recent
    /// path), and remembered when the field keeps a history.
    ChoosePath { uid: String, field: Field, path: String },
    /// Put *path* first among a history path field's recent paths (a blank
    /// one is not remembered).
    RememberPath { uid: String, name: String, path: String },
    /// Edit the `list` field of *slot* with *op*.
    ListEdit { slot: Slot, op: ListOp },
    /// Add *path* as the last item of the `list` field of *slot*, unless it
    /// is there already.
    ListAddPath { slot: Slot, path: String },
    /// The item view of *slot* was edited to *value*.
    #[doc(hidden)]
    ItemValue { slot: Slot, value: J },
    /// Rows of the item view of *slot* were ticked or unticked.
    #[doc(hidden)]
    ItemsTicked { slot: Slot, model: Entity<ItemModel> },
    /// Row *row* of a plain tree in *slot* became current.
    #[doc(hidden)]
    ItemCurrent { slot: Slot, row: NodeId },
    /// A permission tree in *slot* opened or closed a folder.
    #[doc(hidden)]
    TreeChanged { slot: Slot, model: Entity<ItemModel> },
    /// A permission tree's box at *row* was clicked.
    #[doc(hidden)]
    PermissionClicked { slot: Slot, row: NodeId, model: Entity<ItemModel> },
    /// A lazy table asks for rows `first .. first + count`.
    #[doc(hidden)]
    FetchRows { slot: Slot, model: Entity<ItemModel>, first: usize, count: usize },
}

/// How the inspector's widgets reach the window: each sends one
/// [`InspectorCommand`] to [`WeaveWindow::inspector_command`].
#[derive(Clone)]
pub(crate) struct Emitter(gpui_kit::WeakEntity<WeaveWindow>);

impl Emitter {
    pub(crate) fn of(cx: &Context<WeaveWindow>) -> Self {
        Emitter(cx.weak_entity())
    }

    /// Open the settings of a tick list's entry.
    fn open_option(&self, target: OptionTarget, window: &mut Window, cx: &mut App) {
        let action = crate::option_dialog::OptionDialogAction::Open(target);
        let _ = self.0.update(cx, |w, cx| w.option_dialog_action(action, window, cx));
    }

    pub(crate) fn emit(&self, command: InspectorCommand, cx: &mut App) {
        let _ = self.0.update(cx, |w, cx| w.inspector_command(command, cx));
    }

    fn emit_async(&self, command: InspectorCommand, cx: &mut gpui_kit::AsyncApp) {
        let _ = self.0.update(cx, |w, cx| w.inspector_command(command, cx));
    }
}

/// What the inspector draws from: the window's state, read only, and its
/// inline editors (which the inspector's text boxes live in).
pub(crate) struct InspectorCtx<'a> {
    pub(crate) canvas: &'a CanvasView<SharedClient>,
    pub(crate) theme: &'a NodeTheme,
    pub(crate) extensions: &'a weave_gpui_ext::ExtensionRegistry,
    pub(crate) panels: &'a weave_view::panels::Panels,
    pub(crate) font_scale: f32,
    pub(crate) font: Option<&'a SharedString>,
    pub(crate) panel_accent: bool,
    pub(crate) edits: &'a mut EditBuffer,
    pub(crate) host: Rc<dyn weave_gpui_ext::ExtensionHost>,
    pub(crate) emit: Emitter,
}

/// An [`InspectorCtx`] over window *w* (a `&mut WeaveWindow`), borrowing
/// each of its fields on its own so `w.inspector` stays free to draw.
macro_rules! inspector_ctx {
    ($w:expr, $cx:expr) => {
        $crate::inspector_pane::InspectorCtx {
            host: $crate::DockHost::extension_host_over(&$w.canvas.client, $w.host.ext_notice.clone(), $cx),
            emit: $crate::inspector_pane::Emitter::of($cx),
            canvas: &$w.canvas,
            theme: &$w.style.theme,
            extensions: &$w.extensions,
            panels: &$w.panels,
            font_scale: $w.style.font_scale,
            font: $w.style.font.as_ref(),
            panel_accent: $w.style.panel_accent,
            edits: &mut $w.edits,
        }
    };
}
pub(crate) use inspector_ctx;

/// What the inspector's rows are drawn in: the window's read-only state and
/// inline editors, the window being painted, and the window's context. It
/// borrows the window's context, never the window itself.
struct RenderCx<'a, 'b, 'w> {
    ctx: &'a mut InspectorCtx<'b>,
    window: &'a mut Window,
    cx: &'a mut Context<'w, WeaveWindow>,
}

/// A field of a node as a row draws it: the node, the field, and the place
/// it is drawn in (a panel's key, or `node`).
#[derive(Clone, Copy)]
pub(crate) struct FieldRef<'a> {
    pub(crate) uid: &'a str,
    pub(crate) f: &'a Field,
    pub(crate) place: &'a str,
}

impl FieldRef<'_> {
    /// Sets the field to a widget value, as one `param.set`.
    fn setter(self, emit: &Emitter) -> column_picker::SetValue {
        let (emit, uid, field) = (emit.clone(), self.uid.to_string(), self.f.clone());
        std::rc::Rc::new(move |value, cx| {
            let command = InspectorCommand::SetParam { uid: uid.clone(), field: field.clone(), value };
            emit.emit(command, cx);
        })
    }
}

use component_pane::component;
use component_parts::Shown;

/// A field of a node drawn in a panel: the node, the field, the place it is
/// drawn in, and the panel's selector prefix (`""` in the first inspector,
/// `<key>/` in the others).
#[derive(Clone, Copy)]
struct PanelField<'a> {
    uid: &'a str,
    f: &'a Field,
    prefix: &'a str,
    place: &'a str,
    /// How wide the caption column is.
    column: Pixels,
}

impl<'a> PanelField<'a> {
    /// The field as the widgets that draw it name it.
    fn field(&self) -> FieldRef<'a> {
        FieldRef { uid: self.uid, f: self.f, place: self.place }
    }
}

/// What a panel draws: the node or group it is titled for (the selected one,
/// or the one it is pinned to or mirrors), the panel's key, and the selector
/// prefix of its parts.
#[derive(Clone, Copy)]
struct PanelShown<'a> {
    key: &'a str,
    prefix: &'a str,
    target: Option<&'a str>,
    group: Option<&'a weave_view::GroupBox>,
}

/// The inspector's own state: the tree and table views it has built, the
/// folders open in them, and the Manage Layouts dialog.
#[derive(Default)]
pub struct InspectorPanel {
    /// The tree and table views, per field and place.
    pub(crate) item_views: BTreeMap<FieldKey, ItemSlot>,
    /// The folders open in each (node, field)'s permission tree, one set
    /// for every place it shows (the node, its panels), so they open and
    /// close together.
    pub(crate) tree_open: HashMap<(String, String), Opened>,
    /// The Manage Layouts dialog: its list, its name fields, what is wrong.
    pub(crate) layout_draft: Option<weave_view::panels::LayoutDraft>,
    pub(crate) layout_names: Vec<Entity<InputState>>,
    pub(crate) layout_problem: Option<String>,
    /// What its views report back through (kept while the views live).
    subscriptions: Vec<Subscription>,
}

/// How a node's form rows are drawn: the canvas zoom, each tall row's
/// share of the node's spare height, and the caption column's width.
#[derive(Clone, Copy)]
pub(crate) struct RowGeometry {
    pub(crate) zoom: f32,
    pub(crate) extra: f32,
    pub(crate) column: Pixels,
}

/// The width of a form's caption column in text of *size*: the widest
/// caption among the visible *fields* in it (Qt's `QFormLayout` label
/// column).
pub(crate) fn caption_column(
    fields: &[Field],
    size: Pixels,
    font_family: Option<&SharedString>,
    window: &mut Window,
) -> Pixels {
    let mut font = window.text_style().font();
    if let Some(family) = font_family {
        font.family = family.clone();
    }
    fields
        .iter()
        .filter(|f| f.has_row() && f.in_caption_column())
        .filter_map(|f| f.caption.as_deref())
        .map(|c| {
            let text = caption_text(c);
            let run = gpui_kit::TextRun {
                len: text.len(),
                font: font.clone(),
                color: gpui_kit::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window.text_system().layout_line(&text, size, &[run], None).width
        })
        .fold(px(0.0), |a, b| if b > a { b } else { a })
        // Rounded up, so a caption never wraps for a fraction of a pixel.
        .ceil()
}

/// A node's lost stream chunks as one line, ports in the node's order:
/// `Stream truncated: 17 chunks dropped (frames 15, log 2)`. `None` when
/// nothing was dropped, so a panel shows nothing for a whole stream.
///
/// `stream_dropped` counts the chunks a node's stream ports lost to the live
/// mailbox's byte cap (`node.live`'s `"truncated"`, summed over its runs): the
/// stream a panel draws is shorter than the node sent, and this is the only
/// sign a person gets of it (`P7`).
fn stream_dropped_note(dropped: &BTreeMap<String, u64>) -> Option<String> {
    let total: u64 = dropped.values().sum();
    if total == 0 {
        return None;
    }
    let ports: Vec<String> =
        dropped.iter().filter(|(_, n)| **n > 0).map(|(port, n)| format!("{port} {n}")).collect();
    let chunks = if total == 1 { "chunk" } else { "chunks" };
    Some(format!("Stream truncated: {total} {chunks} dropped ({})", ports.join(", ")))
}

/// A caption as a node shows it: ending in a colon.
fn caption_text(c: &str) -> String {
    if c.ends_with(':') { c.to_string() } else { format!("{c}:") }
}

/// A tree or table view of a field: what it was built from, and the
/// tree items' values by row id.
pub(crate) struct ItemSlot {
    pub(crate) shown: J,
    pub(crate) widget: Widget,
    pub(crate) model: Entity<ItemModel>,
    pub(crate) view: Entity<ItemView>,
    pub(crate) values: Vec<J>,
    /// Edits go to the server (a named, enabled field).
    pub(crate) live: bool,
    /// A `list`'s add field, kept over rebuilds.
    pub(crate) entry: Option<Entity<InputState>>,
    /// The row to make current when the view is next built.
    pub(crate) follow: Option<usize>,
    /// Empty the add field on the next render (an item was added).
    pub(crate) clear_entry: bool,
}

/// What a `list` field's buttons do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListOp {
    /// Add the add field's text as the last item.
    Add,
    /// Remove the current item.
    Remove,
    /// Move the current item by this many rows.
    Move(i64),
    /// Pick a file or folder (the list's `browse`) and add its path.
    Browse,
}

/// A JSON cell as an item-view value (anything but a scalar as its text).
fn item_value(v: &J) -> ItemValue {
    match v {
        J::Null => ItemValue::Empty,
        J::Bool(b) => ItemValue::Bool(*b),
        J::Number(n) => {
            n.as_i64().map_or_else(|| ItemValue::Float(n.as_f64().unwrap_or(0.0)), ItemValue::Int)
        }
        J::String(s) => ItemValue::from(s.as_str()),
        other => ItemValue::from(weave_view::form::py_str(other)),
    }
}

/// An item-view value as a JSON cell.
fn item_json(v: &ItemValue) -> J {
    match v {
        ItemValue::Empty => J::Null,
        ItemValue::Bool(b) => json!(b),
        ItemValue::Int(i) => json!(i),
        ItemValue::Float(f) => json!(f),
        ItemValue::Text(s) => json!(s.as_ref()),
    }
}

/// *values*[*id*] = *v*, growing *values* as needed.
fn put_value(values: &mut Vec<J>, id: NodeId, v: J) {
    if values.len() <= id {
        values.resize(id + 1, J::Null);
    }
    values[id] = v;
}

/// The row a permission tree puts under a folder not listed yet, so it
/// can be opened (its value is null).
const UNLISTED: &str = "\u{2026}";

/// A permission tree as it is built: its model, and each row's value.
struct TreeEdit<'a> {
    model: &'a mut ItemModel,
    values: &'a mut Vec<J>,
}

impl TreeEdit<'_> {
    /// Folder *parent*'s rows, from its listing: each entry's name, its path
    /// as the row's value, and a folder an [`UNLISTED`] row of its own.
    fn fill(&mut self, parent: NodeId, entries: Vec<(String, String, bool)>) {
        for c in self.model.children(Some(parent)).to_vec() {
            self.model.remove(c);
        }
        for (name, path, dir) in entries {
            let id = self.model.add_row(Some(parent), vec![ItemValue::from(name.as_str())]);
            self.model.set_editable(id, false);
            put_value(self.values, id, J::String(path));
            if dir {
                let below = self.model.add_row(Some(id), vec![ItemValue::from(UNLISTED)]);
                self.model.set_editable(below, false);
                put_value(self.values, below, J::Null);
            }
        }
    }
}

/// Which folders of a permission tree are open: those opened, and those
/// closed (a root is open until it is closed, a folder below closed until
/// it is opened).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Opened {
    open: std::collections::BTreeSet<String>,
    closed: std::collections::BTreeSet<String>,
}

impl Opened {
    /// Whether folder *path* is open; *root*s start open.
    fn is_open(&self, path: &str, root: bool) -> bool {
        if root { !self.closed.contains(path) } else { self.open.contains(path) }
    }

    fn set(&mut self, path: &str, on: bool) {
        let (add, drop) =
            if on { (&mut self.open, &mut self.closed) } else { (&mut self.closed, &mut self.open) };
        add.insert(path.to_string());
        drop.remove(path);
    }
}

/// Where a permission tree's folders are read from: the node, its field, and
/// the canvas whose client lists them.
#[derive(Clone, Copy)]
struct TreeSource<'a> {
    canvas: &'a CanvasView<SharedClient>,
    uid: &'a str,
    field: &'a str,
}

impl TreeSource<'_> {
    /// Folder *path*'s entries, as `(name, path, is_folder)` (`fs.list`, a
    /// read through the canvas's own client); a folder that cannot be listed
    /// has none.
    fn entries(&self, path: &str) -> Vec<(String, String, bool)> {
        let params = json!({"uid": self.uid, "name": self.field, "path": path});
        let Ok(out) = self.canvas.client.clone().call("fs.list", params) else {
            return Vec::new();
        };
        out["entries"]
            .as_array()
            .map(|e| {
                e.iter()
                    .filter_map(|e| {
                        Some((
                            e["name"].as_str()?.to_string(),
                            e["path"].as_str()?.to_string(),
                            e["dir"].as_bool()?,
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// A field of a node as the server names it: the node's uid and the field's
/// name.
#[derive(Clone, Copy)]
struct FieldId<'a> {
    uid: &'a str,
    name: &'a str,
}

/// Cells of table display *id*, `node.table`: rows `row .. row+rows` (`None`:
/// to the end), all columns.
fn table_window(
    canvas: &CanvasView<SharedClient>,
    id: FieldId<'_>,
    row: usize,
    rows: Option<usize>,
) -> Result<J, weave_view::ViewError> {
    let mut params = json!({"uid": id.uid, "name": id.name, "row": row});
    if let Some(n) = rows {
        params["rows"] = json!(n);
    }
    canvas.client.clone().call("node.table", params)
}

/// The folders under *parent* in *tree* that *open* names, listed (from
/// *src*) and opened, and theirs below them: a permission tree opened as
/// another place shows it.
fn open_saved(src: TreeSource<'_>, tree: &mut TreeEdit<'_>, parent: NodeId, open: &Opened) {
    for id in tree.model.children(Some(parent)).to_vec() {
        let Some(J::String(path)) = tree.values.get(id).cloned() else { continue };
        if !open.is_open(&path, false) || tree.model.children(Some(id)).is_empty() {
            continue;
        }
        let unlisted =
            tree.model.children(Some(id)).first().is_some_and(|c| tree.values.get(*c).is_none_or(J::is_null));
        if unlisted {
            let entries = src.entries(&path);
            tree.fill(id, entries);
        }
        tree.model.set_expanded(id, true);
        open_saved(src, tree, id, open);
    }
}

/// The folders open and closed in tree *m*, and *before*'s for folders it
/// does not hold (not listed here yet): what every place showing it should
/// open.
fn open_folders(m: &ItemModel, values: &[J], before: &Opened) -> Opened {
    let mut out = before.clone();
    for (id, v) in values.iter().enumerate() {
        let J::String(path) = v else { continue };
        let Some(n) = m.node(id) else { continue };
        if !n.children.is_empty() {
            out.set(path, n.expanded);
        }
    }
    out
}

/// Every path row's box from the *rules* (and *ceiling*), as Qt's
/// permission tree shows them: unchecked blocked, partial read, checked
/// read and write. Not *live*: shown, not clickable.
pub(crate) fn paint_permissions(
    m: &mut ItemModel,
    values: &[J],
    rules: &J,
    ceiling: Option<&weave_view::permissions::Modes>,
    live: bool,
) {
    let modes = permissions::modes_of(rules);
    for (id, v) in values.iter().enumerate() {
        let J::String(path) = v else { continue };
        if !m.contains(id) {
            continue;
        }
        let state = match permissions::effective(&modes, ceiling, path).as_str() {
            "read_write" => CheckState::Checked,
            "read" => CheckState::Partial,
            _ => CheckState::Unchecked,
        };
        m.set_checkable(id, Some(state));
        m.set_enabled(id, live);
    }
}

/// A field's value as its text input shows it.
pub(crate) fn input_text(f: &Field) -> String {
    match (&f.widget, &f.value) {
        (Widget::Float { decimals, .. }, v) => {
            format!("{:.*}", *decimals as usize, v.as_f64().unwrap_or(0.0))
        }
        (Widget::Int { .. }, v) => v.as_i64().unwrap_or(0).to_string(),
        (_, J::String(s)) => s.clone(),
        (_, other) => weave_view::form::py_str(other),
    }
}

/// A tree field's model: its items, ticked from *value* when checkable,
/// else the item whose value it is current; *values* gets each row's value.
fn tree_model(
    items: &[TreeItem],
    checkable: bool,
    value: &J,
    values: &mut Vec<J>,
) -> (ItemModel, Mode, Option<usize>) {
    let mut m = ItemModel::new([""]);
    add_tree_items(&mut m, None, items, values);
    let mut current = None;
    if checkable {
        let ticked = value.as_array().cloned().unwrap_or_default();
        for (id, on) in tree_ticks(items, &ticked).into_iter().enumerate() {
            m.set_checkable(id, Some(if on { CheckState::Checked } else { CheckState::Unchecked }));
        }
        m.sync_tristate();
    } else {
        current = values.iter().position(|v| v == value && !v.is_null());
    }
    m.expand_all();
    (m, Mode::Tree, current)
}

/// Add *items* (and their children) under *parent*, read-only, each
/// row's value in *values*.
fn add_tree_items(m: &mut ItemModel, parent: Option<NodeId>, items: &[TreeItem], values: &mut Vec<J>) {
    for item in items {
        let id = m.add_row(parent, vec![ItemValue::from(item.label.as_str())]);
        m.set_editable(id, false);
        if values.len() <= id {
            values.resize(id + 1, J::Null);
        }
        values[id] = item.value.clone();
        add_tree_items(m, Some(id), &item.children, values);
    }
}

/// The width of a tick list's column of pencils, px at scale 1.
const PENCIL_COLUMN: f32 = 34.0;

/// The pencil beside each of *items* that has settings, by its row; *open* is
/// given the entry. `None` when no entry has any.
fn option_pencils(
    items: &[TreeItem],
    open: impl Fn(TreeItem, &mut Window, &mut App) + 'static,
) -> Option<lace_widgets::views::Delegate> {
    let mut all = Vec::new();
    TreeItem::walk(items, &mut all);
    let rows: Vec<Option<TreeItem>> =
        all.into_iter().map(|i| (!i.settings.is_empty()).then(|| i.clone())).collect();
    if rows.iter().all(Option::is_none) {
        return None;
    }
    let open = Rc::new(open);
    Some(lace_widgets::views::Delegate::custom(move |ctx, _, cx| {
        let Some(Some(item)) = rows.get(ctx.node) else { return div().into_any_element() };
        let id = format!("option-edit:{}", weave_view::form::option_key(&item.value));
        let tip = SharedString::from(format!("Settings for {}", item.label));
        let (open, item) = (open.clone(), item.clone());
        let button = ToolButton::new(ElementId::Name(SharedString::from(format!("{id}:button"))), "");
        let button = match ButtonIcon::new("pencil", weave_view::component::buttons::Tone::Neutral) {
            Some(icon) => button.icon(icon.draw(cx.theme().foreground)),
            None => button,
        };
        div()
            .id(SharedString::from(id.clone()))
            .debug_selector(sel(id))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(button.on_click(move |window, cx| open(item.clone(), window, cx)))
            .into_any_element()
    }))
}

/// A table of *value*'s rows, each editable or not.
fn table_model(value: &J, columns: &[String], editable: bool) -> ItemModel {
    let (columns, rows) = table_parts(value, columns);
    let mut m = ItemModel::table(columns, rows.iter().map(|r| r.iter().map(item_value).collect()));
    for id in 0..rows.len() {
        m.set_editable(id, editable);
    }
    m
}

/// The mark drawn for a missing table cell so it cannot be confused with an
/// empty text cell (which stays blank). Copying reads `ItemValue::Empty` as
/// empty text (`""`).
const MISSING_CELL_MARK: &str = "—";

/// Delegate for read-only table displays: `true`/`false` for booleans, empty
/// string stays empty, and missing cells show [`MISSING_CELL_MARK`] muted.
fn table_cell_delegate() -> lace_widgets::views::Delegate {
    lace_widgets::views::Delegate::custom(|ctx, _, cx| match ctx.value {
        ItemValue::Empty => div()
            .debug_selector(sel(format!("missing-cell:{}:{}", ctx.node, ctx.column)))
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(cx.theme().muted_foreground)
            .opacity(0.6)
            .child(MISSING_CELL_MARK)
            .into_any_element(),
        other => div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(other.display(None))
            .into_any_element(),
    })
}

/// The model and its view. A table's last column takes what its box has
/// left, so a narrow table fills its node or panel; a wide one still
/// scrolls. A tree's one column is its box's width, long names eliding.
/// Read-only table displays render missing cells with [`table_cell_delegate`].
fn new_item_view(
    model: ItemModel,
    mode: Mode,
    current: Option<usize>,
    read_only_table: bool,
    pencils: Option<lace_widgets::views::Delegate>,
    cx: &mut App,
) -> (Entity<ItemModel>, Entity<ItemView>) {
    let header = mode == Mode::Table;
    let cols = model.column_count();
    let last = if header || mode == Mode::Tree { cols.checked_sub(1) } else { None };
    let model = cx.new(|_| model);
    let view = cx.new(|cx| {
        let mut v = ItemView::new(&model, mode, cx).header(header);
        if read_only_table && header {
            let del = table_cell_delegate();
            for ix in 0..cols {
                let col = if Some(ix) == last {
                    lace_widgets::views::Column::stretch()
                } else {
                    lace_widgets::views::Column::default()
                };
                v = v.column(ix, col.delegate(del.clone()));
            }
        } else if let Some(pencils) = pencils {
            v = v
                .column(0, lace_widgets::views::Column::stretch())
                .column(1, lace_widgets::views::Column::fixed(PENCIL_COLUMN).delegate(pencils));
        } else if let Some(ix) = last {
            v = v.column(ix, lace_widgets::views::Column::stretch());
        }
        match current {
            Some(id) => v.with_selected(&[id], cx),
            None => v,
        }
    });
    (model, view)
}

/// *parent*'s rows, depth first.
fn walk_rows(m: &ItemModel, parent: Option<NodeId>, out: &mut Vec<NodeId>) {
    for &id in m.children(parent) {
        out.push(id);
        walk_rows(m, Some(id), out);
    }
}

/// The rows of a `node.table` window's cells.
fn table_cells(w: &J) -> Vec<Vec<ItemValue>> {
    w["cells"]
        .as_array()
        .map(|r| {
            r.iter()
                .map(|r| r.as_array().map(|c| c.iter().map(item_value).collect()).unwrap_or_default())
                .collect()
        })
        .unwrap_or_default()
}

/// *row* with field *f*'s caption: in the caption column (`column` wide,
/// Qt's `QFormLayout`, so the widgets beside them line up), or beside it.
fn with_caption(row: gpui_kit::Div, f: &Field, column: Pixels, key: &str) -> gpui_kit::Div {
    match &f.caption {
        Some(c) if f.in_caption_column() => {
            row.child(hinted_caption(f, key).flex_none().w(column).whitespace_nowrap().child(caption_text(c)))
        }
        Some(c) if !c.is_empty() => row.child(hinted_caption(f, key).flex_none().child(caption_text(c))),
        _ => row,
    }
}

/// Field *f* without its caption, which stands above it and says its
/// description.
fn uncaptioned(f: &Field) -> Field {
    Field { caption: None, label_above: false, tooltip: String::new(), ..f.clone() }
}

/// The box a row's caption sits in, which says field *f*'s description.
/// *key* names the row.
fn hinted_caption(f: &Field, key: &str) -> gpui_kit::Stateful<gpui_kit::Div> {
    let id = format!("caption:{key}");
    div().id(SharedString::from(id.clone())).debug_selector(sel(id)).hint(f.tooltip.clone())
}

/// *el*, saying field *f*'s description on hover: a checkbox, a button, or a
/// row that has no caption to say it.
fn hinted(el: impl IntoElement, f: &Field, key: String) -> gpui_kit::Stateful<gpui_kit::Div> {
    div().id(SharedString::from(format!("hinted:{key}"))).child(el).hint(f.tooltip.clone())
}

/// *row* with field *f*'s caption as a panel shows it: as in a node, but
/// the column takes at most [`PANEL_CAPTION`] of the row, and a longer
/// caption breaks into lines. One line sits level with a control's.
fn with_panel_caption(row: gpui_kit::Div, f: &Field, column: Pixels, key: &str, cx: &App) -> gpui_kit::Div {
    let Some(c) = f.caption.as_deref().filter(|c| !c.is_empty()) else { return row };
    let id = format!("caption:{key}");
    let text = panel_line(cx)
        .id(SharedString::from(id.clone()))
        .debug_selector(sel(id))
        .hint(f.tooltip.clone())
        .whitespace_normal()
        .child(SharedString::from(caption_text(c)));
    row.child(if f.in_caption_column() {
        // Text is broken by its characters' widths, which add up to a little
        // more than the line drawn, whose width the column has.
        let slack = px(cx.global::<lace_widgets::LaceStyle>().font_size * 0.25);
        text.flex_none().w(column + slack).max_w(gpui_kit::relative(PANEL_CAPTION))
    } else {
        text.flex_none()
    })
}

/// The room above a heading's text, so that it stands nearer the rows it
/// names than the ones before it.
const HEADING_ROOM: f32 = 6.0;

/// The most of a panel's width its caption column takes.
const PANEL_CAPTION: f32 = 0.45;

/// The line between a form's groups and behind a title. Lace's own separator
/// is a frame's colour, which nearly vanishes on a node's body; this one is a
/// share of the text's colour, so it shows in every theme.
fn form_line(ink: Hsla) -> gpui_kit::Div {
    div().h(px(1.0)).w_full().flex_none().bg(ink.opacity(0.10))
}

/// The height of one line of text in a panel's row.
fn panel_line_height(cx: &App) -> f32 {
    let style = cx.global::<lace_widgets::LaceStyle>();
    (style.font_size * 1.5).min(style.control_height)
}

/// Text in a panel's row, its first line level with a control's text.
fn panel_line(cx: &App) -> gpui_kit::Div {
    let style = cx.global::<lace_widgets::LaceStyle>();
    let line = panel_line_height(cx);
    div().line_height(px(line)).py(px((style.control_height - line) / 2.0))
}

/// *el*, a control that scrolls, keeping the wheel to itself: at either end
/// of its content, too, the canvas under it does not zoom.
pub(crate) fn keep_wheel(el: gpui_kit::Div) -> gpui_kit::Div {
    el.on_scroll(|_, _, cx| cx.stop_propagation())
}

/// A one-line control's box in a field row, a rem and a half tall so it
/// zooms with the node.
fn control_box(selector: String, control: impl IntoElement) -> gpui_kit::Div {
    div().flex_1().h(gpui_kit::rems(1.5)).debug_selector(sel(selector)).child(control)
}

/// A node field's row as [`InspectorPanel::node_field`] lays it out: its
/// selector id, the row itself, the caption column's width, a tall
/// control's height, and the zoom and font scale.
struct FieldRow {
    id: String,
    row: gpui_kit::Div,
    column: Pixels,
    tall: Pixels,
    z: f32,
    fs: f32,
}

/// What one split (or pane) of a group's inspector is drawn in: the
/// group, its id, and the panel's prefix and key.
#[derive(Clone, Copy)]
struct InspectorSplitProps<'a> {
    id: &'a str,
    g: &'a weave_view::GroupBox,
    prefix: &'a str,
    key: &'a str,
}

/// The selector-id stem of field *f* in a panel: `<prefix>field:<key>`.
fn panel_field_id(f: &Field, prefix: &str) -> String {
    format!("{prefix}field:{}", f.name.clone().unwrap_or_else(|| f.kind.clone()))
}

/// A field's *slot* as the shell names it.
fn slot_of(key: &FieldKey) -> Slot {
    (key.uid.clone(), key.field.clone(), key.part.place().to_owned())
}

/// Field *name* of node *uid* as its form has it.
fn form_field(canvas: &CanvasView<SharedClient>, uid: &str, name: &str) -> Option<Field> {
    canvas.form(uid).and_then(|form| form.fields.into_iter().find(|f| f.name.as_deref() == Some(name)))
}

/// Whether field *name* of node *uid* backs an input a wire feeds (its row
/// greys out while it does).
fn field_wired(canvas: &CanvasView<SharedClient>, uid: &str, name: &str) -> bool {
    canvas.graph.nodes.get(uid).is_some_and(|n| {
        n.inputs.iter().any(|p| p.connected && p.name == name)
            && n.params.iter().any(|p| p.backs_input && p.name == name)
    })
}

/// Field *name* of node *uid* as its menu sees it (greyed out while a wire
/// feeds it, as the row is), and as the kind declares it (its value the
/// default).
pub fn menu_field(
    canvas: &CanvasView<SharedClient>,
    extensions: &weave_gpui_ext::ExtensionRegistry,
    uid: &str,
    name: &str,
) -> Option<(Field, Option<Field>)> {
    let node = canvas.graph.nodes.get(uid)?;
    let mut field = canvas.form(uid)?.get(name)?.clone();
    field.enabled &= !field_wired(canvas, uid, name);
    let default =
        canvas.kinds.get(&node.kind).and_then(|decl| Form::from_declaration(decl).get(name).cloned());
    if matches!(field.widget, Widget::Opaque { .. }) && !extensions.has_control_renderer(&field.kind) {
        field.enabled = false;
    }
    Some((field, default))
}

/// Lace's widget style, for the LaceStyle controls (installed with the
/// theme; a window made without one gets *theme*'s here), and Weave's icon
/// sets: the menu icons first, then the control icons, as Qt's menus look
/// a stem up.
pub(crate) fn ensure_lace(theme: &NodeTheme, cx: &mut App) {
    if !cx.has_global::<lace_widgets::LaceStyle>() {
        let chrome = &theme.chrome;
        lace_widgets::install(lace_widgets::LaceStyle::new(chrome, &lace_gpui::engine::build(chrome)), cx);
    }
    if !cx.has_global::<lace_widgets::icons::Icons>() {
        use lace_widgets::icons::{IconSet, register};
        register(IconSet::from_static("weave-menu", icons::MENU_ICONS), cx);
        register(IconSet::from_static("weave-widget", icons::WIDGET_ICONS), cx);
        // The minimap's buttons and the menus' entries for the same thing
        // have the same icon.
        register(IconSet::from_static("weave-minimap", icons::MINIMAP_ICONS), cx);
    }
}

/// Lace's `QPushButton` labelled *label*, with the icon Weave has for it.
pub(crate) fn push_button(
    theme: &NodeTheme,
    id: impl Into<SharedString>,
    label: &str,
    enabled: bool,
    cx: &mut App,
) -> PushButton {
    ensure_lace(theme, cx);
    lace_button(id, label).disabled(!enabled)
}

/// What an icon-only button shows and says: its icon and the tip it shows on
/// hover.
#[derive(Clone, Copy)]
struct IconAction<'a> {
    icon: Option<ButtonIcon>,
    tip: &'a str,
}

/// An icon-only Lace button (Qt's `SyncButton(show_label=False)`) for *icon*,
/// its tip shown on hover, at scale *k* (a node's zoom times the font size).
/// The caller has the Lace style installed.
fn icon_button(
    id: String,
    icon: IconAction<'_>,
    k: f32,
    enabled: bool,
    on: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let mut button = PushButton::new(ElementId::Name(SharedString::from(format!("{id}:button"))), "")
        .min_width(28.0 * k)
        .disabled(!enabled)
        .on_click(on);
    if let Some(glyph) = icon.icon {
        // Centred on the box Lace gives it, whatever that box's size.
        let back = px(-crate::BUTTON_ICON * k / 2.0);
        let half = gpui_kit::relative(0.5);
        button = button.icon(move |ink| {
            div()
                .relative()
                .size_full()
                .child(div().absolute().left(half).top(half).ml(back).mt(back).child(glyph.draw(ink)))
                .into_any_element()
        });
    }
    let tip = SharedString::from(icon.tip.to_string());
    div()
        .id(SharedString::from(id.clone()))
        .flex_none()
        .w(px(30.0 * k))
        .flex()
        .justify_center()
        .overflow_hidden()
        .debug_selector(sel(id))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .child(button)
        .into_any_element()
}

/// The icon buttons on the line of action *first*, at scale *k*, each of them
/// pressing its own action; *id* names a button's field. In a panel too
/// narrow for them they take more lines.
fn icon_line(
    ctx: &InspectorCtx<'_>,
    first: FieldRef<'_>,
    id: impl Fn(&Field) -> String,
    k: f32,
) -> gpui_kit::Div {
    let gap = px(weave_view::form::ICON_BUTTON_GAP as f32 * k);
    let mut line = div().flex_1().min_w_0().flex().flex_wrap().gap(gap);
    for f in std::iter::once(first.f).chain(&first.f.line) {
        let (emit, uid) = (ctx.emit.clone(), first.uid.to_string());
        let name = f.name.clone().unwrap_or_else(|| f.kind.clone());
        let (label, about) = (f.caption_text(), f.tooltip.trim());
        let tip = if about.is_empty() { label } else { format!("{label}\n{about}") };
        let icon = IconAction { icon: ButtonIcon::of_action(f), tip: &tip };
        let button = icon_button(format!("{}:press", id(f)), icon, k, f.enabled, move |_, cx| {
            emit.emit(InspectorCommand::Press { uid: uid.clone(), name: name.clone() }, cx);
        });
        line = line.child(div().h(px(24.0 * k)).flex().child(button));
    }
    line
}

/// Lace's `QLineEdit` over *state*.
fn line_edit(id: String, state: &Entity<InputState>, enabled: bool) -> LineEdit {
    LineEdit::new(ElementId::Name(SharedString::from(id)), state).disabled(!enabled)
}

/// A text `QToolButton` that runs *on*.
fn stepper(id: String, label: &str, on: impl Fn(&mut App) + 'static) -> AnyElement {
    let button = ToolButton::new(ElementId::Name(SharedString::from(id.clone())), label.to_string())
        .on_click(move |_, cx| on(cx));
    div().debug_selector(sel(id)).child(button).into_any_element()
}

/// A choice field *target* as lace's `QComboBox`: a button face with a
/// drop-down chevron. It holds no state of its own: each render shows the
/// field's value, so a pick never goes stale.
fn combo_box(emit: &Emitter, target: FieldRef<'_>, id: String, items: &[(String, Option<J>)]) -> ComboBox {
    let f = target.f;
    let current = f.value.as_i64().filter(|i| *i >= 0).map(|i| i as usize);
    let (emit, u, field) = (emit.clone(), target.uid.to_string(), f.clone());
    ComboBox::new(SharedString::from(id), items.iter().map(|(t, _)| SharedString::from(t.clone())))
        .selected(current)
        .disabled(!f.enabled)
        .on_select(move |i, _, cx| {
            if current != Some(i) {
                emit.emit(
                    InspectorCommand::SetParam { uid: u.clone(), field: field.clone(), value: json!(i) },
                    cx,
                );
            }
        })
}

/// A bool field *target* as lace's `QCheckBox`.
fn check_box(emit: &Emitter, target: FieldRef<'_>, id: String, text: &str) -> CheckBox {
    let f = target.f;
    let (emit, u, field) = (emit.clone(), target.uid.to_string(), f.clone());
    let check = CheckBox::new(SharedString::from(id));
    let check = if text.is_empty() { check } else { check.label(text.to_string()) };
    check.checked(f.value.as_bool().unwrap_or(false)).disabled(!f.enabled).on_change(move |v, _, cx| {
        let on = v == CheckState::Checked;
        emit.emit(InspectorCommand::SetParam { uid: u.clone(), field: field.clone(), value: json!(on) }, cx);
    })
}

/// An action field's push *button*, pressing the node's action.
fn press_button(ctx: &InspectorCtx<'_>, target: FieldRef<'_>, button: PushButton) -> PushButton {
    let (f, uid) = (target.f, target.uid.to_string());
    let (emit, name) = (ctx.emit.clone(), f.name.clone().unwrap_or_else(|| f.kind.clone()));
    button.disabled(!f.enabled).on_click(move |_, cx| {
        emit.emit(InspectorCommand::Press { uid: uid.clone(), name: name.clone() }, cx);
    })
}

/// A path field's browse button: the file dialog (an existing file or
/// folder, or a file to save) where the path points now, with the field's
/// `filters`, and the chosen path as the value.
fn browse_path(emit: Emitter, uid: String, f: Field, window: &mut Window, cx: &mut App) {
    let Widget::Path { mode, filters, .. } = &f.widget else { return };
    let current = std::path::PathBuf::from(input_text(&f));
    let name = current.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let options = match mode.as_str() {
        "save_file" => FileDialogOptions::save("Save As").accept("Select").name(name),
        "folder" => FileDialogOptions::folder("Select Folder"),
        _ => FileDialogOptions::open("Select File").accept("Select").name(name),
    };
    let dir = match current.parent().filter(|p| !p.as_os_str().is_empty()) {
        _ if mode == "folder" && current.is_dir() => Some(current.clone()),
        Some(parent) => Some(parent.to_path_buf()),
        None => std::env::current_dir().ok(),
    };
    let options = match path_filter(filters) {
        Some((kinds, extensions)) => options.filter(kinds, extensions),
        None => options,
    };
    let chosen = pick_path(options.dir(dir.unwrap_or_default()), window, cx);
    cx.spawn(async move |cx| {
        let Some(path) = chosen.await else { return };
        let path = path.to_string_lossy().into_owned();
        emit.emit_async(InspectorCommand::ChoosePath { uid, field: f, path }, cx);
    })
    .detach();
}

/// A `list`'s browse button: the dialog for a file or a *folder*, then
/// [`InspectorCommand::ListAddPath`] with the choice.
fn browse_list(emit: Emitter, slot: Slot, folder: bool, cx: &mut App) {
    // The button was pressed in the active window; it is being updated now.
    let Some(window) = cx.active_window() else { return };
    cx.defer(move |cx| {
        let ask = window.update(cx, |_, window, cx| {
            let options = if folder {
                FileDialogOptions::folder("Select Folder")
            } else {
                FileDialogOptions::open("Select File").accept("Select")
            };
            pick_path(options.dir(std::env::current_dir().unwrap_or_default()), window, cx)
        });
        let Ok(chosen) = ask else { return };
        cx.spawn(async move |cx| {
            let Some(path) = chosen.await else { return };
            let path = path.to_string_lossy().replace('\\', "/");
            emit.emit_async(InspectorCommand::ListAddPath { slot, path }, cx);
        })
        .detach();
    });
}

/// What a path field's *filters* (`"Workbooks (*.xlsx *.ods)"`) show: the
/// first one's name, and the extensions of all; `None` when the first is every
/// file.
pub(crate) fn path_filter(filters: &[String]) -> Option<(String, Vec<String>)> {
    let read = |filter: &str| -> (String, Vec<String>) {
        let (name, patterns) = match filter.rsplit_once('(') {
            Some((name, patterns)) => (name.trim(), patterns.trim_end().trim_end_matches(')')),
            None => ("", filter),
        };
        let extensions = patterns
            .split([' ', ';', ','])
            .filter_map(|p| p.trim().strip_prefix("*."))
            .filter(|e| !e.is_empty() && !e.contains(['*', '?', '[']))
            .map(str::to_string)
            .collect();
        (if name.is_empty() { "such files".into() } else { name.to_string() }, extensions)
    };
    let (kinds, mut extensions) = read(filters.first()?);
    if extensions.is_empty() {
        return None;
    }
    extensions.extend(filters[1..].iter().flat_map(|f| read(f).1));
    Some((kinds, extensions))
}

/// An extension control's context: field *target*, its node's displays and
/// scope, the kind's default, and the window's host, at *zoom*.
fn field_ctx(ctx: &InspectorCtx<'_>, target: FieldRef<'_>, zoom: f32) -> weave_gpui_ext::FieldCtx {
    let (uid, f, place) = (target.uid, target.f, target.place);
    let (node_kind, displays) =
        ctx.canvas.graph.nodes.get(uid).map(|n| (n.kind.clone(), n.displays.clone())).unwrap_or_default();
    let scope = f.name.as_deref().and_then(|n| displays.get(n).cloned());
    let default = f.name.as_deref().and_then(|n| {
        ctx.canvas
            .kinds
            .get(&node_kind)
            .and_then(|decl| Form::from_declaration(decl).get(n).map(|d| d.value.clone()))
    });
    weave_gpui_ext::FieldCtx::new(
        uid,
        node_kind,
        f.clone(),
        displays,
        scope,
        default,
        place,
        zoom,
        ctx.host.clone(),
    )
}

/// What panel *target* is titled: a group's or node's title, or what the
/// selection is when it shows nothing.
fn panel_title(
    canvas: &CanvasView<SharedClient>,
    target: Option<&str>,
    group: Option<&weave_view::GroupBox>,
) -> String {
    match (target, group) {
        (_, Some(g)) => g.title.clone(),
        (Some(u), None) => canvas.graph.nodes.get(u).map_or_else(|| u.to_string(), |n| n.title.clone()),
        (None, _) if canvas.selection.is_empty() => "Nothing selected".to_string(),
        (None, _) => format!("{} nodes selected", canvas.selection.len()),
    }
}

/// Node *uid*'s panel *rows*, in its header colour when the window's panel
/// accent is on.
fn panel_accented(ctx: &InspectorCtx<'_>, uid: &str, rows: gpui_kit::Div) -> AnyElement {
    match ctx.canvas.graph.nodes.get(uid).filter(|_| ctx.panel_accent) {
        Some(n) => lace_widgets::with_accent(ctx.theme.header(n.color), rows).into_any_element(),
        None => rows.into_any_element(),
    }
}

/// What a panel says under node *uid*'s title: its error (and, when it
/// waits for an edit, that), and the stream chunks the live mailbox
/// refused, so a short stream is not drawn as if it were all.
fn node_notes(ctx: &InspectorCtx<'_>, uid: &str, cx: &App) -> Vec<AnyElement> {
    let mut notes = Vec::new();
    let Some(node) = ctx.canvas.graph.nodes.get(uid) else { return notes };
    if let Some(e) = &node.error {
        let color = if node.error_upstream { cx.theme().muted_foreground } else { cx.theme().danger };
        notes.push(
            div()
                .debug_selector(sel(format!("inspector:error:{uid}")))
                .text_color(color)
                .child(SharedString::from(e.clone()))
                .into_any_element(),
        );
        if node.error_upstream {
            if let Some((cause_uid, cause_title)) = ctx.canvas.graph.root_cause(uid) {
                let emit = ctx.emit.clone();
                let target_uid = cause_uid.clone();
                notes.push(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_1()
                        .text_size(px(cx.global::<lace_widgets::LaceStyle>().font_size))
                        .text_color(cx.theme().muted_foreground)
                        .child("Cause:")
                        .child(
                            div().debug_selector(sel(format!("inspector:cause:{uid}"))).child(
                                lace_widgets::controls::Link::new(
                                    SharedString::from(format!("cause-link:{uid}:{cause_uid}")),
                                    SharedString::from(cause_title),
                                )
                                .on_click(move |_, cx| {
                                    emit.emit(InspectorCommand::FocusNode(target_uid.clone()), cx);
                                }),
                            ),
                        )
                        .into_any_element(),
                );
            }
        } else if node.waiting {
            notes.push(
                div()
                    .debug_selector(sel("inspector:waiting".to_string()))
                    .text_color(cx.theme().muted_foreground)
                    .child(WAITING_NOTE)
                    .into_any_element(),
            );
        }
    }
    if let Some(note) = stream_dropped_note(&node.stream_dropped) {
        notes.push(
            div()
                .debug_selector(sel("inspector:stream-dropped".to_string()))
                .text_xs()
                .text_color(cx.theme().danger)
                .child(SharedString::from(note))
                .into_any_element(),
        );
    }
    notes
}

/// Drop the editors and views panel *key* drew for nodes it no longer
/// shows (*kept* are the ones it does).
fn drop_unshown(
    edits: &mut EditBuffer,
    item_views: &mut BTreeMap<FieldKey, ItemSlot>,
    key: &str,
    kept: &[String],
) {
    let gone = |k: &FieldKey| k.at_place(key) && !kept.contains(&k.uid);
    edits.inputs.retain(|k, _| !gone(k));
    edits.markdown_edits.retain(|k, _| !gone(k));
    edits.code_editors.retain(|k, _| !gone(k));
    edits.text_areas.retain(|k, _| !gone(k));
    edits.charts.retain(|k, _| !gone(k));
    edits.sync_chart_refs();
    item_views.retain(|k, _| !gone(k));
}

/// The field's new value after a list or table edit: its rows (a list's one
/// column, a table's all).
fn edited_value(m: &ItemModel, is_list: bool) -> J {
    if is_list {
        J::Array(m.rows().iter().map(|r| r.first().map(item_json).unwrap_or(J::Null)).collect())
    } else {
        J::Array(m.rows().iter().map(|r| J::Array(r.iter().map(item_json).collect())).collect())
    }
}

/// The new items of a `list` field holding *value* after *op* on its *current* item
/// (and the *entry* text for an add), and the row to make current; none
/// when the op changes nothing.
fn list_after(
    value: &J,
    op: ListOp,
    current: Option<usize>,
    entry: Option<String>,
) -> Option<(Vec<String>, Option<usize>)> {
    let mut items = list_items(value);
    let current = current.filter(|&i| i < items.len());
    let follow = match op {
        ListOp::Add => {
            let text = entry?.trim().to_string();
            if text.is_empty() {
                return None;
            }
            items.push(text);
            Some(items.len() - 1)
        }
        ListOp::Remove => {
            let i = current?;
            items.remove(i);
            (!items.is_empty()).then(|| i.min(items.len() - 1))
        }
        ListOp::Move(step) => {
            let i = current?;
            let to = i as i64 + step;
            if to < 0 || to >= items.len() as i64 {
                return None;
            }
            items.swap(i, to as usize);
            Some(to as usize)
        }
        ListOp::Browse => return None,
    };
    Some((items, follow))
}

/// What the inspector's views report through: the canvas they read, the
/// window's emitter, and its context (what [`InspectorPanel::handle`] is
/// given).
struct Reports<'a> {
    canvas: &'a CanvasView<SharedClient>,
    emit: &'a Emitter,
    cx: &'a mut App,
}

/// What a permission tree reported: the slot it shows, and its model.
#[derive(Clone, Copy)]
struct TreeEvent<'a> {
    slot: &'a FieldKey,
    model: &'a Entity<ItemModel>,
}

/// A field of a node, with the canvas its form and graph are read from.
#[derive(Clone, Copy)]
struct FieldSource<'a> {
    canvas: &'a CanvasView<SharedClient>,
    uid: &'a str,
    f: &'a Field,
}

/// A tree or table view to build from a field: where the field is read from,
/// whether its edits go to the server, and the row to make current.
#[derive(Clone, Copy)]
struct ViewSpec<'a> {
    src: FieldSource<'a>,
    live: bool,
    follow: Option<usize>,
}

/// A tree or table view the inspector watches: the window's emitter, the
/// slot it shows, what it was built from, and its model and view.
#[derive(Clone, Copy)]
struct ViewWatch<'a> {
    emit: &'a Emitter,
    slot: &'a FieldKey,
    spec: ViewSpec<'a>,
    model: &'a Entity<ItemModel>,
    view: &'a Entity<ItemView>,
}

/// A tall control's box in a row: the selector id of its parts, and the
/// height it is drawn at.
pub(crate) struct TallBox {
    pub(crate) id: String,
    pub(crate) height: Pixels,
}

/// Validate a formula field against the connected table's columns, using the
/// single parser in `weave-nodes-table`. Returns `None` when no table columns
/// are known yet or the formula is empty.
fn formula_error(f: &Field, text: &str) -> Option<String> {
    if !f.is_formula_field() || text.trim().is_empty() {
        return None;
    }
    let choices = f.column_choices.as_ref()?;
    let schema: Vec<(&str, &str)> = choices.iter().map(|c| (c.name.as_str(), c.dtype.as_str())).collect();
    weave_nodes_table::formula::check_formula_labels(text, &schema).err().map(|e| e.message)
}

/// Where a multi-line text box is drawn: its height, the scale of a node's
/// zoom and font (1 in a panel), and whether a mark may make it taller.
struct AreaSpec {
    height: Pixels,
    scale: f32,
    grows: bool,
}

/// A multi-line text box. A formula with a mistake gets a red frame and says
/// what is wrong: below the box in a panel, in one line of the box's own
/// height in a node, whose size is set. The frame is always there and only
/// changes colour, so typing goes on undisturbed.
fn text_area(
    paint: &mut RenderCx<'_, '_, '_>,
    id: &str,
    target: FieldRef<'_>,
    spec: AreaSpec,
) -> gpui_kit::Div {
    let FieldRef { uid, f, place } = target;
    let AreaSpec { height, scale, grows } = spec;
    let place_div = div().flex_1().min_w_0();
    let input = format!("{id}:input");
    if !f.is_formula_field() {
        let area = paint.ctx.edits.text_area_box(input, uid, f, place, height, paint.window, paint.cx);
        return place_div.child(area);
    }
    let error = formula_error(f, &paint.ctx.edits.live_text_area_value(uid, f, place, paint.cx));
    let (frame, line) = (px(scale), px(16.0 * scale));
    let taken = if error.is_some() && !grows { line } else { px(0.0) };
    let area_height = (height - frame * 2.0 - taken).max(line);
    let area = paint.ctx.edits.text_area_box(input, uid, f, place, area_height, paint.window, paint.cx);
    let danger = paint.cx.theme().danger;
    let framed = div()
        .id(ElementId::Name(SharedString::from(format!("{id}:frame"))))
        .border(frame)
        .rounded(px(4.0 * scale))
        .border_color(if error.is_some() { danger } else { danger.opacity(0.0) })
        .hint(error.clone().unwrap_or_default())
        .child(area);
    let message = error.map(|text| {
        let says = div()
            .debug_selector(sel(format!("{id}:error")))
            .text_size(px(11.0 * scale))
            .line_height(line)
            .text_color(danger)
            .child(SharedString::from(text));
        if grows { says } else { says.h(line).truncate() }
    });
    place_div.child(framed).children(message)
}

/// The inspector's queries, what its views report, and its drawing: a
/// field's row as the kit widget its control asks for, the node panels that
/// show a form, and the item views (trees, tables, lists) behind them.
impl InspectorPanel {
    /// Forget the views drawn for the session that has gone.
    pub(crate) fn forget(&mut self) {
        self.item_views.clear();
        self.tree_open.clear();
        self.layout_draft = None;
        self.layout_names.clear();
        self.layout_problem = None;
    }

    /// The item model of tree or table field (*uid*, *name*) at *place*.
    pub fn item_model(&self, uid: &str, name: &str, place: &str) -> Option<Entity<ItemModel>> {
        self.item_views.get(&FieldKey::at(uid, name, place)).map(|s| s.model.clone())
    }

    /// Every place tree or table field (*uid*, *name*) shows in: `node`,
    /// and each panel's key.
    pub fn item_places(&self, uid: &str, name: &str) -> Vec<String> {
        self.item_views.keys().filter(|k| k.is_field(uid, name)).map(|k| k.part.place().to_owned()).collect()
    }

    /// The item view of tree or table field (*uid*, *name*) at *place*.
    pub fn item_view(&self, uid: &str, name: &str, place: &str) -> Option<Entity<ItemView>> {
        self.item_views.get(&FieldKey::at(uid, name, place)).map(|s| s.view.clone())
    }

    /// The path of the row selected in permission tree (*uid*, *name*) at
    /// *place*, if any (what its menu's level entries act on).
    pub fn selected_path(&self, uid: &str, name: &str, place: &str, cx: &App) -> Option<String> {
        let slot = self.item_views.get(&FieldKey::at(uid, name, place))?;
        if !matches!(slot.widget, Widget::PermissionTree { .. }) {
            return None;
        }
        let id = slot.view.read(cx).current()?;
        slot.values.get(id).and_then(J::as_str).map(str::to_string)
    }

    // ── What its views report ─────────────────────────────────────────

    /// Run *command* (one the window routed back here): what the inspector's
    /// own views reported, over *canvas* read only. Returns what the window
    /// has to do next (an edit to send); a command for the window itself
    /// comes back as it is.
    pub(crate) fn handle(
        &mut self,
        command: InspectorCommand,
        canvas: &CanvasView<SharedClient>,
        emit: &Emitter,
        cx: &mut App,
    ) -> Vec<InspectorCommand> {
        use InspectorCommand as C;
        let mut reports = Reports { canvas, emit, cx };
        match command {
            C::ChoosePath { uid, field, path } => choose_path(uid, field, path),
            C::ListEdit { slot, op } => self.list_edit(&mut reports, &FieldKey::from(&slot), op),
            C::ListAddPath { slot, path } => {
                self.list_add_path(reports.canvas, &FieldKey::from(&slot), &path)
            }
            C::ItemValue { slot, value } => {
                self.commit_item_value(reports.canvas, &FieldKey::from(&slot), value)
            }
            C::ItemsTicked { slot, model } => {
                let key = FieldKey::from(&slot);
                let value = self.ticked_value(&key, &model, reports.cx);
                value.map_or_else(Vec::new, |v| self.commit_item_value(reports.canvas, &key, v))
            }
            C::ItemCurrent { slot, row } => {
                let key = FieldKey::from(&slot);
                let value = self.item_views.get(&key).and_then(|s| s.values.get(row).cloned());
                value.map_or_else(Vec::new, |v| self.commit_item_value(reports.canvas, &key, v))
            }
            C::TreeChanged { slot, model } => {
                let key = FieldKey::from(&slot);
                self.tree_changed(&mut reports, TreeEvent { slot: &key, model: &model });
                Vec::new()
            }
            C::PermissionClicked { slot, row, model } => {
                let key = FieldKey::from(&slot);
                self.permission_clicked(&mut reports, TreeEvent { slot: &key, model: &model }, row)
            }
            C::FetchRows { slot, model, first, count } => {
                // A failed read leaves the rows asked for: drawn empty, not
                // asked again every frame.
                let id = FieldId { uid: &slot.0, name: &slot.1 };
                if let Ok(w) = table_window(reports.canvas, id, first, Some(count)) {
                    let rows = table_cells(&w);
                    model.update(reports.cx, |m, cx| {
                        m.fill_rows(first, rows);
                        cx.notify();
                    });
                }
                Vec::new()
            }
            window_side => vec![window_side],
        }
    }

    /// Add the entry's text to, remove the current item from, or move the
    /// current item in the `list` field of *slot*; or browse for a path to
    /// add.
    fn list_edit(&mut self, reports: &mut Reports<'_>, slot: &FieldKey, op: ListOp) -> Vec<InspectorCommand> {
        if op == ListOp::Browse {
            if let Some(Widget::List { browse, .. }) = self.item_views.get(slot).map(|s| s.widget.clone()) {
                browse_list(reports.emit.clone(), slot_of(slot), browse == "folder", reports.cx);
            }
            return Vec::new();
        }
        let Some(f) = form_field(reports.canvas, &slot.uid, &slot.field) else { return Vec::new() };
        let Some(s) = self.item_views.get_mut(slot) else { return Vec::new() };
        let current = s.view.read(reports.cx).current();
        let entry = s.entry.as_ref().map(|e| e.read(reports.cx).value().to_string());
        let Some((items, follow)) = list_after(&f.value, op, current, entry) else { return Vec::new() };
        s.follow = follow;
        s.clear_entry |= op == ListOp::Add;
        vec![InspectorCommand::SetParam { uid: slot.uid.clone(), field: f, value: json!(items) }]
    }

    /// Add *path* as the last item of the `list` field of *slot*, unless it
    /// is there already (a browsed folder list keeps each folder once).
    fn list_add_path(
        &mut self,
        canvas: &CanvasView<SharedClient>,
        slot: &FieldKey,
        path: &str,
    ) -> Vec<InspectorCommand> {
        let Some(f) = form_field(canvas, &slot.uid, &slot.field) else { return Vec::new() };
        let mut items = list_items(&f.value);
        let path = path.trim();
        if path.is_empty() || items.iter().any(|i| i == path) {
            return Vec::new();
        }
        items.push(path.to_string());
        if let Some(s) = self.item_views.get_mut(slot) {
            s.follow = Some(items.len() - 1);
        }
        vec![InspectorCommand::SetParam { uid: slot.uid.clone(), field: f, value: json!(items) }]
    }

    /// Commit *value* from the item view in *slot*: the field's new value,
    /// which the view already shows (so it is not built again).
    fn commit_item_value(
        &mut self,
        canvas: &CanvasView<SharedClient>,
        slot: &FieldKey,
        value: J,
    ) -> Vec<InspectorCommand> {
        let Some(f) = form_field(canvas, &slot.uid, &slot.field) else { return Vec::new() };
        let value = f.widget_value(&value);
        if let Some(s) = self.item_views.get_mut(slot) {
            s.shown = value.clone();
        }
        if value == f.value {
            return Vec::new();
        }
        vec![InspectorCommand::SetParam { uid: slot.uid.clone(), field: f, value }]
    }

    /// The ticked rows' values of the item view in *slot*, in row order.
    fn ticked_value(&self, slot: &FieldKey, model: &Entity<ItemModel>, cx: &App) -> Option<J> {
        let held = self.item_views.get(slot)?;
        let m = model.read(cx);
        let mut order = Vec::new();
        walk_rows(m, None, &mut order);
        Some(J::Array(
            order
                .into_iter()
                .filter(|id| m.node(*id).and_then(|n| n.check) == Some(CheckState::Checked))
                .filter_map(|id| held.values.get(id).cloned())
                .collect(),
        ))
    }

    /// A permission tree's folders changed: one opened for the first time
    /// is listed (`fs.list`), and every other place it shows opens and
    /// closes the same folders.
    fn tree_changed(&mut self, reports: &mut Reports<'_>, event: TreeEvent<'_>) {
        let TreeEvent { slot: s, model } = event;
        let Some(held) = self.item_views.get(s) else { return };
        let opened: Vec<(NodeId, String)> = {
            let m = model.read(reports.cx);
            held.values
                .iter()
                .enumerate()
                .filter_map(|(id, v)| {
                    let J::String(path) = v else { return None };
                    let n = m.node(id)?;
                    let unlisted =
                        n.children.first().is_some_and(|c| held.values.get(*c).is_none_or(J::is_null));
                    (n.expanded && unlisted).then(|| (id, path.clone()))
                })
                .collect()
        };
        let src = TreeSource { canvas: reports.canvas, uid: &s.uid, field: &s.field };
        let key = (s.uid.clone(), s.field.clone());
        let saved = self.tree_open.get(&key).cloned().unwrap_or_default();
        for (id, path) in opened {
            // A folder that cannot be listed shows empty, and is not asked
            // again.
            let entries = src.entries(&path);
            let Some(held) = self.item_views.get_mut(s) else { return };
            let Widget::PermissionTree { scope } = &held.widget else { return };
            let (ceiling, shown, live) = (scope.ceiling.clone(), held.shown.clone(), held.live);
            let values = &mut held.values;
            model.update(reports.cx, |m, cx| {
                let mut tree = TreeEdit { model: m, values };
                tree.fill(id, entries);
                // Its folders another place has open, open here too.
                open_saved(src, &mut tree, id, &saved);
                paint_permissions(tree.model, tree.values, &shown, ceiling.as_ref(), live);
                cx.notify();
            });
        }
        // What is open here now, for every other place to open too.
        let Some(held) = self.item_views.get(s) else { return };
        let open = open_folders(model.read(reports.cx), &held.values, &saved);
        if open == saved {
            return;
        }
        self.tree_open.insert(key, open.clone());
        let others: Vec<(Entity<ItemModel>, Vec<J>)> = self
            .item_views
            .iter()
            .filter(|(k, _)| k.uid == s.uid && k.field == s.field && k.part != s.part)
            .map(|(_, o)| (o.model.clone(), o.values.clone()))
            .collect();
        for (other, values) in others {
            other.update(reports.cx, |m, cx| {
                let mut changed = false;
                for (id, v) in values.iter().enumerate() {
                    let J::String(path) = v else { continue };
                    let Some(n) = m.node(id) else { continue };
                    let want = open.is_open(path, m.children(None).contains(&id));
                    if n.expanded != want && !n.children.is_empty() {
                        m.set_expanded(id, want);
                        changed = true;
                    }
                }
                // Its observer lists what opened unlisted.
                if changed {
                    cx.notify();
                }
            });
        }
    }

    /// A click on a permission tree's box at *row*: that path's mode cycles
    /// within its ceiling, every box is repainted from the rules, and they
    /// are sent.
    fn permission_clicked(
        &mut self,
        reports: &mut Reports<'_>,
        event: TreeEvent<'_>,
        row: NodeId,
    ) -> Vec<InspectorCommand> {
        let TreeEvent { slot: s, model } = event;
        let Some(held) = self.item_views.get(s) else { return Vec::new() };
        let Some(J::String(path)) = held.values.get(row).cloned() else { return Vec::new() };
        let Widget::PermissionTree { scope } = &held.widget else { return Vec::new() };
        let ceiling = scope.ceiling.clone();
        let modes = permissions::click(&permissions::modes_of(&held.shown), ceiling.as_ref(), &path);
        let value = permissions::entries_of(&modes);
        let values = held.values.clone();
        model.update(reports.cx, |m, cx| {
            paint_permissions(m, &values, &value, ceiling.as_ref(), true);
            cx.notify();
        });
        self.commit_item_value(reports.canvas, s, value)
    }

    // ── Item views ────────────────────────────────────────────────────

    /// A tree or a table, in `lace_widgets`' item view: a `tree` field's
    /// pick or ticks, a `table` field's cells (edited in place), a table
    /// display's rows. *tall* fixes the box.
    fn item_box(
        &mut self,
        paint: &mut RenderCx<'_, '_, '_>,
        tall: TallBox,
        target: FieldRef<'_>,
    ) -> AnyElement {
        let view = self.item_view_for(paint, target);
        div()
            .w_full()
            .min_w_0()
            .h(tall.height)
            .overflow_hidden()
            .debug_selector(sel(tall.id))
            .child(view)
            .into_any_element()
    }

    /// The item view of field *target*: built from the field's value, and
    /// built again when the value changes other than by an edit in the view
    /// itself.
    fn item_view_for(&mut self, paint: &mut RenderCx<'_, '_, '_>, target: FieldRef<'_>) -> Entity<ItemView> {
        let slot = FieldKey::at(target.uid, target.f.name.as_deref().unwrap_or_default(), target.place);
        let src = FieldSource { canvas: paint.ctx.canvas, uid: target.uid, f: target.f };
        if let Some(view) = self.reused_item_view(src, &slot, paint.cx) {
            return view;
        }
        ensure_lace(paint.ctx.theme, paint.cx);
        let live = target.f.name.is_some() && target.f.enabled;
        let mut values = Vec::new();
        let old = self.item_views.remove(&slot);
        let (entry, follow) = match &old {
            Some(o) => (o.entry.clone(), o.follow.or_else(|| o.view.read(paint.cx).current())),
            None => (None, None),
        };
        let clear_entry = old.as_ref().is_some_and(|o| o.clear_entry);
        let spec = ViewSpec { src, live, follow };
        let read_only_table =
            matches!(target.f.widget, Widget::Display { format: DisplayFormat::Table { .. }, .. });
        let (mut model, mode, current) = self.build_item_model(spec, &mut values);
        let pencils = match (&target.f.widget, &target.f.settings_in) {
            (Widget::Tree { items, .. }, Some(store)) if live => {
                let (emit, uid, store) = (paint.ctx.emit.clone(), target.uid.to_string(), store.clone());
                option_pencils(items, move |item, window, cx| {
                    let target = OptionTarget { uid: uid.clone(), store: store.clone(), item };
                    emit.open_option(target, window, cx);
                })
            }
            _ => None,
        };
        if pencils.is_some() {
            model.set_headers(["", ""]);
        }
        let (model, view) = new_item_view(model, mode, current, read_only_table, pencils, paint.cx);
        let watch = ViewWatch { emit: &paint.ctx.emit, slot: &slot, spec, model: &model, view: &view };
        self.watch_item_view(watch, paint.cx);
        let slot_state = ItemSlot {
            shown: target.f.value.clone(),
            widget: target.f.widget.clone(),
            model,
            view: view.clone(),
            values,
            live,
            entry,
            follow: None,
            clear_entry,
        };
        self.item_views.insert(slot, slot_state);
        view
    }

    /// The view *slot* already holds, when it still shows *src*'s value; or,
    /// for a new array in a table display that showed one, the same view,
    /// which keeps its scroll and reads the rows it draws again.
    fn reused_item_view(
        &mut self,
        src: FieldSource<'_>,
        slot: &FieldKey,
        cx: &mut App,
    ) -> Option<Entity<ItemView>> {
        let f = src.f;
        if let Some(s) = self.item_views.get(slot).filter(|s| s.shown == f.value && s.widget == f.widget) {
            return Some(s.view.clone());
        }
        let model = self
            .item_views
            .get(slot)
            .filter(|s| f.value.get("$table").is_some() && s.widget == f.widget && s.model.read(cx).is_lazy())
            .map(|s| s.model.clone())?;
        let (headers, rows) = table_head(src);
        if headers.len() != model.read(cx).column_count() {
            return None;
        }
        model.update(cx, |m, cx| {
            m.set_headers(headers);
            m.reset_rows(rows);
            cx.notify();
        });
        let s = self.item_views.get_mut(slot).expect("held above");
        s.shown = f.value.clone();
        Some(s.view.clone())
    }

    /// The model *spec*'s field widget shows, its mode, and the row current
    /// in it; *values* gets each row's value.
    fn build_item_model(&self, spec: ViewSpec<'_>, values: &mut Vec<J>) -> (ItemModel, Mode, Option<usize>) {
        let f = spec.src.f;
        match &f.widget {
            Widget::Tree { items, checkable } => tree_model(items, *checkable, &f.value, values),
            Widget::Table { columns, editable } => {
                (table_model(&f.value, columns, *editable && spec.live), Mode::Table, None)
            }
            // An array, described by its size: a lazy table, its rows read
            // with `node.table` as the view draws them.
            Widget::Display { format: DisplayFormat::Table { .. }, .. }
                if f.value.get("$table").is_some() =>
            {
                let (headers, rows) = table_head(spec.src);
                (ItemModel::lazy_table(headers, rows), Mode::Table, None)
            }
            Widget::Display { format: DisplayFormat::Table { columns }, .. } => {
                (table_model(&f.value, columns, false), Mode::Table, None)
            }
            Widget::List { editable, .. } => {
                let items = list_items(&f.value);
                let mut m = ItemModel::list(items.iter().map(|s| ItemValue::from(s.as_str())));
                for id in 0..items.len() {
                    m.set_editable(id, *editable && spec.live);
                }
                (m, Mode::List, spec.follow.filter(|&i| i < items.len()))
            }
            Widget::PermissionTree { scope } => {
                (self.permission_model(spec, scope, values), Mode::Tree, None)
            }
            _ => (ItemModel::new([""]), Mode::List, None),
        }
    }

    /// The roots the node shows, each listed (through the host) and open;
    /// a folder below lists when it is first opened. Ticks are set from
    /// the rules, never spread by the model: a click is cycled here (see
    /// `permissions::click`).
    fn permission_model(
        &self,
        spec: ViewSpec<'_>,
        scope: &permissions::Scope,
        values: &mut Vec<J>,
    ) -> ItemModel {
        let mut m = ItemModel::new([""]);
        m.auto_tristate = false;
        let field = spec.src.f.name.clone().unwrap_or_default();
        // Open as another place shows it; at first, its roots.
        let open =
            self.tree_open.get(&(spec.src.uid.to_string(), field.clone())).cloned().unwrap_or_default();
        let src = TreeSource { canvas: spec.src.canvas, uid: spec.src.uid, field: &field };
        {
            // The tree borrows *m* and *values* both, and the model comes back
            // whole: its borrows end with this block.
            let mut tree = TreeEdit { model: &mut m, values };
            for root in &scope.roots {
                let label =
                    root.trim_end_matches('/').rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(root);
                let id = tree.model.add_row(None, vec![ItemValue::from(label)]);
                tree.model.set_editable(id, false);
                put_value(tree.values, id, J::String(root.clone()));
                let entries = src.entries(root);
                tree.fill(id, entries);
                if open.is_open(root, true) {
                    tree.model.set_expanded(id, true);
                    open_saved(src, &mut tree, id, &open);
                }
            }
            paint_permissions(tree.model, tree.values, &spec.src.f.value, scope.ceiling.as_ref(), spec.live);
        }
        m
    }

    /// Commit what is edited in the item view *watch* names, and read a lazy
    /// table's rows as it draws them: each reported back as an
    /// [`InspectorCommand`].
    fn watch_item_view(&mut self, watch: ViewWatch<'_>, cx: &mut App) {
        let key = slot_of(watch.slot);
        let is_permissions = matches!(watch.spec.src.f.widget, Widget::PermissionTree { .. });
        if is_permissions {
            self.watch_permission_tree(watch, cx);
        }
        if watch.spec.live && !is_permissions {
            self.watch_item_edits(watch, cx);
        }
        if watch.model.read(cx).is_lazy() {
            let (emit, key) = (watch.emit.clone(), key.clone());
            let sub = cx.subscribe(watch.model, move |model, ev: &ModelEvent, cx| {
                let ModelEvent::FetchRows { first, count } = *ev else { return };
                emit.emit(InspectorCommand::FetchRows { slot: key.clone(), model, first, count }, cx);
            });
            self.subscriptions.push(sub);
        }
    }

    /// Report the item view's edits, ticks and (a plain tree's) current row
    /// as the field's value.
    fn watch_item_edits(&mut self, watch: ViewWatch<'_>, cx: &mut App) {
        let f = watch.spec.src.f;
        let key = slot_of(watch.slot);
        let is_list = matches!(f.widget, Widget::List { .. });
        let (em, k) = (watch.emit.clone(), key.clone());
        let sub = cx.subscribe(watch.model, move |model, ev: &ModelEvent, cx| {
            let command = match ev {
                ModelEvent::Edited { .. } => InspectorCommand::ItemValue {
                    slot: k.clone(),
                    value: edited_value(model.read(cx), is_list),
                },
                ModelEvent::Checked { .. } => InspectorCommand::ItemsTicked { slot: k.clone(), model },
                ModelEvent::Sorted { .. } | ModelEvent::FetchRows { .. } => return,
            };
            em.emit(command, cx);
        });
        self.subscriptions.push(sub);
        if matches!(f.widget, Widget::Tree { checkable: false, .. }) {
            let (em, k) = (watch.emit.clone(), key.clone());
            let sub = cx.subscribe(watch.view, move |_view, ev: &ViewEvent, cx| {
                let ViewEvent::CurrentChanged(Some(row)) = ev else { return };
                em.emit(InspectorCommand::ItemCurrent { slot: k.clone(), row: *row }, cx);
            });
            self.subscriptions.push(sub);
        }
    }

    /// A permission tree's two listeners: a folder opened or closed (listed
    /// and matched elsewhere, [`Self::tree_changed`]), and, when its edits
    /// are live, a click on a box ([`Self::permission_clicked`]).
    fn watch_permission_tree(&mut self, watch: ViewWatch<'_>, cx: &mut App) {
        let key = slot_of(watch.slot);
        let (em, k) = (watch.emit.clone(), key.clone());
        let sub = cx.observe(watch.model, move |model, cx| {
            em.emit(InspectorCommand::TreeChanged { slot: k.clone(), model }, cx);
        });
        self.subscriptions.push(sub);
        if !watch.spec.live {
            return;
        }
        let (em, k) = (watch.emit.clone(), key.clone());
        let sub = cx.subscribe(watch.model, move |model, ev: &ModelEvent, cx| {
            let ModelEvent::Checked { node, .. } = ev else { return };
            em.emit(InspectorCommand::PermissionClicked { slot: k.clone(), row: *node, model }, cx);
        });
        self.subscriptions.push(sub);
    }

    /// A `list` field: its items in an item view (edited in place), and
    /// when editable a field to add one plus buttons to remove the current
    /// item and move it up or down. *tall* fixes the box.
    fn list_box(
        &mut self,
        paint: &mut RenderCx<'_, '_, '_>,
        tall: TallBox,
        target: FieldRef<'_>,
    ) -> AnyElement {
        let view = self.item_view_for(paint, target);
        let slot = FieldKey::at(target.uid, target.f.name.as_deref().unwrap_or_default(), target.place);
        let TallBox { id, height } = tall;
        let mut col = div().w_full().h(height).flex().flex_col().gap_1().debug_selector(sel(id.clone()));
        col = col.child(div().flex_1().min_h_0().debug_selector(sel(format!("{id}:items"))).child(view));
        let entry = self.list_entry_for(&paint.ctx.emit, &slot, paint.window, paint.cx);
        let Some(entry) = entry else { return col.into_any_element() };
        let key = slot_of(&slot);
        let emit = paint.ctx.emit.clone();
        let button = |name: &str, label: &str, op: ListOp| {
            let (emit, slot) = (emit.clone(), key.clone());
            stepper(format!("{id}:{name}"), label, move |cx| {
                emit.emit(InspectorCommand::ListEdit { slot: slot.clone(), op }, cx);
            })
        };
        let arrow = |name: &str, dir: lace_widgets::glyph::Dir, op: ListOp| {
            let (emit, slot) = (emit.clone(), key.clone());
            super::column_picker::chevron_button(format!("{id}:{name}"), dir, false, move |cx| {
                emit.emit(InspectorCommand::ListEdit { slot: slot.clone(), op }, cx);
            })
        };
        let row = div()
            .flex()
            .gap_1()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .h(gpui_kit::rems(1.5))
                    .debug_selector(sel(format!("{id}:entry")))
                    .child(line_edit(format!("{id}:entry:edit"), &entry, true).fill()),
            )
            .child(button("add", "+", ListOp::Add))
            .child(button("remove", "\u{2212}", ListOp::Remove))
            .child(arrow("up", lace_widgets::glyph::Dir::Up, ListOp::Move(-1)))
            .child(arrow("down", lace_widgets::glyph::Dir::Down, ListOp::Move(1)));
        let row = match &target.f.widget {
            Widget::List { browse, .. } if !browse.is_empty() => {
                row.child(button("browse", "\u{2026}", ListOp::Browse))
            }
            _ => row,
        };
        col.child(row).into_any_element()
    }

    /// The add field of the `list` view in *slot* (none: not editable),
    /// kept across rebuilds of the view; Enter adds its text.
    fn list_entry_for(
        &mut self,
        emit: &Emitter,
        slot: &FieldKey,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<InputState>> {
        let s = self.item_views.get_mut(slot)?;
        let Widget::List { placeholder, editable: true, .. } = &s.widget else { return None };
        if !s.live {
            return None;
        }
        if let Some(entry) = s.entry.clone() {
            if std::mem::take(&mut s.clear_entry) {
                entry.update(cx, |e, cx| e.set_value("", window, cx));
            }
            return Some(entry);
        }
        let placeholder = placeholder.clone();
        let entry = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        s.entry = Some(entry.clone());
        let (emit, key) = (emit.clone(), slot_of(slot));
        let sub = cx.subscribe(&entry, move |_e, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                emit.emit(InspectorCommand::ListEdit { slot: key.clone(), op: ListOp::Add }, cx);
            }
        });
        self.subscriptions.push(sub);
        Some(entry)
    }

    // ── Panel rows ────────────────────────────────────────────────────

    /// A number field *target* as lace's `QSpinBox`: typed into through the
    /// field's own text box (`input_for`, which the field menu edits), and
    /// stepped by its up/down buttons, the wheel and the arrow keys. It
    /// keeps the field's range, step, decimals and suffix; an Int has no
    /// decimals.
    fn spin_box(paint: &mut RenderCx<'_, '_, '_>, id: String, target: FieldRef<'_>) -> AnyElement {
        let (uid, f, place) = (target.uid, target.f, target.place);
        let (min, max, step, decimals, suffix, is_int) = match &f.widget {
            Widget::Float { decimals, minimum, maximum, step, suffix } => {
                (*minimum, *maximum, *step, *decimals as usize, suffix.clone(), false)
            }
            Widget::Int { minimum, maximum, step, suffix } => {
                (*minimum as f64, *maximum as f64, *step as f64, 0, suffix.clone(), true)
            }
            _ => return div().into_any_element(),
        };
        let state = paint.ctx.edits.input_for(uid, f, place, paint.window, paint.cx);
        let (emit, u, field) = (paint.ctx.emit.clone(), uid.to_string(), f.clone());
        let spin = SpinBox::new(SharedString::from(id), f.value.as_f64().unwrap_or(0.0));
        // It fills its row, sized in rems, so it zooms with a node.
        spin.fill()
            .input(&state)
            .range(min, max)
            .step(step)
            .decimals(decimals)
            .suffix(suffix)
            .disabled(!f.enabled)
            .on_change(move |v, _, cx| {
                let value = if is_int { json!(v.round() as i64) } else { json!(v) };
                emit.emit(InspectorCommand::SetParam { uid: u.clone(), field: field.clone(), value }, cx);
            })
            .into_any_element()
    }

    /// A path field as Qt's `PathPicker`: its text in a Lace line edit (for
    /// a history field an editable combo of the paths it remembers, newest
    /// first; picking one sets it), then an icon-only browse button that
    /// opens the system's dialog. *id* prefixes the `:input`, `:recent` and
    /// `:browse` selectors.
    fn path_field(paint: &mut RenderCx<'_, '_, '_>, id: &str, target: FieldRef<'_>, k: f32) -> AnyElement {
        let (uid, f, place) = (target.uid, target.f, target.place);
        let state = paint.ctx.edits.input_for(uid, f, place, paint.window, paint.cx);
        let (mode, history, recent) = match &f.widget {
            Widget::Path { mode, history, recent, .. } => (mode.as_str(), *history, recent.clone()),
            _ => ("file", 0, Vec::new()),
        };
        let field = if history > 0 {
            let current = input_text(f);
            let selected = recent.iter().position(|p| *p == current);
            let (emit, u, fc) = (paint.ctx.emit.clone(), uid.to_string(), f.clone());
            let combo = ComboBox::new(
                SharedString::from(format!("{id}:recent")),
                recent.iter().map(|p| SharedString::from(p.clone())),
            )
            .editable(&state)
            .selected(selected)
            .on_select(move |i, _, cx| {
                if let Some(p) = recent.get(i) {
                    emit.emit(
                        InspectorCommand::ChoosePath { uid: u.clone(), field: fc.clone(), path: p.clone() },
                        cx,
                    );
                }
            })
            .fill();
            div().size_full().debug_selector(sel(format!("{id}:recent"))).child(combo).into_any_element()
        } else {
            line_edit(format!("{id}:edit"), &state, f.enabled).fill().into_any_element()
        };
        let (action, tip) = icons::browse_action(mode);
        let (emit, u, fc) = (paint.ctx.emit.clone(), uid.to_string(), f.clone());
        let icon = IconAction { icon: ButtonIcon::of_label(action), tip };
        let browse = icon_button(format!("{id}:browse"), icon, k, f.enabled, move |window, cx| {
            browse_path(emit.clone(), u.clone(), fc.clone(), window, cx);
        });
        div()
            .flex_1()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div().flex_1().h(gpui_kit::rems(1.5)).debug_selector(sel(format!("{id}:input"))).child(field),
            )
            .child(div().h(gpui_kit::rems(1.5)).flex().child(browse))
            .into_any_element()
    }

    /// Field *target*'s row in its panel: its caption, then the kit widget
    /// its control asks for (an extension's own, an editor, a tall box, or a
    /// plain control). None for a hidden field.
    fn field_row(&mut self, paint: &mut RenderCx<'_, '_, '_>, target: PanelField<'_>) -> Option<AnyElement> {
        let f = target.f;
        if !f.has_row() {
            return None;
        }
        let PanelField { uid, prefix, place, .. } = target;
        let mut rows = |paint: &mut RenderCx<'_, '_, '_>, f: &Field, column: Pixels| {
            self.field_row(paint, PanelField { uid, f, prefix, place, column })
        };
        if let Some(el) = component(paint, target.field(), Shown::panel(prefix), &mut rows) {
            return Some(el);
        }
        if f.label_above {
            let key = format!("{uid}:{}", panel_field_id(f, prefix));
            let row = with_panel_caption(div(), f, px(0.0), &key, paint.cx);
            let body = self.field_row(paint, PanelField { f: &uncaptioned(f), ..target })?;
            return Some(row.flex().flex_col().w_full().min_w_0().child(body).into_any_element());
        }
        // Qt's `QFormLayout` rows: each at least a control high, so a spin
        // box's row is as far from the next as a label's or a radio's.
        let control = px(paint.cx.global::<lace_widgets::LaceStyle>().control_height);
        let heading = px(HEADING_ROW as f32 * paint.ctx.font_scale).max(control);
        let min_h = match &f.widget {
            Widget::Separator => None,
            Widget::Heading { .. } => Some(heading),
            _ => Some(control),
        };
        // As wide as the panel and no wider, so a wide table scrolls in it.
        let row = div()
            .flex()
            .w_full()
            .min_w_0()
            .gap(px(6.0))
            .items_center()
            .when_some(min_h, |d, h| d.min_h(h))
            .debug_selector(sel(panel_field_id(f, target.prefix)));
        let key = format!("{}:{}", target.uid, panel_field_id(f, target.prefix));
        let captioned = f.caption.as_deref().is_some_and(|c| !c.is_empty());
        let row = with_panel_caption(row, f, target.column, &key, paint.cx);
        let row = match paint.ctx.extensions.control_arc(&f.kind) {
            Some(renderer) => {
                let built =
                    renderer.build(&field_ctx(paint.ctx, target.field(), 1.0), paint.window, paint.cx);
                let row = if renderer.row_size(f) == RowSize::Tall { row.items_start() } else { row };
                row.child(div().flex_1().min_w_0().child(built))
            }
            None if panel_editor(f) => Self::panel_editor_row(paint, row, target),
            None if panel_tall(f) => self.panel_tall_row(paint, row, target),
            None => Self::panel_plain_row(paint, row, target),
        };
        // A checkbox, a button, and charts/plots (which show their own value tooltips) omit the field help bubble.
        let is_chart =
            matches!(f.widget, Widget::Display { format: DisplayFormat::Chart | DisplayFormat::Plot, .. });
        if captioned
            || is_chart
            || matches!(f.widget, Widget::Bool { .. } | Widget::Action { .. } | Widget::Separator)
        {
            return Some(row.into_any_element());
        }
        Some(hinted(row, f, key).w_full().into_any_element())
    }

    /// An editable number, text or path field in a panel: a spin box, a
    /// multi-line box, a line edit or a path picker.
    fn panel_editor_row(
        paint: &mut RenderCx<'_, '_, '_>,
        row: gpui_kit::Div,
        target: PanelField<'_>,
    ) -> gpui_kit::Div {
        let (uid, f, place) = (target.uid, target.f, target.place);
        let id = panel_field_id(f, target.prefix);
        match &f.widget {
            Widget::Float { .. } | Widget::Int { .. } => {
                let spin = Self::spin_box(paint, format!("{id}:spin"), target.field());
                row.child(control_box(format!("{id}:input"), spin).min_w_0())
            }
            Widget::Text { multiline: true, .. } => {
                let k = paint.ctx.font_scale;
                let spec = AreaSpec { height: px(110.0 * k), scale: k, grows: true };
                let area = text_area(paint, &id, target.field(), spec);
                row.items_start().child(area)
            }
            Widget::Path { .. } => {
                let k = paint.ctx.font_scale;
                row.child(Self::path_field(paint, &id, target.field(), k))
            }
            Widget::Text { .. } if f.is_column_chooser() => {
                let picker = column_picker::column_combo(
                    f,
                    format!("{id}:combo"),
                    target.field().setter(&paint.ctx.emit),
                );
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(gpui_kit::rems(1.5))
                        .debug_selector(sel(format!("{id}:select")))
                        .child(picker),
                )
            }
            _ => {
                let state = paint.ctx.edits.input_for(uid, f, place, paint.window, paint.cx);
                let edit = line_edit(format!("{id}:edit"), &state, f.enabled).fill();
                row.child(
                    div()
                        .flex_1()
                        .h(gpui_kit::rems(1.5))
                        .debug_selector(sel(format!("{id}:input")))
                        .child(edit),
                )
            }
        }
    }

    /// A tall field in a panel, under its caption: markdown, code, a plot, a
    /// list, or an item view (tree, table or permissions).
    fn panel_tall_row(
        &mut self,
        paint: &mut RenderCx<'_, '_, '_>,
        row: gpui_kit::Div,
        target: PanelField<'_>,
    ) -> gpui_kit::Div {
        let (uid, f, place) = (target.uid, target.f, target.place);
        let id = panel_field_id(f, target.prefix);
        let body = match &f.widget {
            Widget::Markdown | Widget::Display { format: DisplayFormat::Markdown, .. } => {
                let scale = lace_widgets::font_scale(paint.cx);
                paint.ctx.edits.markdown_box(format!("{id}:markdown"), uid, f, place, None, scale, paint.cx)
            }
            Widget::Code { .. }
            | Widget::Display { format: DisplayFormat::Code { .. } | DisplayFormat::Diff, .. } => paint
                .ctx
                .edits
                .code_box(format!("{id}:code"), uid, f, place, px(150.0), paint.window, paint.cx),
            Widget::Display { format: DisplayFormat::Plot, .. } => {
                paint.ctx.edits.chart_box(format!("{id}:plot"), uid, f, place, px(180.0), 1.0, true, paint.cx)
            }
            Widget::Display { format: DisplayFormat::Chart, .. } => paint.ctx.edits.chart_box(
                format!("{id}:chart"),
                uid,
                f,
                place,
                px(200.0),
                1.0,
                true,
                paint.cx,
            ),
            Widget::List { .. } if f.is_column_chooser() => {
                let set = target.field().setter(&paint.ctx.emit);
                column_picker::column_list_box(f, format!("{id}:list"), px(180.0), set)
            }
            Widget::List { .. } => {
                let tall = TallBox { id: format!("{id}:list"), height: px(180.0) };
                self.list_box(paint, tall, target.field())
            }
            _ => {
                let tall = TallBox { id: format!("{id}:items"), height: px(180.0) };
                self.item_box(paint, tall, target.field())
            }
        };
        row.items_start().child(div().flex_1().min_w_0().child(body))
    }

    /// The other fields in a panel: a check box, a drop-down, a button, a
    /// progress bar, a read-only value, a heading or separator, or a control
    /// nothing here draws.
    fn panel_plain_row(
        paint: &mut RenderCx<'_, '_, '_>,
        row: gpui_kit::Div,
        target: PanelField<'_>,
    ) -> gpui_kit::Div {
        let f = target.f;
        let field = target.field();
        let id = panel_field_id(f, target.prefix);
        // Qt's `QFormLayout` rows: each at least a control high.
        let control = px(paint.cx.global::<lace_widgets::LaceStyle>().control_height);
        match &f.widget {
            Widget::Bool { text } => {
                let check = check_box(&paint.ctx.emit, field, format!("{id}:toggle"), text).wrap();
                let key = format!("{}:{id}", target.uid);
                row.child(hinted(check, f, key).min_w_0().debug_selector(sel(format!("{id}:toggle"))))
            }
            // A drop-down, as on the node (Qt's `QComboBox` in both).
            Widget::Choice { items } => {
                let combo = combo_box(&paint.ctx.emit, field, format!("{id}:combo"), items).fill();
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(control)
                        .debug_selector(sel(format!("{id}:select")))
                        .child(combo),
                )
            }
            Widget::Action { icon_only: true, .. } => {
                ensure_lace(paint.ctx.theme, paint.cx);
                let id = |f: &Field| panel_field_id(f, target.prefix);
                row.child(icon_line(paint.ctx, field, id, paint.ctx.font_scale))
            }
            Widget::Action { .. } => {
                ensure_lace(paint.ctx.theme, paint.cx);
                let icon = ButtonIcon::of_action(f);
                let button = lace_button_with(format!("{id}:press"), &f.caption_text(), icon);
                let button = press_button(paint.ctx, field, button).fill();
                let key = format!("{}:{id}", target.uid);
                let boxed = control_box(format!("{id}:press"), button).min_w_0();
                row.child(hinted(boxed, f, key).flex().flex_1().min_w_0())
            }
            Widget::Progress => {
                let pct = f.value.as_f64().unwrap_or(0.0) / weave_view::form::PROGRESS_STEPS as f64 * 100.0;
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .debug_selector(sel(format!("{id}:progress")))
                        .child(ProgressBar::new(pct).disabled(!f.enabled)),
                )
                .child(div().flex_none().child(SharedString::from(format!("{pct:.0}%"))))
            }
            Widget::Heading { text } => row
                .font_weight(gpui_kit::FontWeight::BOLD)
                .pt(px(HEADING_ROOM * paint.ctx.font_scale))
                .child(div().flex_none().child(SharedString::from(text.clone())))
                .child(div().flex_1().min_w_0().child(form_line(paint.cx.theme().foreground))),
            Widget::Separator => {
                row.w_full().py(px(paint.ctx.font_scale)).child(form_line(paint.cx.theme().foreground))
            }
            Widget::Dynamic => row.child("(dynamic controls)"),
            Widget::Opaque { class } => {
                let fb = paint.ctx.extensions.resolve_control_or_fallback(opaque_label(f, class), &f.value);
                row.child(
                    div().flex_1().min_w_0().child(fb.build_element(paint.cx.theme().muted_foreground, &id)),
                )
            }
            // A read-only value: its text, muted as in a node, in as many
            // lines as it takes beside its caption; a plain display keeps
            // room for the lines it declares.
            _ => {
                let lines = match &f.widget {
                    Widget::Display { format: DisplayFormat::Plain, lines, .. } => *lines,
                    _ => 1,
                };
                // The lines and the room `panel_line` leaves round them.
                let control = paint.cx.global::<lace_widgets::LaceStyle>().control_height;
                let min_h = control + panel_line_height(paint.cx) * (lines - 1) as f32;
                row.items_start().child(
                    panel_line(paint.cx)
                        .flex_1()
                        .min_w_0()
                        .min_h(px(min_h))
                        .whitespace_normal()
                        .text_color(paint.cx.theme().muted_foreground)
                        .debug_selector(sel(format!("{id}:value")))
                        .child(SharedString::from(input_text(f))),
                )
            }
        }
    }

    /// The rows of node *uid*'s form in *panel*, each greyed out while a
    /// wire feeds the input it backs.
    fn form_rows(
        &mut self,
        paint: &mut RenderCx<'_, '_, '_>,
        uid: &str,
        panel: PanelShown<'_>,
    ) -> AnyElement {
        let canvas = paint.ctx.canvas;
        let fields = canvas.form(uid).map(|f| f.fields).unwrap_or_default();
        // In the size of the controls' own text, as in a node, and in one
        // caption column, so the controls beside the captions line up.
        let size = px(paint.cx.global::<lace_widgets::LaceStyle>().font_size);
        let column = caption_column(&fields, size, paint.ctx.font, paint.window);
        let mut rows = div().flex().flex_col().w_full().min_w_0().gap_1().text_size(size);
        for mut f in fields {
            if let Some(name) = f.name.as_deref() {
                f.enabled &= !field_wired(canvas, uid, name);
            }
            let field = PanelField { uid, f: &f, prefix: panel.prefix, place: panel.key, column };
            if let Some(row) = self.field_row(paint, field) {
                // A right-click on it opens the field's menu, as on the node
                // (a component's parts each open that of the control they
                // show).
                let name = f.name.clone().filter(|_| f.component.is_none());
                rows = rows.child(match name {
                    Some(name) => {
                        let (emit, uid, place) =
                            (paint.ctx.emit.clone(), uid.to_string(), panel.key.to_string());
                        div()
                            .w_full()
                            .min_w_0()
                            .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                                let (uid, name, place) = (uid.clone(), name.clone(), place.clone());
                                emit.emit(
                                    InspectorCommand::FieldMenu { uid, name, place, without: None },
                                    cx,
                                );
                            })
                            .child(row)
                            .into_any_element()
                    }
                    None => row,
                });
            }
        }
        panel_accented(paint.ctx, uid, node_menu_on(rows, paint.ctx.emit.clone(), uid))
    }

    // ── Panels ────────────────────────────────────────────────────────

    /// Panel *key*'s body: *target*, the node or group it shows (the
    /// selected one, or the one it is pinned to or mirrors), its form as kit
    /// widgets.
    pub(crate) fn panel_body(
        &mut self,
        ctx: &mut InspectorCtx<'_>,
        key: &str,
        target: Option<String>,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let Some(panel) = ctx.panels.get(key).cloned() else { return div().into_any_element() };
        ensure_lace(ctx.theme, cx);
        let first = key == dock::FIRST_INSPECTOR;
        let prefix = if first { String::new() } else { format!("{key}/") };
        // A node, or a group (V6's inspector shows a group as its members'
        // forms in its layout).
        let canvas = ctx.canvas;
        let group = target
            .as_ref()
            .filter(|u| !canvas.graph.nodes.contains_key(u.as_str()))
            .and_then(|u| canvas.layout.group(u))
            .cloned();
        let node = target.clone().filter(|_| group.is_none());
        let shown = PanelShown { key, prefix: &prefix, target: target.as_deref(), group: group.as_ref() };
        let mut paint = RenderCx { ctx, window, cx };
        let mut body = div()
            .size_full()
            .when_some(target.as_deref(), |d, shown| node_menu_on(d, paint.ctx.emit.clone(), shown))
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            // No fill of its own: the dock paints the theme's panel colour
            // behind every pane, as Lace's do.
            .text_color(paint.cx.theme().foreground)
            .debug_selector(sel(if first { "inspector".into() } else { format!("panel:{key}") }))
            .child(title_row(paint.ctx, &panel.kind, shown))
            .children(state_badge(paint.ctx, shown, paint.cx));
        if let Some(g) = &group {
            body = body.child(self.inspector_group(&mut paint, g, shown));
        }
        if let Some(uid) = &node {
            body = body
                .children(node_notes(paint.ctx, uid, paint.cx))
                .children(self.node_body(&mut paint, uid, shown));
        }
        // Inputs of nodes no longer shown here are dropped.
        let kept: Vec<String> =
            group.as_ref().map_or_else(|| node.iter().cloned().collect(), |g| g.members.clone());
        drop_unshown(paint.ctx.edits, &mut self.item_views, key, &kept);
        body.into_any_element()
    }

    /// What node *uid* shows in *panel*: its form's rows (a control high,
    /// closer than the panel's other parts), unless an extension's body
    /// takes its whole place, then that body.
    fn node_body(
        &mut self,
        paint: &mut RenderCx<'_, '_, '_>,
        uid: &str,
        panel: PanelShown<'_>,
    ) -> Vec<AnyElement> {
        let body_ext = paint
            .ctx
            .canvas
            .graph
            .nodes
            .get(uid)
            .and_then(|n| paint.ctx.extensions.body_for(n).map(|b| (n.clone(), b)));
        let full_body =
            body_ext.as_ref().is_some_and(|(_, b)| b.placement() == weave_gpui_ext::BodyPlacement::Full);
        let mut parts = Vec::new();
        if !full_body {
            parts.push(self.form_rows(paint, uid, panel));
        }
        if let Some((node, renderer)) = body_ext {
            let place = weave_gpui_ext::BodyPlace::Panel { key: panel.key.to_string() };
            let ctx = weave_gpui_ext::BodyCtx::new(node, place, paint.ctx.host.clone());
            let built = renderer.build(&ctx, paint.window, paint.cx);
            // Its width is the panel's, never its own: a wide view scrolls
            // inside the panel rather than widening it.
            parts.push(
                div()
                    .w_full()
                    .min_w_0()
                    .debug_selector(sel(format!("{}node-body", panel.prefix)))
                    .child(built)
                    .into_any_element(),
            );
        }
        parts
    }

    /// Group *g* in a panel (V6's group inspector): each member's form in a
    /// pane, laid out as the group is, in Lace's restacking splitters
    /// (Weave's `WeaveSplitter`: a split too cramped its own way turns the
    /// other, and turns back only with 30 px to spare).
    fn inspector_group(
        &mut self,
        paint: &mut RenderCx<'_, '_, '_>,
        g: &weave_view::GroupBox,
        panel: PanelShown<'_>,
    ) -> AnyElement {
        let id = format!("{}group:{}", panel.prefix, g.uid);
        let layout = g.spec.layout.clone();
        let props = InspectorSplitProps { id: &id, g, prefix: panel.prefix, key: panel.key };
        let top = SplitAt { split: &layout, path: &[] };
        let inner = self.inspector_split(paint, top, props);
        div().flex_1().min_h_0().w_full().debug_selector(sel(id.clone())).child(inner).into_any_element()
    }

    /// One split (or pane) of [`inspector_group`](Self::inspector_group) at
    /// *at*'s path.
    fn inspector_split(
        &mut self,
        paint: &mut RenderCx<'_, '_, '_>,
        at: SplitAt<'_>,
        props: InspectorSplitProps<'_>,
    ) -> AnyElement {
        use weave_view::group::Split;
        match at.split {
            Split::Leaf(member) => self.inspector_member_pane(paint, member, props),
            Split::Split { horizontal, sizes, children } => {
                let shape = SplitShape { horizontal: *horizontal, sizes, children, path: at.path };
                self.inspector_splitter(paint, shape, props)
            }
        }
    }

    /// A member's pane: its title over its form.
    fn inspector_member_pane(
        &mut self,
        paint: &mut RenderCx<'_, '_, '_>,
        member: &str,
        props: InspectorSplitProps<'_>,
    ) -> AnyElement {
        let InspectorSplitProps { id, prefix, key, .. } = props;
        let title =
            paint.ctx.canvas.graph.nodes.get(member).map_or_else(|| member.to_string(), |n| n.title.clone());
        let full_prefix = format!("{prefix}{member}/");
        let panel = PanelShown { key, prefix: &full_prefix, target: None, group: None };
        let rows = self.form_rows(paint, member, panel);
        div()
            .id(SharedString::from(format!("{id}/pane:{member}")))
            .size_full()
            .overflow_y_scroll()
            .p_1()
            .flex()
            .flex_col()
            .gap_1()
            .debug_selector(sel(format!("{prefix}group-pane:{member}")))
            .child(
                div()
                    .text_color(paint.cx.theme().muted_foreground)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(SharedString::from(title)),
            )
            .child(rows)
            .into_any_element()
    }

    /// A split's restacking splitter, its children's panes in it.
    fn inspector_splitter(
        &mut self,
        paint: &mut RenderCx<'_, '_, '_>,
        shape: SplitShape<'_>,
        props: InspectorSplitProps<'_>,
    ) -> AnyElement {
        use weave_view::group::{GUTTER, natural};
        let SplitShape { horizontal, sizes, children, path } = shape;
        // A pane's least size: its form, under a caption row.
        let least: HashMap<String, (f64, f64)> = props
            .g
            .members
            .iter()
            .filter_map(|u| {
                paint
                    .ctx
                    .canvas
                    .graph
                    .nodes
                    .get(u)
                    .map(|n| (u.clone(), (n.form_width.max(120.0), 24.0 + n.form_height)))
            })
            .collect();
        let leaf = |u: &str| least.get(u).copied().unwrap_or((0.0, 0.0));
        let sizes_of: Vec<(f64, f64)> = children.iter().map(|c| natural(c, &leaf)).collect();
        let gutters = GUTTER * children.len().saturating_sub(1) as f64;
        let across: f64 = sizes_of.iter().map(|s| s.0).sum::<f64>() + gutters;
        let down: f64 = sizes_of.iter().map(|s| s.1).sum::<f64>() + gutters;
        let sid =
            format!("{}/{}", props.id, path.iter().map(|i| i.to_string()).collect::<Vec<_>>().join("."));
        // Lace's default hysteresis is Weave's 30 px.
        let mut s = lace_widgets::controls::Splitter::new(ElementId::Name(SharedString::from(sid)));
        s = if horizontal {
            // Side by side: stacks when too narrow for them.
            s.restack(across as f32)
        } else {
            // Stacked: side by side when too short, where they fit across.
            s.vertical().restack(down as f32).restack_across(across as f32)
        };
        for (i, c) in children.iter().enumerate() {
            let mut p = path.to_vec();
            p.push(i);
            let pane = self.inspector_split(paint, SplitAt { split: c, path: &p }, props);
            let stretch = sizes.get(i).copied().filter(|v| *v > 0).unwrap_or(1) as f32;
            s = s.pane(pane, stretch);
        }
        s.into_any_element()
    }

    // ── Node rows ─────────────────────────────────────────────────────

    /// One field of a node's form, drawn in the node's body the way the Qt
    /// node lays out its widgets: a caption and the kit widget, a row each.
    pub(crate) fn node_field(
        &mut self,
        ctx: &mut InspectorCtx<'_>,
        uid: &str,
        f: &Field,
        g: RowGeometry,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> Option<AnyElement> {
        if !f.has_row() {
            return None;
        }
        ensure_lace(ctx.theme, cx);
        let whole = FieldRef { uid, f, place: "node" };
        let mut rows = |paint: &mut RenderCx<'_, '_, '_>, f: &Field, column: Pixels| {
            let g = RowGeometry { column, ..g };
            self.node_field(paint.ctx, uid, f, g, paint.window, paint.cx)
        };
        let paint = &mut RenderCx { ctx, window, cx };
        if let Some(el) = component(paint, whole, Shown::node(g.zoom), &mut rows) {
            return Some(el);
        }
        if f.label_above {
            let k = g.zoom * ctx.font_scale;
            let key = format!("node-field:{uid}:{}", f.name.as_deref().unwrap_or(&f.kind));
            let line = div()
                .flex()
                .items_center()
                .h(px(LABEL_LINE as f32 * k))
                .text_size(px(12.0 * k))
                .text_color(hsla(ctx.theme.body_text));
            let body = self.node_field(ctx, uid, &uncaptioned(f), g, window, cx)?;
            let el = div().flex().flex_col().w_full().min_w_0();
            return Some(el.child(with_caption(line, f, px(0.0), &key)).child(body).into_any_element());
        }
        // A field that backs an input greys out while a wire feeds it.
        let wired = f.name.as_deref().is_some_and(|name| field_wired(ctx.canvas, uid, name));
        let mut f = f.clone();
        f.enabled &= !wired;
        let f = &f;
        let ext_renderer = ctx.extensions.control_arc(&f.kind);
        let spec = RowSpec { geometry: g, renderer: ext_renderer.as_deref() };
        let fr = node_field_row(ctx, uid, f, spec);
        let mut paint = RenderCx { ctx, window, cx };
        let target = FieldRef { uid, f, place: "node" };
        let key = fr.id.clone();
        // Whether the row draws the caption that says its description.
        let captioned = f.caption.as_deref().is_some_and(|c| !c.is_empty())
            && (ext_renderer.is_some()
                || !matches!(f.widget, Widget::Heading { .. } | Widget::Progress | Widget::Dynamic));
        // A checkbox, a button and a read-only value say it themselves.
        let mut own = false;
        let el = if let Some(renderer) = ext_renderer {
            let built = renderer.build(&field_ctx(paint.ctx, target, fr.z), paint.window, paint.cx);
            // A custom control is never centred in its row, and never spills
            // past it: the row starts at its top and clips what would hang out.
            let built = div().flex_1().h_full().min_w_0().overflow_hidden().child(built);
            let built = if renderer.row_size(f) == RowSize::Tall { keep_wheel(built) } else { built };
            with_caption(fr.row.items_start().overflow_hidden(), f, fr.column, &fr.id)
                .child(built)
                .into_any_element()
        } else {
            let editable = f.name.is_some() && f.enabled;
            match &f.widget {
                Widget::Text { .. } if f.is_column_chooser() => {
                    Self::node_field_editor(&mut paint, target, fr)
                }
                Widget::Float { .. } | Widget::Int { .. } | Widget::Text { .. } | Widget::Path { .. }
                    if editable =>
                {
                    Self::node_field_editor(&mut paint, target, fr)
                }
                _ if panel_tall(f) => {
                    // Charts show their own hover tooltips instead of the field description bubble.
                    own = matches!(
                        f.widget,
                        Widget::Display { format: DisplayFormat::Chart | DisplayFormat::Plot, .. }
                    );
                    self.node_field_tall(&mut paint, target, fr)
                }
                _ => {
                    own = !matches!(
                        f.widget,
                        Widget::Choice { .. }
                            | Widget::Progress
                            | Widget::Heading { .. }
                            | Widget::Dynamic
                            | Widget::Opaque { .. }
                    );
                    node_field_plain(&mut paint, target, fr)
                }
            }
        };
        if captioned || own {
            return Some(el);
        }
        Some(hinted(el, f, key).w_full().into_any_element())
    }

    /// An editable number, text or path field.
    fn node_field_editor(paint: &mut RenderCx<'_, '_, '_>, target: FieldRef<'_>, fr: FieldRow) -> AnyElement {
        let (uid, f) = (target.uid, target.f);
        let FieldRow { id, row, column, tall, z, fs } = fr;
        let control = match &f.widget {
            Widget::Text { multiline: true, .. } => {
                let spec = AreaSpec { height: tall, scale: z * fs, grows: false };
                let area = text_area(paint, &id, FieldRef { uid, f, place: "node" }, spec);
                let area = keep_wheel(div().flex_1().min_w_0().child(area));
                return with_caption(row.items_start(), f, column, &id).child(area).into_any_element();
            }
            Widget::Path { .. } => {
                let path = Self::path_field(paint, &id, target, z * fs);
                return with_caption(row, f, column, &id).child(path).into_any_element();
            }
            Widget::Text { .. } if f.is_column_chooser() => {
                let picker =
                    column_picker::column_combo(f, format!("{id}:combo"), target.setter(&paint.ctx.emit));
                return with_caption(row, f, column, &id)
                    .child(control_box(format!("{id}:select"), picker))
                    .into_any_element();
            }
            Widget::Text { .. } => {
                let state = paint.ctx.edits.input_for(uid, f, "node", paint.window, paint.cx);
                line_edit(format!("{id}:edit"), &state, f.enabled).fill().into_any_element()
            }
            _ => Self::spin_box(paint, format!("{id}:spin"), target),
        };
        with_caption(row, f, column, &id)
            .child(control_box(format!("{id}:input"), control))
            .into_any_element()
    }

    /// A tall field: markdown, code, a plot, a list, or an item view (tree,
    /// table or permissions), under its caption.
    fn node_field_tall(
        &mut self,
        paint: &mut RenderCx<'_, '_, '_>,
        target: FieldRef<'_>,
        fr: FieldRow,
    ) -> AnyElement {
        let FieldRow { id, row, column, tall: h, z, fs } = fr;
        let (uid, f) = (target.uid, target.f);
        let body = match &f.widget {
            Widget::Markdown | Widget::Display { format: DisplayFormat::Markdown, .. } => paint
                .ctx
                .edits
                .markdown_box(format!("{id}:markdown"), uid, f, "node", Some(h), z * fs, paint.cx),
            Widget::Code { .. }
            | Widget::Display { format: DisplayFormat::Code { .. } | DisplayFormat::Diff, .. } => {
                paint.ctx.edits.code_box(format!("{id}:code"), uid, f, "node", h, paint.window, paint.cx)
            }
            Widget::Display { format: DisplayFormat::Plot, .. } => {
                let selected = paint.ctx.canvas.selection.contains(uid);
                paint.ctx.edits.chart_box(format!("{id}:plot"), uid, f, "node", h, z * fs, selected, paint.cx)
            }
            Widget::Display { format: DisplayFormat::Chart, .. } => {
                let selected = paint.ctx.canvas.selection.contains(uid);
                paint.ctx.edits.chart_box(
                    format!("{id}:chart"),
                    uid,
                    f,
                    "node",
                    h,
                    z * fs,
                    selected,
                    paint.cx,
                )
            }
            Widget::List { .. } if f.is_column_chooser() => {
                let set = target.setter(&paint.ctx.emit);
                column_picker::column_list_box(f, format!("{id}:list"), h, set)
            }
            Widget::List { .. } => {
                let tall = TallBox { id: format!("{id}:list"), height: h };
                self.list_box(paint, tall, target)
            }
            _ => {
                let tall = TallBox { id: format!("{id}:items"), height: h };
                self.item_box(paint, tall, target)
            }
        };
        // A chart decides for itself: the wheel is its own once it is active.
        let chart =
            matches!(f.widget, Widget::Display { format: DisplayFormat::Chart | DisplayFormat::Plot, .. });
        let body = div().flex_1().min_w_0().child(body);
        let body = if chart { body } else { keep_wheel(body) };
        with_caption(row.items_start(), f, column, &id).child(body).into_any_element()
    }
}

/// The shape of one split of a group's layout: its direction, its
/// children's stretches, the children, and where it is in the layout.
#[derive(Clone, Copy)]
struct SplitShape<'a> {
    horizontal: bool,
    sizes: &'a [i64],
    children: &'a [weave_view::group::Split],
    path: &'a [usize],
}

/// One split (or pane) of a group's layout, and where it is in that layout.
#[derive(Clone, Copy)]
struct SplitAt<'a> {
    split: &'a weave_view::group::Split,
    path: &'a [usize],
}

/// What choosing *path* for path field *field* of node *uid* sends: the
/// value, and (a field with a history) the path remembered.
fn choose_path(uid: String, field: Field, path: String) -> Vec<InspectorCommand> {
    let remember = match (&field.widget, &field.name) {
        (Widget::Path { history, .. }, Some(name)) if *history > 0 => {
            Some(InspectorCommand::RememberPath { uid: uid.clone(), name: name.clone(), path: path.clone() })
        }
        _ => None,
    };
    let set = InspectorCommand::SetParam { uid, field, value: json!(path) };
    std::iter::once(set).chain(remember).collect()
}

/// A table display's headers and row count, from `node.table` (no rows):
/// nothing when it cannot be read.
fn table_head(src: FieldSource<'_>) -> (Vec<String>, usize) {
    let id = FieldId { uid: src.uid, name: src.f.name.as_deref().unwrap_or_default() };
    match table_window(src.canvas, id, 0, Some(0)) {
        Ok(w) => (
            w["columns"]
                .as_array()
                .map(|c| c.iter().map(|s| s.as_str().unwrap_or_default().to_string()).collect())
                .unwrap_or_default(),
            w["rows"].as_u64().unwrap_or(0) as usize,
        ),
        Err(_) => (Vec::new(), 0),
    }
}

/// Whether field *f* is edited in a panel's editor row: a named number or
/// text, or a named, enabled path.
fn panel_editor(f: &Field) -> bool {
    match &f.widget {
        Widget::Float { .. } | Widget::Int { .. } | Widget::Text { .. } => f.name.is_some(),
        Widget::Path { .. } => f.name.is_some() && f.enabled,
        _ => false,
    }
}

/// Whether field *f* draws in a tall row: Markdown, code or a diff, a plot,
/// a list, a tree, a table or a permission tree.
fn panel_tall(f: &Field) -> bool {
    matches!(
        f.widget,
        Widget::Markdown
            | Widget::Code { .. }
            | Widget::List { .. }
            | Widget::Tree { .. }
            | Widget::Table { .. }
            | Widget::PermissionTree { .. }
            | Widget::Display {
                format: DisplayFormat::Markdown
                    | DisplayFormat::Code { .. }
                    | DisplayFormat::Diff
                    | DisplayFormat::Plot
                    | DisplayFormat::Chart
                    | DisplayFormat::Table { .. },
                ..
            }
    )
}

/// What an opaque control is resolved by: an extension control's own kind,
/// else its class.
fn opaque_label<'a>(f: &'a Field, class: &'a str) -> &'a str {
    if weave_view::form::is_extension_control_kind(&f.kind) { f.kind.as_str() } else { class }
}

/// A panel's title row: what it shows, then (an inspector) the lock that
/// keeps it on that whatever is selected.
fn title_row(
    ctx: &InspectorCtx<'_>,
    kind: &weave_view::panels::PanelKind,
    panel: PanelShown<'_>,
) -> AnyElement {
    let title = panel_title(ctx.canvas, panel.target, panel.group);
    let mut row = div().flex().items_center().gap_2().min_w_0().child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .when(panel.target.is_some(), |d| d.font_weight(gpui_kit::FontWeight::BOLD))
            .debug_selector(sel(format!("{}panel-title", panel.prefix)))
            .child(SharedString::from(title)),
    );
    if let weave_view::panels::PanelKind::Inspector { pinned } = kind {
        // Qt's pin, as a lock: closed while it keeps what it shows.
        let (action, tip, enabled) = if pinned.is_some() {
            ("icon:lock", "Unlock: follow the selection", true)
        } else {
            ("icon:lock-open", "Lock to what is shown", panel.target.is_some())
        };
        let (emit, k) = (ctx.emit.clone(), panel.key.to_string());
        let icon = IconAction { icon: ButtonIcon::of_label(action), tip };
        row = row.child(icon_button(
            format!("{}pin", panel.prefix),
            icon,
            ctx.font_scale,
            enabled,
            move |_, cx| {
                emit.emit(InspectorCommand::TogglePin(k.clone()), cx);
            },
        ));
    }
    row.into_any_element()
}

/// *el*, showing node or group *shown* in a panel: a right-click on it opens
/// the menu that has on the canvas.
fn node_menu_on(el: gpui_kit::Div, emit: Emitter, shown: &str) -> gpui_kit::Div {
    let shown = shown.to_string();
    el.on_mouse_down(MouseButton::Right, move |ev, _, cx| {
        let at = weave_view::Point::new(f64::from(ev.position.x), f64::from(ev.position.y));
        emit.emit(InspectorCommand::PanelMenu { shown: shown.clone(), at }, cx);
    })
}

/// V6's state badge under the title (`PanelHeader.set_state_text`): the
/// state's name, small and grey; a group's, its members' worst.
fn state_badge(ctx: &InspectorCtx<'_>, panel: PanelShown<'_>, cx: &App) -> Option<AnyElement> {
    let state = match (panel.group, panel.target) {
        (Some(g), _) => ctx.canvas.group_state(&g.uid),
        (None, Some(u)) => ctx.canvas.graph.nodes.get(u).map(|n| n.state.clone()),
        _ => None,
    }?;
    Some(
        div()
            .mt(px(-6.0))
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .debug_selector(sel(format!("{}panel-state", panel.prefix)))
            .child(SharedString::from(state))
            .into_any_element(),
    )
}

/// How a node field's row is sized and drawn: the row's geometry, and the
/// extension control that draws it, if one does.
#[derive(Clone, Copy)]
struct RowSpec<'a> {
    geometry: RowGeometry,
    renderer: Option<&'a dyn weave_gpui_ext::ControlRenderer>,
}

/// Field *f*'s row in node *uid*: rows grow with the central font size; a
/// tall row also takes its geometry's `extra`, its share of a sized node's
/// room beyond its form.
fn node_field_row(ctx: &InspectorCtx<'_>, uid: &str, f: &Field, spec: RowSpec<'_>) -> FieldRow {
    let RowGeometry { zoom: z, extra, column } = spec.geometry;
    let ext = spec.renderer;
    let key = f.name.clone().unwrap_or_else(|| f.kind.clone());
    let id = format!("node-field:{uid}:{key}");
    let row_sz = ext.map_or_else(|| f.row_size(), |r| r.row_size(f));
    let fs = ctx.font_scale;
    let tall_h = (TALL_ROW as f32 * fs + extra) * z;
    // An extension control says how tall it is; its row grows to hold it
    // rather than centring it in a field row, which would hang out of the
    // node above and below.
    let ext_h = ext.map(|r| r.preferred_height(f));
    let base_h = match ext_h.filter(|h| *h > 0.0) {
        Some(h) => h as f32,
        None => match row_sz {
            RowSize::Tall | RowSize::TallLabelled => TALL_ROW as f32,
            RowSize::Text => TEXT_ROW as f32,
            RowSize::Heading => HEADING_ROW as f32,
            RowSize::Lines(n) => TEXT_ROW as f32 + TEXT_LINE as f32 * n.saturating_sub(1) as f32,
            RowSize::Separator => SEPARATOR_ROW as f32,
            RowSize::Field => FIELD_ROW as f32,
            RowSize::Typed => TYPED_ROW as f32,
        },
    };
    let row_h = px((base_h * fs + if row_sz == RowSize::Tall { extra } else { 0.0 }) * z);
    let row = div()
        .flex()
        .items_center()
        .gap(px(6.0 * z))
        .h(row_h)
        .w_full()
        .text_size(px(12.0 * z * fs))
        .text_color(hsla(ctx.theme.body_text))
        .debug_selector(sel(id.clone()));
    FieldRow { id, row, column, tall: px(tall_h - 6.0 * fs * z), z, fs }
}

/// The most characters of a read-only value every node has room for.
const SHORT_VALUE: usize = 16;

/// What a node shows for display *text* in *lines* rows. One row takes the
/// text's lines joined with ` · `; more take the text as it is, which wraps
/// over them. The flag says whether some of it may not fit: more lines than
/// rows, or more characters than every node has room for.
fn node_display_text(text: &str, lines: u32) -> (String, bool) {
    let long = text.chars().count() > SHORT_VALUE * lines.max(1) as usize;
    if lines > 1 {
        return (text.trim_end().to_string(), long || text.lines().count() > lines as usize);
    }
    let all: Vec<&str> = text.lines().collect();
    (all.join(" \u{b7} "), long || all.len() > 1)
}

/// The other node fields: a separator, choice, check box, button, progress
/// bar or heading, a read-only value, or a control nothing here draws.
fn node_field_plain(paint: &mut RenderCx<'_, '_, '_>, target: FieldRef<'_>, fr: FieldRow) -> AnyElement {
    let FieldRow { id, row, column, z, fs, .. } = fr;
    let f = target.f;
    let muted = hsla(mix_rgb(paint.ctx.theme.body_text, paint.ctx.theme.body_bg, 0.55, 255));
    match &f.widget {
        Widget::Separator => row.child(form_line(hsla(paint.ctx.theme.body_text))).into_any_element(),
        Widget::Choice { items } => {
            // It fills a row sized in rems, so it zooms with the node, as
            // the spin box does.
            let combo = combo_box(&paint.ctx.emit, target, format!("{id}:combo"), items).fill();
            with_caption(row, f, column, &id)
                .child(control_box(format!("{id}:select"), combo))
                .into_any_element()
        }
        Widget::Bool { text } => {
            let check = check_box(&paint.ctx.emit, target, format!("{id}:toggle"), text);
            let toggle = hinted(check, f, format!("{id}:toggle"));
            with_caption(row, f, column, &id)
                .child(toggle.debug_selector(sel(format!("{id}:toggle"))))
                .into_any_element()
        }
        Widget::Action { icon_only: true, .. } => {
            ensure_lace(paint.ctx.theme, paint.cx);
            let uid = target.uid;
            let id = |f: &Field| format!("node-field:{uid}:{}", f.name.as_deref().unwrap_or(&f.kind));
            row.child(icon_line(paint.ctx, target, id, z * fs)).into_any_element()
        }
        Widget::Action { .. } => {
            ensure_lace(paint.ctx.theme, paint.cx);
            let icon = ButtonIcon::of_action(f);
            let button = node_button(format!("{id}:press"), &f.caption_text(), icon, z * fs);
            let button = press_button(paint.ctx, target, button).fill();
            let boxed = control_box(format!("{id}:press"), button);
            row.child(hinted(boxed, f, format!("{id}:press")).flex().flex_1()).into_any_element()
        }
        Widget::Progress => {
            let pct = f.value.as_f64().unwrap_or(0.0) / weave_view::form::PROGRESS_STEPS as f64 * 100.0;
            row.child(
                div()
                    .flex_1()
                    .debug_selector(sel(format!("{id}:progress")))
                    .child(ProgressBar::new(pct).disabled(!f.enabled)),
            )
            .into_any_element()
        }
        Widget::Heading { text } => row
            .font_weight(FontWeight::BOLD)
            .pt(px(HEADING_ROOM * fs * z))
            .child(div().flex_none().child(SharedString::from(text.clone())))
            .child(div().flex_1().min_w_0().child(form_line(hsla(paint.ctx.theme.body_text))))
            .into_any_element(),
        Widget::Dynamic => row.child("(dynamic controls)").into_any_element(),
        Widget::Opaque { class } => {
            let fb = paint.ctx.extensions.resolve_control_or_fallback(opaque_label(f, class), &f.value);
            with_caption(row, f, column, &id)
                .child(div().flex_1().min_w_0().child(fb.build_element(muted, &id)))
                .into_any_element()
        }
        // Read-only values (a disabled spin box, a display): the caption in
        // its column, the value muted in the field's. A plain display wraps
        // over the lines it declares, one by default; what does not fit ends
        // in an ellipsis, with the whole text on hover.
        _ => {
            let text = input_text(f);
            let lines = match &f.widget {
                Widget::Display { format: DisplayFormat::Plain, lines, .. } => *lines,
                _ => 1,
            };
            let (shown, cut) = node_display_text(&text, lines);
            // Without a caption, the value says the description too.
            let said = f.caption.as_deref().is_none_or(str::is_empty).then_some(f.tooltip.as_str());
            let tip = match (said.filter(|s| !s.is_empty()), cut) {
                (Some(said), true) => format!("{said}\n\n{text}"),
                (Some(said), false) => said.to_string(),
                (None, true) => text.to_string(),
                (None, false) => String::new(),
            };
            // Several lines are equally far apart, the first as far from the
            // row's top as the last from its bottom.
            let styled = if lines > 1 {
                let room = (TEXT_ROW - TEXT_LINE) as f32 / 2.0;
                row.items_start().pt(px(room * fs * z)).line_height(px(TEXT_LINE as f32 * fs * z))
            } else {
                row
            };
            with_caption(styled, f, column, &id)
                .child(
                    div()
                        .id(SharedString::from(format!("{id}:value")))
                        .flex_1()
                        .min_w_0()
                        .text_color(muted)
                        .hint(tip)
                        .map(|value| match lines {
                            0 | 1 => value.truncate(),
                            n => value.overflow_hidden().text_ellipsis().line_clamp(n as usize),
                        })
                        .child(SharedString::from(shown)),
                )
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_display_joins_its_lines_in_one_row_and_wraps_over_more() {
        let shown = |text: &str, lines| node_display_text(text, lines);
        assert_eq!(shown("", 1), (String::new(), false));
        assert_eq!(shown("one\ntwo", 1), ("one \u{b7} two".to_string(), true));
        assert_eq!(shown("one\ntwo\n", 2), ("one\ntwo".to_string(), false), "one row each");
        assert_eq!(shown("one\ntwo\nthree", 2), ("one\ntwo\nthree".to_string(), true), "one too many");
        let sentence = "x".repeat(SHORT_VALUE + 1);
        assert!(shown(&sentence, 1).1, "longer than one row is sure to hold");
        assert!(!shown(&sentence, 2).1);
    }

    #[test]
    fn a_path_field_filters_by_the_extensions_its_filters_name() {
        let of = |f: &[&str]| path_filter(&f.iter().map(ToString::to_string).collect::<Vec<_>>());
        let books = of(&["Workbooks (*.xlsx *.ods)", "Text (*.csv)", "All Files (*)"]).unwrap();
        assert_eq!(books, ("Workbooks".into(), vec!["xlsx".into(), "ods".into(), "csv".into()]));
        assert_eq!(of(&["*.csv"]).unwrap().1, ["csv"]);
        assert_eq!(of(&["All Files (*)", "Text (*.csv)"]), None, "every file is what it starts with");
        assert_eq!(of(&["*.*"]), None);
        assert_eq!(of(&[]), None);
    }

    #[test]
    fn a_nodes_lost_chunks_read_as_one_line_and_as_nothing_when_whole() {
        assert_eq!(stream_dropped_note(&BTreeMap::new()), None, "a whole stream says nothing");
        // A port that lost nothing is not a truncation either.
        let mut dropped = BTreeMap::from([("frames".to_string(), 0)]);
        assert_eq!(stream_dropped_note(&dropped), None);
        dropped.insert("frames".to_string(), 15);
        dropped.insert("log".to_string(), 2);
        assert_eq!(
            stream_dropped_note(&dropped).as_deref(),
            Some("Stream truncated: 17 chunks dropped (frames 15, log 2)")
        );
        // One chunk is one chunk.
        let one = BTreeMap::from([("frames".to_string(), 1)]);
        assert_eq!(
            stream_dropped_note(&one).as_deref(),
            Some("Stream truncated: 1 chunk dropped (frames 1)")
        );
    }

    #[test]
    fn a_list_edit_adds_removes_and_moves_within_bounds() {
        let f = json!(["a", "b", "c"]);
        assert_eq!(
            list_after(&f, ListOp::Add, None, Some(" d ".into())),
            Some((vec!["a".into(), "b".into(), "c".into(), "d".into()], Some(3)))
        );
        assert_eq!(list_after(&f, ListOp::Add, None, Some("  ".into())), None, "a blank entry adds nothing");
        assert_eq!(
            list_after(&f, ListOp::Remove, Some(2), None),
            Some((vec!["a".into(), "b".into()], Some(1)))
        );
        assert_eq!(list_after(&f, ListOp::Move(-1), Some(0), None), None, "the first item moves no higher");
        assert_eq!(
            list_after(&f, ListOp::Move(1), Some(0), None),
            Some((vec!["b".into(), "a".into(), "c".into()], Some(1)))
        );
        assert_eq!(list_after(&f, ListOp::Remove, None, None), None, "nothing current, nothing removed");
    }
}

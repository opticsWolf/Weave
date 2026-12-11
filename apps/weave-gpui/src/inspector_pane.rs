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

use super::*;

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
    /// Press action *name* of node *uid* (`node.press`).
    Press { uid: String, name: String },
    /// Pin panel *key* to what it shows, or unpin it.
    TogglePin(String),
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
            panel_accent: $w.style.panel_accent,
            edits: &mut $w.edits,
        }
    };
}
pub(crate) use inspector_ctx;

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

/// The width of a node's caption column at zoom *z*: its widest caption
/// among the visible *fields* in a caption column, measured in the node's
/// 12 px text (Qt's `QFormLayout` label column).
pub(crate) fn caption_column(fields: &[Field], z: f32, window: &mut Window) -> Pixels {
    let font = window.text_style().font();
    let size = px(12.0 * z);
    fields
        .iter()
        .filter(|f| f.visible && f.in_caption_column())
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

/// Folder *parent*'s rows, from its listing: each entry's name, its path
/// as the row's value, and a folder an [`UNLISTED`] row of its own.
fn fill_folder(m: &mut ItemModel, values: &mut Vec<J>, parent: NodeId, entries: Vec<(String, String, bool)>) {
    for c in m.children(Some(parent)).to_vec() {
        m.remove(c);
    }
    for (name, path, dir) in entries {
        let id = m.add_row(Some(parent), vec![ItemValue::from(name.as_str())]);
        m.set_editable(id, false);
        put_value(values, id, J::String(path));
        if dir {
            let below = m.add_row(Some(id), vec![ItemValue::from(UNLISTED)]);
            m.set_editable(below, false);
            put_value(values, below, J::Null);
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

/// The entries of folder *path* in permission tree (*uid*, *field*), as
/// `(name, path, is_folder)` (`fs.list`, a read through the canvas's own
/// client); a folder that cannot be listed has none.
fn list_folder(
    canvas: &CanvasView<SharedClient>,
    uid: &str,
    field: &str,
    path: &str,
) -> Vec<(String, String, bool)> {
    let Ok(out) = canvas.client.clone().call("fs.list", json!({"uid": uid, "name": field, "path": path}))
    else {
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

/// Cells of table display (*uid*, *name*), `node.table`: rows `row ..
/// row+rows` (`None`: to the end), all columns.
fn table_window(
    canvas: &CanvasView<SharedClient>,
    uid: &str,
    name: &str,
    row: usize,
    rows: Option<usize>,
) -> Result<J, weave_view::ViewError> {
    let mut params = json!({"uid": uid, "name": name, "row": row});
    if let Some(n) = rows {
        params["rows"] = json!(n);
    }
    canvas.client.clone().call("node.table", params)
}

/// The folders under *parent* that *open* names, listed and opened, and
/// theirs below them: a permission tree opened as another place shows it.
fn open_saved(
    canvas: &CanvasView<SharedClient>,
    uid: &str,
    field: &str,
    m: &mut ItemModel,
    values: &mut Vec<J>,
    parent: NodeId,
    open: &Opened,
) {
    for id in m.children(Some(parent)).to_vec() {
        let Some(J::String(path)) = values.get(id).cloned() else { continue };
        if !open.is_open(&path, false) || m.children(Some(id)).is_empty() {
            continue;
        }
        let unlisted = m.children(Some(id)).first().is_some_and(|c| values.get(*c).is_none_or(J::is_null));
        if unlisted {
            let entries = list_folder(canvas, uid, field, &path);
            fill_folder(m, values, id, entries);
        }
        m.set_expanded(id, true);
        open_saved(canvas, uid, field, m, values, id, open);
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

/// The smallest and largest x and y over every finite point of *series*
/// (none: nothing to draw).
fn plot_extent(series: &[(Vec<f64>, Vec<f64>)]) -> Option<(f64, f64, f64, f64)> {
    let mut points =
        series.iter().flat_map(|(xs, ys)| xs.iter().zip(ys)).filter(|(x, y)| x.is_finite() && y.is_finite());
    let (&x, &y) = points.next()?;
    Some(points.fold((x, x, y, y), |(a, b, c, d), (&x, &y)| (a.min(x), b.max(x), c.min(y), d.max(y))))
}

/// A plot label: a number in at most four significant decimals.
fn short_num(v: f64) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_string() }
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

/// A table of *value*'s rows, each editable or not.
fn table_model(value: &J, columns: &[String], editable: bool) -> ItemModel {
    let (columns, rows) = table_parts(value, columns);
    let mut m = ItemModel::table(columns, rows.iter().map(|r| r.iter().map(item_value).collect()));
    for id in 0..rows.len() {
        m.set_editable(id, editable);
    }
    m
}

/// The model and its view. A table's last column takes what its box has
/// left, so a narrow table fills its node or panel; a wide one still
/// scrolls. A tree's one column is its box's width, long names eliding.
fn new_item_view(
    model: ItemModel,
    mode: Mode,
    current: Option<usize>,
    cx: &mut App,
) -> (Entity<ItemModel>, Entity<ItemView>) {
    let header = mode == Mode::Table;
    let last = if header || mode == Mode::Tree { model.column_count().checked_sub(1) } else { None };
    let model = cx.new(|_| model);
    let view = cx.new(|cx| {
        let mut v = ItemView::new(&model, mode, cx).header(header);
        if let Some(ix) = last {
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
fn with_caption(row: gpui_kit::Div, f: &Field, column: Pixels) -> gpui_kit::Div {
    match &f.caption {
        Some(c) if f.in_caption_column() => row.child(
            div().flex_none().w(column).whitespace_nowrap().child(SharedString::from(caption_text(c))),
        ),
        Some(c) if !c.is_empty() => row.child(div().flex_none().child(SharedString::from(caption_text(c)))),
        _ => row,
    }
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
    }
}

/// Lace's `QPushButton` labelled *label*, with the icon (and tint) Qt's
/// `SyncButton` gives that label, if any.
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

/// An icon-only Lace button (Qt's `SyncButton(show_label=False)`) for
/// *action* (a `SEMANTIC_MAP` label), *tip* shown on hover. The caller has
/// the Lace style installed.
fn icon_button(
    id: String,
    action: &str,
    tip: &str,
    enabled: bool,
    on: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let mut button = PushButton::new(ElementId::Name(SharedString::from(format!("{id}:button"))), "")
        .min_width(0.0)
        .disabled(!enabled)
        .on_click(on);
    if let Some(glyph) = label_glyph(action) {
        button = button.icon(glyph);
    }
    let tip = SharedString::from(tip.to_string());
    div()
        .id(SharedString::from(id.clone()))
        .flex_none()
        .w(px(30.0))
        .debug_selector(sel(id))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .child(button)
        .into_any_element()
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

/// A choice field (*uid*, *f*) as lace's `QComboBox`: a button face with a
/// drop-down chevron. It holds no state of its own: each render shows the
/// field's value, so a pick never goes stale.
fn combo_box(emit: &Emitter, id: String, uid: &str, f: &Field, items: &[(String, Option<J>)]) -> ComboBox {
    let current = f.value.as_i64().filter(|i| *i >= 0).map(|i| i as usize);
    let (emit, u, field) = (emit.clone(), uid.to_string(), f.clone());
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

/// A bool field (*uid*, *f*) as lace's `QCheckBox`.
fn check_box(emit: &Emitter, id: String, uid: &str, f: &Field, text: &str) -> CheckBox {
    let (emit, u, field) = (emit.clone(), uid.to_string(), f.clone());
    let check = CheckBox::new(SharedString::from(id));
    let check = if text.is_empty() { check } else { check.label(text.to_string()) };
    check.checked(f.value.as_bool().unwrap_or(false)).disabled(!f.enabled).on_change(move |v, _, cx| {
        let on = v == CheckState::Checked;
        emit.emit(InspectorCommand::SetParam { uid: u.clone(), field: field.clone(), value: json!(on) }, cx);
    })
}

/// An action field's push button, labelled with its caption, pressing node
/// *uid*'s action.
fn press_button(ctx: &InspectorCtx<'_>, id: String, uid: &str, f: &Field, cx: &mut App) -> PushButton {
    let (emit, uid, name) =
        (ctx.emit.clone(), uid.to_string(), f.name.clone().unwrap_or_else(|| f.kind.clone()));
    push_button(ctx.theme, id, &f.caption_text(), f.enabled, cx).on_click(move |_, cx| {
        emit.emit(InspectorCommand::Press { uid: uid.clone(), name: name.clone() }, cx);
    })
}

/// A plot display: each series a line, as Qt's plot widget draws them
/// ([`plot_series`]), scaled so all points fill the box, coloured by the
/// theme's chart colours, with the x and y ranges in the corners.
fn plot_box(id: String, f: &Field, height: Pixels, cx: &App) -> AnyElement {
    let series = plot_series(&f.value);
    let t = cx.theme();
    let colors = [t.chart_1, t.chart_2, t.chart_3, t.chart_4, t.chart_5];
    let (frame, muted) = (t.border, t.muted_foreground);
    let ext = plot_extent(&series);
    let shown = series.clone();
    let painter = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let Some((x0, x1, y0, y1)) = ext else { return };
            let pad = 6.0_f32;
            let (w, h) =
                (f32::from(bounds.size.width) - 2.0 * pad, f32::from(bounds.size.height) - 2.0 * pad);
            let at = |x: f64, y: f64| {
                let fx = if x1 > x0 { ((x - x0) / (x1 - x0)) as f32 } else { 0.5 };
                let fy = if y1 > y0 { ((y - y0) / (y1 - y0)) as f32 } else { 0.5 };
                point(bounds.origin.x + px(pad + fx * w), bounds.origin.y + px(pad + (1.0 - fy) * h))
            };
            for (i, (xs, ys)) in shown.iter().enumerate() {
                let mut b = round_stroke(1.5);
                let (mut started, mut drawn) = (false, false);
                for (&x, &y) in xs.iter().zip(ys) {
                    if !(x.is_finite() && y.is_finite()) {
                        started = false;
                        continue;
                    }
                    if started {
                        b.line_to(at(x, y));
                        drawn = true;
                    } else {
                        b.move_to(at(x, y));
                        started = true;
                    }
                }
                if drawn && let Ok(path) = b.build() {
                    window.paint_path(path, colors[i % colors.len()]);
                }
            }
        },
    )
    .size_full();
    let label = |s: String| div().absolute().text_xs().text_color(muted).child(SharedString::from(s));
    let mut plot = div()
        .relative()
        .w_full()
        .h(height)
        .border_1()
        .border_color(frame)
        .rounded_sm()
        .debug_selector(sel(id))
        .child(painter);
    match ext {
        Some((x0, x1, y0, y1)) => {
            plot = plot
                .child(label(short_num(y1)).top_0().left_1())
                .child(label(short_num(y0)).bottom_0().left_1())
                .child(label(format!("{} \u{2026} {}", short_num(x0), short_num(x1))).bottom_0().right_1());
        }
        None => plot = plot.child(label("(no data)".into()).top_0().left_1()),
    }
    plot.into_any_element()
}

/// A path field's browse button: the system's file dialog (an existing file
/// or folder, or a file to save), and the chosen path as the value. GPUI's
/// dialogs take no filters, so a path's `filters` apply in Qt only.
fn browse_path(emit: Emitter, uid: String, f: Field, cx: &mut App) {
    let Widget::Path { mode, .. } = &f.widget else { return };
    let current = std::path::PathBuf::from(input_text(&f));
    let chosen: gpui_kit::Task<Option<std::path::PathBuf>> = if mode == "save_file" {
        let dir = current
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(std::path::Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        let suggested = current.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
        cx.background_spawn(async move { rx.await.ok().and_then(Result::ok).flatten() })
    } else {
        let rx = cx.prompt_for_paths(path_prompt(mode == "folder"));
        cx.background_spawn(async move {
            rx.await.ok().and_then(Result::ok).flatten().and_then(|p| p.into_iter().next())
        })
    };
    cx.spawn(async move |cx| {
        let Some(path) = chosen.await else { return };
        let path = path.to_string_lossy().into_owned();
        emit.emit_async(InspectorCommand::ChoosePath { uid, field: f, path }, cx);
    })
    .detach();
}

/// A `list`'s browse button: the system's dialog for a file or a *folder*,
/// then [`InspectorCommand::ListAddPath`] with the choice.
fn browse_list(emit: Emitter, slot: Slot, folder: bool, cx: &mut App) {
    let rx = cx.prompt_for_paths(path_prompt(folder));
    cx.spawn(async move |cx| {
        let chosen = rx.await.ok().and_then(Result::ok).flatten().and_then(|p| p.into_iter().next());
        let Some(path) = chosen else { return };
        let path = path.to_string_lossy().replace('\\', "/");
        emit.emit_async(InspectorCommand::ListAddPath { slot, path }, cx);
    })
    .detach();
}

/// The system dialog's options for one existing file, or one *folder*.
fn path_prompt(folder: bool) -> gpui_kit::PathPromptOptions {
    gpui_kit::PathPromptOptions {
        files: !folder,
        directories: folder,
        multiple: false,
        prompt: Some(if folder { "Select Folder" } else { "Select File" }.into()),
    }
}

/// An extension control's context: field *f* of node *uid* at *place*, its
/// node's displays and scope, the kind's default, and the window's host.
fn field_ctx(
    ctx: &InspectorCtx<'_>,
    uid: &str,
    f: &Field,
    place: &str,
    zoom: f32,
) -> weave_gpui_ext::FieldCtx {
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
        notes.push(
            div().text_color(cx.theme().danger).child(SharedString::from(e.clone())).into_any_element(),
        );
        if node.waiting {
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

    /// The path of the row selected in permission tree (*uid*, *name*) on
    /// the node, if any (what its menu's level entries act on).
    pub fn selected_path(&self, uid: &str, name: &str, cx: &App) -> Option<String> {
        let slot = self.item_views.get(&FieldKey::node(uid, name))?;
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
        match command {
            C::ChoosePath { uid, field, path } => choose_path(uid, field, path),
            C::ListEdit { slot, op } => self.list_edit(canvas, &FieldKey::from(&slot), op, emit, cx),
            C::ListAddPath { slot, path } => self.list_add_path(canvas, &FieldKey::from(&slot), &path),
            C::ItemValue { slot, value } => self.commit_item_value(canvas, &FieldKey::from(&slot), value),
            C::ItemsTicked { slot, model } => {
                let key = FieldKey::from(&slot);
                let value = self.ticked_value(&key, &model, cx);
                value.map_or_else(Vec::new, |v| self.commit_item_value(canvas, &key, v))
            }
            C::ItemCurrent { slot, row } => {
                let key = FieldKey::from(&slot);
                let value = self.item_views.get(&key).and_then(|s| s.values.get(row).cloned());
                value.map_or_else(Vec::new, |v| self.commit_item_value(canvas, &key, v))
            }
            C::TreeChanged { slot, model } => {
                self.tree_changed(canvas, &FieldKey::from(&slot), &model, cx);
                Vec::new()
            }
            C::PermissionClicked { slot, row, model } => {
                self.permission_clicked(canvas, &FieldKey::from(&slot), row, &model, cx)
            }
            C::FetchRows { slot, model, first, count } => {
                // A failed read leaves the rows asked for: drawn empty, not
                // asked again every frame.
                if let Ok(w) = table_window(canvas, &slot.0, &slot.1, first, Some(count)) {
                    let rows = table_cells(&w);
                    model.update(cx, |m, cx| {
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
    fn list_edit(
        &mut self,
        canvas: &CanvasView<SharedClient>,
        slot: &FieldKey,
        op: ListOp,
        emit: &Emitter,
        cx: &mut App,
    ) -> Vec<InspectorCommand> {
        if op == ListOp::Browse {
            if let Some(Widget::List { browse, .. }) = self.item_views.get(slot).map(|s| s.widget.clone()) {
                browse_list(emit.clone(), slot_of(slot), browse == "folder", cx);
            }
            return Vec::new();
        }
        let Some(f) = form_field(canvas, &slot.uid, &slot.field) else { return Vec::new() };
        let Some(s) = self.item_views.get_mut(slot) else { return Vec::new() };
        let current = s.view.read(cx).current();
        let entry = s.entry.as_ref().map(|e| e.read(cx).value().to_string());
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
    fn tree_changed(
        &mut self,
        canvas: &CanvasView<SharedClient>,
        s: &FieldKey,
        model: &Entity<ItemModel>,
        cx: &mut App,
    ) {
        let Some(held) = self.item_views.get(s) else { return };
        let opened: Vec<(NodeId, String)> = {
            let m = model.read(cx);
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
        let key = (s.uid.clone(), s.field.clone());
        let saved = self.tree_open.get(&key).cloned().unwrap_or_default();
        for (id, path) in opened {
            // A folder that cannot be listed shows empty, and is not asked
            // again.
            let entries = list_folder(canvas, &s.uid, &s.field, &path);
            let Some(held) = self.item_views.get_mut(s) else { return };
            let Widget::PermissionTree { scope } = &held.widget else { return };
            let (ceiling, shown, live) = (scope.ceiling.clone(), held.shown.clone(), held.live);
            let values = &mut held.values;
            model.update(cx, |m, cx| {
                fill_folder(m, values, id, entries);
                // Its folders another place has open, open here too.
                open_saved(canvas, &s.uid, &s.field, m, values, id, &saved);
                paint_permissions(m, values, &shown, ceiling.as_ref(), live);
                cx.notify();
            });
        }
        // What is open here now, for every other place to open too.
        let Some(held) = self.item_views.get(s) else { return };
        let open = open_folders(model.read(cx), &held.values, &saved);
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
            other.update(cx, |m, cx| {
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
        canvas: &CanvasView<SharedClient>,
        s: &FieldKey,
        row: NodeId,
        model: &Entity<ItemModel>,
        cx: &mut App,
    ) -> Vec<InspectorCommand> {
        let Some(held) = self.item_views.get(s) else { return Vec::new() };
        let Some(J::String(path)) = held.values.get(row).cloned() else { return Vec::new() };
        let Widget::PermissionTree { scope } = &held.widget else { return Vec::new() };
        let ceiling = scope.ceiling.clone();
        let modes = permissions::click(&permissions::modes_of(&held.shown), ceiling.as_ref(), &path);
        let value = permissions::entries_of(&modes);
        let values = held.values.clone();
        model.update(cx, |m, cx| {
            paint_permissions(m, &values, &value, ceiling.as_ref(), true);
            cx.notify();
        });
        self.commit_item_value(canvas, s, value)
    }

    // ── Item views ────────────────────────────────────────────────────

    /// A tree or a table, in `lace_widgets`' item view: a `tree` field's
    /// pick or ticks, a `table` field's cells (edited in place), a table
    /// display's rows. `height` fixes the box.
    #[allow(clippy::too_many_arguments)]
    fn item_box(
        &mut self,
        ctx: &mut InspectorCtx<'_>,
        id: String,
        uid: &str,
        f: &Field,
        place: &str,
        height: Pixels,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let view = self.item_view_for(ctx, uid, f, place, cx);
        div()
            .w_full()
            .min_w_0()
            .h(height)
            .overflow_hidden()
            .debug_selector(sel(id))
            .child(view)
            .into_any_element()
    }

    /// The item view of field (*uid*, *f*) at *place*: built from the
    /// field's value, and built again when the value changes other than by
    /// an edit in the view itself.
    fn item_view_for(
        &mut self,
        ctx: &mut InspectorCtx<'_>,
        uid: &str,
        f: &Field,
        place: &str,
        cx: &mut Context<WeaveWindow>,
    ) -> Entity<ItemView> {
        let slot = FieldKey::at(uid, f.name.as_deref().unwrap_or_default(), place);
        if let Some(view) = self.reused_item_view(ctx.canvas, &slot, uid, f, cx) {
            return view;
        }
        ensure_lace(ctx.theme, cx);
        let live = f.name.is_some() && f.enabled;
        let mut values = Vec::new();
        let old = self.item_views.remove(&slot);
        let (entry, follow) = match &old {
            Some(o) => (o.entry.clone(), o.follow.or_else(|| o.view.read(cx).current())),
            None => (None, None),
        };
        let clear_entry = old.as_ref().is_some_and(|o| o.clear_entry);
        let (model, mode, current) = self.build_item_model(ctx.canvas, uid, f, live, follow, &mut values);
        let (model, view) = new_item_view(model, mode, current, cx);
        self.watch_item_view(&ctx.emit, &slot, f, live, &model, &view, cx);
        let slot_state = ItemSlot {
            shown: f.value.clone(),
            widget: f.widget.clone(),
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

    /// The view *slot* already holds, when it still shows *f*'s value; or,
    /// for a new array in a table display that showed one, the same view,
    /// which keeps its scroll and reads the rows it draws again.
    fn reused_item_view(
        &mut self,
        canvas: &CanvasView<SharedClient>,
        slot: &FieldKey,
        uid: &str,
        f: &Field,
        cx: &mut App,
    ) -> Option<Entity<ItemView>> {
        if let Some(s) = self.item_views.get(slot).filter(|s| s.shown == f.value && s.widget == f.widget) {
            return Some(s.view.clone());
        }
        let model = self
            .item_views
            .get(slot)
            .filter(|s| f.value.get("$table").is_some() && s.widget == f.widget && s.model.read(cx).is_lazy())
            .map(|s| s.model.clone())?;
        let (headers, rows) = table_head(canvas, uid, f);
        model.update(cx, |m, cx| {
            m.set_headers(headers);
            m.reset_rows(rows);
            cx.notify();
        });
        let s = self.item_views.get_mut(slot).expect("held above");
        s.shown = f.value.clone();
        Some(s.view.clone())
    }

    /// The model field *f*'s widget shows, its mode, and the row current
    /// in it; *values* gets each row's value.
    fn build_item_model(
        &self,
        canvas: &CanvasView<SharedClient>,
        uid: &str,
        f: &Field,
        live: bool,
        follow: Option<usize>,
        values: &mut Vec<J>,
    ) -> (ItemModel, Mode, Option<usize>) {
        match &f.widget {
            Widget::Tree { items, checkable } => tree_model(items, *checkable, &f.value, values),
            Widget::Table { columns, editable } => {
                (table_model(&f.value, columns, *editable && live), Mode::Table, None)
            }
            // An array, described by its size: a lazy table, its rows read
            // with `node.table` as the view draws them.
            Widget::Display { format: DisplayFormat::Table { .. }, .. }
                if f.value.get("$table").is_some() =>
            {
                let (headers, rows) = table_head(canvas, uid, f);
                (ItemModel::lazy_table(headers, rows), Mode::Table, None)
            }
            Widget::Display { format: DisplayFormat::Table { columns }, .. } => {
                (table_model(&f.value, columns, false), Mode::Table, None)
            }
            Widget::List { editable, .. } => {
                let items = list_items(&f.value);
                let mut m = ItemModel::list(items.iter().map(|s| ItemValue::from(s.as_str())));
                for id in 0..items.len() {
                    m.set_editable(id, *editable && live);
                }
                (m, Mode::List, follow.filter(|&i| i < items.len()))
            }
            Widget::PermissionTree { scope } => {
                (self.permission_model(canvas, uid, f, scope, live, values), Mode::Tree, None)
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
        canvas: &CanvasView<SharedClient>,
        uid: &str,
        f: &Field,
        scope: &permissions::Scope,
        live: bool,
        values: &mut Vec<J>,
    ) -> ItemModel {
        let mut m = ItemModel::new([""]);
        m.auto_tristate = false;
        let field = f.name.clone().unwrap_or_default();
        // Open as another place shows it; at first, its roots.
        let open = self.tree_open.get(&(uid.to_string(), field.clone())).cloned().unwrap_or_default();
        for root in &scope.roots {
            let label =
                root.trim_end_matches('/').rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(root);
            let id = m.add_row(None, vec![ItemValue::from(label)]);
            m.set_editable(id, false);
            put_value(values, id, J::String(root.clone()));
            let entries = list_folder(canvas, uid, &field, root);
            fill_folder(&mut m, values, id, entries);
            if open.is_open(root, true) {
                m.set_expanded(id, true);
                open_saved(canvas, uid, &field, &mut m, values, id, &open);
            }
        }
        paint_permissions(&mut m, values, &f.value, scope.ceiling.as_ref(), live);
        m
    }

    /// Commit what is edited in the item view at *slot*, and read a lazy
    /// table's rows as it draws them: each reported back as an
    /// [`InspectorCommand`].
    #[allow(clippy::too_many_arguments)]
    fn watch_item_view(
        &mut self,
        emit: &Emitter,
        slot: &FieldKey,
        f: &Field,
        live: bool,
        model: &Entity<ItemModel>,
        view: &Entity<ItemView>,
        cx: &mut App,
    ) {
        let key = slot_of(slot);
        let is_permissions = matches!(f.widget, Widget::PermissionTree { .. });
        if is_permissions {
            self.watch_permission_tree(emit, &key, model, live, cx);
        }
        if live && !is_permissions {
            self.watch_item_edits(emit, &key, f, model, view, cx);
        }
        if model.read(cx).is_lazy() {
            let (emit, key) = (emit.clone(), key.clone());
            let sub = cx.subscribe(model, move |model, ev: &ModelEvent, cx| {
                let ModelEvent::FetchRows { first, count } = *ev else { return };
                emit.emit(InspectorCommand::FetchRows { slot: key.clone(), model, first, count }, cx);
            });
            self.subscriptions.push(sub);
        }
    }

    /// Report the item view's edits, ticks and (a plain tree's) current row
    /// as the field's value.
    fn watch_item_edits(
        &mut self,
        emit: &Emitter,
        key: &Slot,
        f: &Field,
        model: &Entity<ItemModel>,
        view: &Entity<ItemView>,
        cx: &mut App,
    ) {
        let is_list = matches!(f.widget, Widget::List { .. });
        let (em, k) = (emit.clone(), key.clone());
        let sub = cx.subscribe(model, move |model, ev: &ModelEvent, cx| {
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
            let (em, k) = (emit.clone(), key.clone());
            let sub = cx.subscribe(view, move |_view, ev: &ViewEvent, cx| {
                let ViewEvent::CurrentChanged(Some(row)) = ev else { return };
                em.emit(InspectorCommand::ItemCurrent { slot: k.clone(), row: *row }, cx);
            });
            self.subscriptions.push(sub);
        }
    }

    /// A permission tree's two listeners: a folder opened or closed (listed
    /// and matched elsewhere, [`Self::tree_changed`]), and, when *live*, a
    /// click on a box ([`Self::permission_clicked`]).
    fn watch_permission_tree(
        &mut self,
        emit: &Emitter,
        key: &Slot,
        model: &Entity<ItemModel>,
        live: bool,
        cx: &mut App,
    ) {
        let (em, k) = (emit.clone(), key.clone());
        let sub = cx.observe(model, move |model, cx| {
            em.emit(InspectorCommand::TreeChanged { slot: k.clone(), model }, cx);
        });
        self.subscriptions.push(sub);
        if !live {
            return;
        }
        let (em, k) = (emit.clone(), key.clone());
        let sub = cx.subscribe(model, move |model, ev: &ModelEvent, cx| {
            let ModelEvent::Checked { node, .. } = ev else { return };
            em.emit(InspectorCommand::PermissionClicked { slot: k.clone(), row: *node, model }, cx);
        });
        self.subscriptions.push(sub);
    }

    /// A `list` field: its items in an item view (edited in place), and
    /// when editable a field to add one plus buttons to remove the current
    /// item and move it up or down. `height` fixes the box.
    #[allow(clippy::too_many_arguments)]
    fn list_box(
        &mut self,
        ctx: &mut InspectorCtx<'_>,
        id: String,
        uid: &str,
        f: &Field,
        place: &str,
        height: Pixels,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let view = self.item_view_for(ctx, uid, f, place, cx);
        let slot = FieldKey::at(uid, f.name.as_deref().unwrap_or_default(), place);
        let mut col = div().w_full().h(height).flex().flex_col().gap_1().debug_selector(sel(id.clone()));
        col = col.child(div().flex_1().min_h_0().debug_selector(sel(format!("{id}:items"))).child(view));
        let Some(entry) = self.list_entry_for(&ctx.emit, &slot, window, cx) else {
            return col.into_any_element();
        };
        let key = slot_of(&slot);
        let button = |name: &str, label: &str, op: ListOp| {
            let (emit, slot) = (ctx.emit.clone(), key.clone());
            stepper(format!("{id}:{name}"), label, move |cx| {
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
            .child(button("up", "\u{2191}", ListOp::Move(-1)))
            .child(button("down", "\u{2193}", ListOp::Move(1)));
        let row = match &f.widget {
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

    /// A number field (*uid*, *f*) as lace's `QSpinBox`: typed into through
    /// the field's own text box (`input_for`, which the field menu edits),
    /// and stepped by its up/down buttons, the wheel and the arrow keys. It
    /// keeps the field's range, step, decimals and suffix; an Int has no
    /// decimals.
    fn spin_box(
        ctx: &mut InspectorCtx<'_>,
        id: String,
        uid: &str,
        f: &Field,
        place: &str,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let (min, max, step, decimals, suffix, is_int) = match &f.widget {
            Widget::Float { decimals, minimum, maximum, step, suffix } => {
                (*minimum, *maximum, *step, *decimals as usize, suffix.clone(), false)
            }
            Widget::Int { minimum, maximum, step, suffix } => {
                (*minimum as f64, *maximum as f64, *step as f64, 0, suffix.clone(), true)
            }
            _ => return div().into_any_element(),
        };
        let state = ctx.edits.input_for(uid, f, place, window, cx);
        let (emit, u, field) = (ctx.emit.clone(), uid.to_string(), f.clone());
        let spin = SpinBox::new(SharedString::from(id), f.value.as_f64().unwrap_or(0.0));
        // In a node it fills a row sized in rems, so it zooms with the node.
        let spin = if place == "node" { spin.fill() } else { spin };
        spin.input(&state)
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
    fn path_field(
        ctx: &mut InspectorCtx<'_>,
        id: &str,
        uid: &str,
        f: &Field,
        place: &str,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let state = ctx.edits.input_for(uid, f, place, window, cx);
        let (mode, history, recent) = match &f.widget {
            Widget::Path { mode, history, recent, .. } => (mode.as_str(), *history, recent.clone()),
            _ => ("file", 0, Vec::new()),
        };
        let field = if history > 0 {
            let current = input_text(f);
            let selected = recent.iter().position(|p| *p == current);
            let (emit, u, fc) = (ctx.emit.clone(), uid.to_string(), f.clone());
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
        let (emit, u, fc) = (ctx.emit.clone(), uid.to_string(), f.clone());
        let browse = icon_button(format!("{id}:browse"), action, tip, f.enabled, move |_, cx| {
            browse_path(emit.clone(), u.clone(), fc.clone(), cx);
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

    /// Field *f* of node *uid*'s row in panel *place*: its caption, then the
    /// kit widget its control asks for (an extension's own, an editor, a
    /// tall box, or a plain control). None for a hidden field.
    #[allow(clippy::too_many_arguments)]
    fn field_row(
        &mut self,
        ctx: &mut InspectorCtx<'_>,
        uid: &str,
        f: &Field,
        prefix: &str,
        place: &str,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> Option<AnyElement> {
        if !f.visible {
            return None;
        }
        // Qt's `QFormLayout` rows: each at least a control high, so a spin
        // box's row is as far from the next as a label's or a radio's.
        let control = px(cx.global::<lace_widgets::LaceStyle>().control_height);
        // As wide as the panel and no wider, so a wide table scrolls in it.
        let mut row = div()
            .flex()
            .w_full()
            .min_w_0()
            .gap_2()
            .items_center()
            .when(!matches!(f.widget, Widget::Separator), |d| d.min_h(control))
            .debug_selector(sel(panel_field_id(f, prefix)));
        if let Some(caption) = &f.caption {
            row = row.child(div().min_w(px(80.0)).child(SharedString::from(caption.clone())));
        }
        let row = match ctx.extensions.control_arc(&f.kind) {
            Some(renderer) => {
                let built = renderer.build(&field_ctx(ctx, uid, f, place, 1.0), window, cx);
                let row = if renderer.row_size(f) == RowSize::Tall { row.items_start() } else { row };
                row.child(div().flex_1().min_w_0().child(built))
            }
            None if panel_editor(f) => Self::panel_editor_row(ctx, row, uid, f, prefix, place, window, cx),
            None if panel_tall(f) => self.panel_tall_row(ctx, row, uid, f, prefix, place, window, cx),
            None => Self::panel_plain_row(ctx, row, uid, f, prefix, control, cx),
        };
        Some(row.into_any_element())
    }

    /// An editable number, text or path field in a panel: a spin box, a
    /// multi-line box, a line edit or a path picker.
    #[allow(clippy::too_many_arguments)]
    fn panel_editor_row(
        ctx: &mut InspectorCtx<'_>,
        row: gpui_kit::Div,
        uid: &str,
        f: &Field,
        prefix: &str,
        place: &str,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> gpui_kit::Div {
        let id = panel_field_id(f, prefix);
        match &f.widget {
            Widget::Float { .. } | Widget::Int { .. } => {
                let spin = Self::spin_box(ctx, format!("{id}:spin"), uid, f, place, window, cx);
                row.child(div().w(px(120.0)).debug_selector(sel(format!("{id}:input"))).child(spin))
            }
            Widget::Text { multiline: true, .. } => {
                let area =
                    ctx.edits.text_area_box(format!("{id}:input"), uid, f, place, px(110.0), window, cx);
                row.items_start().child(div().flex_1().min_w_0().child(area))
            }
            Widget::Path { .. } => row.child(Self::path_field(ctx, &id, uid, f, place, window, cx)),
            _ => {
                let state = ctx.edits.input_for(uid, f, place, window, cx);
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
    #[allow(clippy::too_many_arguments)]
    fn panel_tall_row(
        &mut self,
        ctx: &mut InspectorCtx<'_>,
        row: gpui_kit::Div,
        uid: &str,
        f: &Field,
        prefix: &str,
        place: &str,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> gpui_kit::Div {
        let id = panel_field_id(f, prefix);
        let body = match &f.widget {
            Widget::Markdown | Widget::Display { format: DisplayFormat::Markdown, .. } => {
                ctx.edits.markdown_box(format!("{id}:markdown"), uid, f, place, None, cx)
            }
            Widget::Code { .. }
            | Widget::Display { format: DisplayFormat::Code { .. } | DisplayFormat::Diff, .. } => {
                ctx.edits.code_box(format!("{id}:code"), uid, f, place, px(150.0), window, cx)
            }
            Widget::Display { format: DisplayFormat::Plot, .. } => {
                plot_box(format!("{id}:plot"), f, px(180.0), cx)
            }
            Widget::List { .. } => {
                self.list_box(ctx, format!("{id}:list"), uid, f, place, px(180.0), window, cx)
            }
            _ => self.item_box(ctx, format!("{id}:items"), uid, f, place, px(180.0), cx),
        };
        row.items_start().child(div().flex_1().min_w_0().child(body))
    }

    /// The other fields in a panel: a check box, a drop-down, a button, a
    /// progress bar, a read-only value, a heading or separator, or a control
    /// nothing here draws.
    fn panel_plain_row(
        ctx: &mut InspectorCtx<'_>,
        row: gpui_kit::Div,
        uid: &str,
        f: &Field,
        prefix: &str,
        control: Pixels,
        cx: &mut Context<WeaveWindow>,
    ) -> gpui_kit::Div {
        let id = panel_field_id(f, prefix);
        match &f.widget {
            Widget::Bool { text } => {
                let check = check_box(&ctx.emit, format!("{id}:toggle"), uid, f, text);
                row.child(div().debug_selector(sel(format!("{id}:toggle"))).child(check))
            }
            // A drop-down, as on the node (Qt's `QComboBox` in both).
            Widget::Choice { items } => {
                let combo = combo_box(&ctx.emit, format!("{id}:combo"), uid, f, items).fill();
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(control)
                        .debug_selector(sel(format!("{id}:select")))
                        .child(combo),
                )
            }
            Widget::Action { .. } => {
                let button = press_button(ctx, format!("{id}:press"), uid, f, cx);
                row.child(div().debug_selector(sel(format!("{id}:press"))).child(button))
            }
            Widget::Progress => {
                let pct = f.value.as_f64().unwrap_or(0.0) / weave_view::form::PROGRESS_STEPS as f64 * 100.0;
                row.child(
                    div()
                        .w(px(160.0))
                        .debug_selector(sel(format!("{id}:progress")))
                        .child(ProgressBar::new(pct).disabled(!f.enabled)),
                )
                .child(SharedString::from(format!("{pct:.0}%")))
            }
            Widget::Heading { text } => row
                .child(div().font_weight(gpui_kit::FontWeight::BOLD).child(SharedString::from(text.clone()))),
            Widget::Separator => row.w_full().child(Separator::horizontal()),
            Widget::Dynamic => row.child("(dynamic controls)"),
            Widget::Opaque { class } => {
                let fb = ctx.extensions.resolve_control_or_fallback(opaque_label(f, class), &f.value);
                row.child(div().flex_1().min_w_0().child(fb.build_element(cx.theme().muted_foreground, &id)))
            }
            // A read-only value: its text.
            _ => row.child(SharedString::from(input_text(f))),
        }
    }

    /// The rows of node *uid*'s form in panel *key*, under *prefix*, each
    /// greyed out while a wire feeds the input it backs.
    fn form_rows(
        &mut self,
        ctx: &mut InspectorCtx<'_>,
        uid: &str,
        prefix: &str,
        key: &str,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let canvas = ctx.canvas;
        let mut rows = div().flex().flex_col().w_full().min_w_0().gap_1();
        for mut f in canvas.form(uid).map(|f| f.fields).unwrap_or_default() {
            if let Some(name) = f.name.as_deref() {
                f.enabled &= !field_wired(canvas, uid, name);
            }
            if let Some(row) = self.field_row(ctx, uid, &f, prefix, key, window, cx) {
                rows = rows.child(row);
            }
        }
        panel_accented(ctx, uid, rows)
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
        let shown = target.clone().filter(|_| group.is_none());
        let mut body = div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .debug_selector(sel(if first { "inspector".into() } else { format!("panel:{key}") }))
            .child(title_row(ctx, &panel.kind, key, &prefix, target.as_deref(), group.as_ref()))
            .children(state_badge(ctx, &prefix, target.as_deref(), group.as_ref(), cx));
        if let Some(g) = &group {
            body = body.child(self.inspector_group(ctx, g, &prefix, key, window, cx));
        }
        if let Some(uid) = &shown {
            body = body
                .children(node_notes(ctx, uid, cx))
                .children(self.node_body(ctx, uid, &prefix, key, window, cx));
        }
        // Inputs of nodes no longer shown here are dropped.
        let kept: Vec<String> =
            group.as_ref().map_or_else(|| shown.iter().cloned().collect(), |g| g.members.clone());
        drop_unshown(ctx.edits, &mut self.item_views, key, &kept);
        body.into_any_element()
    }

    /// What node *uid* shows in panel *key*: its form's rows (a control
    /// high, closer than the panel's other parts), unless an extension's
    /// body takes its whole place, then that body.
    fn node_body(
        &mut self,
        ctx: &mut InspectorCtx<'_>,
        uid: &str,
        prefix: &str,
        key: &str,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> Vec<AnyElement> {
        let body_ext = ctx
            .canvas
            .graph
            .nodes
            .get(uid)
            .and_then(|n| ctx.extensions.body_arc(&n.kind).map(|b| (n.clone(), b)));
        let full_body =
            body_ext.as_ref().is_some_and(|(_, b)| b.placement() == weave_gpui_ext::BodyPlacement::Full);
        let mut parts = Vec::new();
        if !full_body {
            parts.push(self.form_rows(ctx, uid, prefix, key, window, cx));
        }
        if let Some((node, renderer)) = body_ext {
            let place = weave_gpui_ext::BodyPlace::Panel { key: key.to_string() };
            let built =
                renderer.build(&weave_gpui_ext::BodyCtx::new(node, place, ctx.host.clone()), window, cx);
            // Its width is the panel's, never its own: a wide view scrolls
            // inside the panel rather than widening it.
            parts.push(
                div()
                    .w_full()
                    .min_w_0()
                    .debug_selector(sel(format!("{prefix}node-body")))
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
        ctx: &mut InspectorCtx<'_>,
        g: &weave_view::GroupBox,
        prefix: &str,
        key: &str,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let id = format!("{prefix}group:{}", g.uid);
        let layout = g.spec.layout.clone();
        let props = InspectorSplitProps { id: &id, g, prefix, key };
        let inner = self.inspector_split(ctx, &layout, &[], props, window, cx);
        div().flex_1().min_h_0().w_full().debug_selector(sel(id.clone())).child(inner).into_any_element()
    }

    /// One split (or pane) of [`inspector_group`](Self::inspector_group) at *path*.
    fn inspector_split(
        &mut self,
        ctx: &mut InspectorCtx<'_>,
        split: &weave_view::group::Split,
        path: &[usize],
        props: InspectorSplitProps<'_>,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        use weave_view::group::Split;
        match split {
            Split::Leaf(member) => self.inspector_member_pane(ctx, member, props, window, cx),
            Split::Split { horizontal, sizes, children } => {
                let shape = SplitShape { horizontal: *horizontal, sizes, children, path };
                self.inspector_splitter(ctx, shape, props, window, cx)
            }
        }
    }

    /// A member's pane: its title over its form.
    fn inspector_member_pane(
        &mut self,
        ctx: &mut InspectorCtx<'_>,
        member: &str,
        props: InspectorSplitProps<'_>,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let InspectorSplitProps { id, prefix, key, .. } = props;
        let title =
            ctx.canvas.graph.nodes.get(member).map_or_else(|| member.to_string(), |n| n.title.clone());
        let rows = self.form_rows(ctx, member, &format!("{prefix}{member}/"), key, window, cx);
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
                    .text_color(cx.theme().muted_foreground)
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
        ctx: &mut InspectorCtx<'_>,
        shape: SplitShape<'_>,
        props: InspectorSplitProps<'_>,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        use weave_view::group::{GUTTER, natural};
        let SplitShape { horizontal, sizes, children, path } = shape;
        // A pane's least size: its form, under a caption row.
        let least: HashMap<String, (f64, f64)> = props
            .g
            .members
            .iter()
            .filter_map(|u| {
                ctx.canvas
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
            let pane = self.inspector_split(ctx, c, &p, props, window, cx);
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
        if !f.visible {
            return None;
        }
        ensure_lace(ctx.theme, cx);
        // A field that backs an input greys out while a wire feeds it.
        let wired = f.name.as_deref().is_some_and(|name| field_wired(ctx.canvas, uid, name));
        let mut f = f.clone();
        f.enabled &= !wired;
        let f = &f;
        let ext_renderer = ctx.extensions.control_arc(&f.kind);
        let fr = node_field_row(ctx, uid, f, g, ext_renderer.as_deref());
        let el = if let Some(renderer) = ext_renderer {
            let built = renderer.build(&field_ctx(ctx, uid, f, "node", fr.z), window, cx);
            // A custom control is never centred in its row, and never spills
            // past it: the row starts at its top and clips what would hang out.
            with_caption(fr.row.items_start().overflow_hidden(), f, fr.column)
                .child(div().flex_1().h_full().min_w_0().overflow_hidden().child(built))
                .into_any_element()
        } else {
            let editable = f.name.is_some() && f.enabled;
            match &f.widget {
                Widget::Float { .. } | Widget::Int { .. } | Widget::Text { .. } | Widget::Path { .. }
                    if editable =>
                {
                    Self::node_field_editor(ctx, uid, f, fr, window, cx)
                }
                _ if panel_tall(f) => self.node_field_tall(ctx, uid, f, fr, window, cx),
                _ => node_field_plain(ctx, uid, f, fr, cx),
            }
        };
        Some(el)
    }

    /// An editable number, text or path field.
    fn node_field_editor(
        ctx: &mut InspectorCtx<'_>,
        uid: &str,
        f: &Field,
        fr: FieldRow,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let FieldRow { id, row, column, tall, .. } = fr;
        let control = match &f.widget {
            Widget::Text { multiline: true, .. } => {
                let area = ctx.edits.text_area_box(format!("{id}:input"), uid, f, "node", tall, window, cx);
                return with_caption(row.items_start(), f, column)
                    .child(div().flex_1().min_w_0().child(area))
                    .into_any_element();
            }
            Widget::Path { .. } => {
                let path = Self::path_field(ctx, &id, uid, f, "node", window, cx);
                return with_caption(row, f, column).child(path).into_any_element();
            }
            Widget::Text { .. } => {
                let state = ctx.edits.input_for(uid, f, "node", window, cx);
                line_edit(format!("{id}:edit"), &state, f.enabled).fill().into_any_element()
            }
            _ => Self::spin_box(ctx, format!("{id}:spin"), uid, f, "node", window, cx),
        };
        with_caption(row, f, column).child(control_box(format!("{id}:input"), control)).into_any_element()
    }

    /// A tall field: markdown, code, a plot, a list, or an item view (tree,
    /// table or permissions), under its caption.
    fn node_field_tall(
        &mut self,
        ctx: &mut InspectorCtx<'_>,
        uid: &str,
        f: &Field,
        fr: FieldRow,
        window: &mut Window,
        cx: &mut Context<WeaveWindow>,
    ) -> AnyElement {
        let FieldRow { id, row, column, tall: h, .. } = fr;
        let body = match &f.widget {
            Widget::Markdown | Widget::Display { format: DisplayFormat::Markdown, .. } => {
                ctx.edits.markdown_box(format!("{id}:markdown"), uid, f, "node", Some(h), cx)
            }
            Widget::Code { .. }
            | Widget::Display { format: DisplayFormat::Code { .. } | DisplayFormat::Diff, .. } => {
                ctx.edits.code_box(format!("{id}:code"), uid, f, "node", h, window, cx)
            }
            Widget::Display { format: DisplayFormat::Plot, .. } => plot_box(format!("{id}:plot"), f, h, cx),
            Widget::List { .. } => self.list_box(ctx, format!("{id}:list"), uid, f, "node", h, window, cx),
            _ => self.item_box(ctx, format!("{id}:items"), uid, f, "node", h, cx),
        };
        with_caption(row.items_start(), f, column)
            .child(div().flex_1().min_w_0().child(body))
            .into_any_element()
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
fn table_head(canvas: &CanvasView<SharedClient>, uid: &str, f: &Field) -> (Vec<String>, usize) {
    let name = f.name.as_deref().unwrap_or_default();
    match table_window(canvas, uid, name, 0, Some(0)) {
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
    key: &str,
    prefix: &str,
    target: Option<&str>,
    group: Option<&weave_view::GroupBox>,
) -> AnyElement {
    let title = panel_title(ctx.canvas, target, group);
    let mut row = div().flex().items_center().gap_2().min_w_0().child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .when(target.is_some(), |d| d.font_weight(gpui_kit::FontWeight::BOLD))
            .debug_selector(sel(format!("{prefix}panel-title")))
            .child(SharedString::from(title)),
    );
    if let weave_view::panels::PanelKind::Inspector { pinned } = kind {
        // Qt's pin, as a lock: closed while it keeps what it shows.
        let (action, tip, enabled) = if pinned.is_some() {
            ("icon:lock", "Unlock: follow the selection", true)
        } else {
            ("icon:lock-open", "Lock to what is shown", target.is_some())
        };
        let (emit, k) = (ctx.emit.clone(), key.to_string());
        row = row.child(icon_button(format!("{prefix}pin"), action, tip, enabled, move |_, cx| {
            emit.emit(InspectorCommand::TogglePin(k.clone()), cx);
        }));
    }
    row.into_any_element()
}

/// V6's state badge under the title (`PanelHeader.set_state_text`): the
/// state's name, small and grey; a group's, its members' worst.
fn state_badge(
    ctx: &InspectorCtx<'_>,
    prefix: &str,
    target: Option<&str>,
    group: Option<&weave_view::GroupBox>,
    cx: &App,
) -> Option<AnyElement> {
    let state = match (group, target) {
        (Some(g), _) => ctx.canvas.group_state(&g.uid),
        (None, Some(u)) => ctx.canvas.graph.nodes.get(u).map(|n| n.state.clone()),
        _ => None,
    }?;
    Some(
        div()
            .mt(px(-6.0))
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .debug_selector(sel(format!("{prefix}panel-state")))
            .child(SharedString::from(state))
            .into_any_element(),
    )
}

/// Field *f*'s row in node *uid*: rows grow with the central font size; a
/// tall row also takes `extra`, its share of a sized node's room beyond its
/// form.
fn node_field_row(
    ctx: &InspectorCtx<'_>,
    uid: &str,
    f: &Field,
    g: RowGeometry,
    ext: Option<&dyn weave_gpui_ext::ControlRenderer>,
) -> FieldRow {
    let RowGeometry { zoom: z, extra, column } = g;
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
        None if row_sz == RowSize::Tall => TALL_ROW as f32,
        None => FIELD_ROW as f32,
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

/// The other node fields: a separator, choice, check box, button, progress
/// bar or heading, a read-only value, or a control nothing here draws.
fn node_field_plain(ctx: &InspectorCtx<'_>, uid: &str, f: &Field, fr: FieldRow, cx: &mut App) -> AnyElement {
    let FieldRow { id, row, column, z, fs, .. } = fr;
    let muted = hsla(mix_rgb(ctx.theme.body_text, ctx.theme.body_bg, 0.55, 255));
    match &f.widget {
        Widget::Separator => div()
            .h(px((SEPARATOR_ROW as f32) * fs * z))
            .w_full()
            .flex()
            .items_center()
            .child(Separator::horizontal())
            .into_any_element(),
        Widget::Choice { items } => {
            // It fills a row sized in rems, so it zooms with the node, as
            // the spin box does.
            let combo = combo_box(&ctx.emit, format!("{id}:combo"), uid, f, items).fill();
            with_caption(row, f, column).child(control_box(format!("{id}:select"), combo)).into_any_element()
        }
        Widget::Bool { text } => {
            let check = check_box(&ctx.emit, format!("{id}:toggle"), uid, f, text);
            with_caption(row, f, column)
                .child(div().debug_selector(sel(format!("{id}:toggle"))).child(check))
                .into_any_element()
        }
        Widget::Action { .. } => {
            let button = press_button(ctx, format!("{id}:press"), uid, f, cx).fill();
            row.child(control_box(format!("{id}:press"), button)).into_any_element()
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
        Widget::Heading { text } => {
            row.font_weight(FontWeight::BOLD).child(SharedString::from(text.clone())).into_any_element()
        }
        Widget::Dynamic => row.child("(dynamic controls)").into_any_element(),
        Widget::Opaque { class } => {
            let fb = ctx.extensions.resolve_control_or_fallback(opaque_label(f, class), &f.value);
            with_caption(row, f, column)
                .child(div().flex_1().min_w_0().child(fb.build_element(muted, &id)))
                .into_any_element()
        }
        // Read-only values (a disabled spin box, a display): the caption in
        // its column, the value muted in the field's.
        _ => with_caption(row, f, column)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(muted)
                    .child(SharedString::from(input_text(f))),
            )
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

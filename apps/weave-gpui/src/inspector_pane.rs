// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The inspector: the window's node panels, which draw the selected node's (or
//! the node they are pinned to) `Form` as GPUI Kit widgets -- text inputs with
//! steppers, checkboxes, drop-downs, buttons, progress bars, read-outs, path
//! pickers, Markdown, code and diff boxes, plots, trees and tables -- each edit
//! one `param.set`, and the layouts that put the panels back. The views a tree
//! or table field shows are kept here, with the folders open in them, so a
//! node's tree opens and closes as one wherever it shows.

use super::*;

/// The inspector's own state: the tree and table views it has built, and the
/// Manage Layouts dialog.
#[derive(Default)]
pub(crate) struct InspectorPane {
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
}

impl InspectorPane {
    /// Forget the views drawn for the session that has gone.
    pub(crate) fn forget(&mut self) {
        self.item_views.clear();
        self.tree_open.clear();
        self.layout_draft = None;
        self.layout_names.clear();
        self.layout_problem = None;
    }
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

/// The icon Qt's `SyncButton` shows for a button labelled *label*
/// (`SEMANTIC_MAP`), for a Lace button: drawn in the face's text colour
/// unless the map tints it (Save green, Stop red).
/// A caption as a node shows it: ending in a colon.
fn caption_text(c: &str) -> String {
    if c.ends_with(':') { c.to_string() } else { format!("{c}:") }
}

/// A field's value as its text input shows it.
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

/// The folders under *parent* that *open* names, listed and opened, and
/// theirs below them: a permission tree opened as another place shows it.
fn open_saved(
    canvas: &mut CanvasView<SharedClient>,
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
            let entries = canvas.list_folder(uid, field, &path).unwrap_or_default();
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

/// A node field's row as [`WeaveWindow::node_field`] lays it out: its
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

/// The inspector's drawing: a field's row as the kit widget its control asks
/// for, the node panels that show a form, and the item views (trees, tables,
/// lists) behind them.
impl WeaveWindow {
    fn field_wired(&self, uid: &str, name: &str) -> bool {
        self.canvas.graph.nodes.get(uid).is_some_and(|n| {
            n.inputs.iter().any(|p| p.connected && p.name == name)
                && n.params.iter().any(|p| p.backs_input && p.name == name)
        })
    }

    /// Field *name* of node *uid* as its menu sees it (greyed out while a
    /// wire feeds it, as the row is), and as the kind declares it (its
    /// value the default).
    pub fn menu_field(&self, uid: &str, name: &str) -> Option<(Field, Option<Field>)> {
        let node = self.canvas.graph.nodes.get(uid)?;
        let mut field = self.canvas.form(uid)?.get(name)?.clone();
        field.enabled &= !self.field_wired(uid, name);
        let default = self
            .canvas
            .kinds
            .get(&node.kind)
            .and_then(|decl| Form::from_declaration(decl).get(name).cloned());
        if matches!(field.widget, Widget::Opaque { .. }) && !self.extensions.has_control_renderer(&field.kind)
        {
            field.enabled = false;
        }
        Some((field, default))
    }

    /// The path of the row selected in permission tree (*uid*, *name*) on
    /// the node, if any (what its menu's level entries act on).
    pub fn selected_path(&self, uid: &str, name: &str, cx: &gpui_kit::App) -> Option<String> {
        let slot = self.inspector.item_views.get(&FieldKey::node(uid, name))?;
        if !matches!(slot.widget, Widget::PermissionTree { .. }) {
            return None;
        }
        let id = slot.view.read(cx).current()?;
        slot.values.get(id).and_then(J::as_str).map(str::to_string)
    }

    /// Put *path* first among a history path field's recent paths. A blank
    /// path is not remembered.
    pub(crate) fn remember_path(&mut self, uid: &str, name: &str, path: &str, cx: &mut Context<Self>) {
        if path.trim().is_empty() {
            return;
        }
        let r = self.canvas.remember_path(uid, name, path);
        self.report(r);
        cx.notify();
    }

    /// A path field's value set to *path* (picked in the dialog or from the
    /// recent paths), and remembered when the field keeps a history.
    pub fn choose_path(&mut self, uid: &str, f: &Field, path: &str, cx: &mut Context<Self>) {
        self.edit_field(uid, f, json!(path), cx);
        if let (Widget::Path { history, .. }, Some(name)) = (&f.widget, &f.name)
            && *history > 0
        {
            self.remember_path(uid, name, path, cx);
        }
    }

    /// A path field's browse button: the system's file dialog (an existing
    /// file or folder, or a file to save), and the chosen path as the value.
    /// GPUI's dialogs take no filters, so a path's `filters` apply in Qt only.
    fn browse_path(&mut self, uid: &str, f: &Field, window: &mut Window, cx: &mut Context<Self>) {
        let Widget::Path { mode, .. } = &f.widget else { return };
        let current = std::path::PathBuf::from(input_text(f));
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
            let folder = mode == "folder";
            let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
                files: !folder,
                directories: folder,
                multiple: false,
                prompt: Some(if folder { "Select Folder" } else { "Select File" }.into()),
            });
            cx.background_spawn(async move {
                rx.await.ok().and_then(Result::ok).flatten().and_then(|p| p.into_iter().next())
            })
        };
        let (u, fc) = (uid.to_string(), f.clone());
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = chosen.await else { return };
            let text = path.to_string_lossy().into_owned();
            let _ = this.update(cx, |w, cx| w.choose_path(&u, &fc, &text, cx));
        })
        .detach();
    }

    /// A path field as Qt's `PathPicker`: its text in a Lace line edit (for
    /// a history field an editable combo of the paths it remembers, newest
    /// first; picking one sets it), then an icon-only
    /// browse button that opens [`Self::browse_path`]. *id* prefixes the
    /// `:input`, `:recent` and `:browse` selectors.
    fn path_field(
        &mut self,
        id: &str,
        uid: &str,
        f: &Field,
        place: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.input_for(uid, f, place, window, cx);
        self.ensure_lace(cx);
        let (mode, history, recent) = match &f.widget {
            Widget::Path { mode, history, recent, .. } => (mode.as_str(), *history, recent.clone()),
            _ => ("file", 0, Vec::new()),
        };
        let field = if history > 0 {
            let current = input_text(f);
            let selected = recent.iter().position(|p| *p == current);
            let (handle, u, fc) = (cx.entity().downgrade(), uid.to_string(), f.clone());
            let combo = ComboBox::new(
                SharedString::from(format!("{id}:recent")),
                recent.iter().map(|p| SharedString::from(p.clone())),
            )
            .editable(&state)
            .selected(selected)
            .on_select(move |i, _, cx| {
                if let Some(p) = recent.get(i) {
                    let _ = handle.update(cx, |w, cx| w.choose_path(&u, &fc, p, cx));
                }
            })
            .fill();
            div().size_full().debug_selector(sel(format!("{id}:recent"))).child(combo).into_any_element()
        } else {
            self.line_edit(format!("{id}:edit"), &state, f.enabled, cx).fill().into_any_element()
        };
        let (action, tip) = icons::browse_action(mode);
        let (handle, u, fc) = (cx.entity().downgrade(), uid.to_string(), f.clone());
        let browse = self.icon_button(
            format!("{id}:browse"),
            action,
            tip,
            f.enabled,
            move |window, cx| {
                let _ = handle.update(cx, |w, cx| w.browse_path(&u, &fc, window, cx));
            },
            cx,
        );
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

    /// A plot display: each series a line, as Qt's plot widget draws them
    /// ([`plot_series`]), scaled so all points fill the box, coloured by
    /// the theme's chart colours, with the x and y ranges in the corners.
    fn plot_box(&self, id: String, f: &Field, height: Pixels, cx: &mut Context<Self>) -> AnyElement {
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
                    .child(
                        label(format!("{} \u{2026} {}", short_num(x0), short_num(x1))).bottom_0().right_1(),
                    );
            }
            None => plot = plot.child(label("(no data)".into()).top_0().left_1()),
        }
        plot.into_any_element()
    }

    /// A tree or a table, in `lace_widgets`' item view: a `tree` field's
    /// pick or ticks, a `table` field's cells (edited in place), a table
    /// display's rows. `height` fixes the box.
    #[allow(clippy::too_many_arguments)]
    fn item_box(
        &mut self,
        id: String,
        uid: &str,
        f: &Field,
        place: &str,
        height: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = self.item_view_for(uid, f, place, window, cx);
        div()
            .w_full()
            .min_w_0()
            .h(height)
            .overflow_hidden()
            .debug_selector(sel(id))
            .child(view)
            .into_any_element()
    }

    /// A table display's headers and row count, from `node.table` (no
    /// rows): nothing when it cannot be read.
    fn table_head(&mut self, uid: &str, f: &Field) -> (Vec<String>, usize) {
        let name = f.name.as_deref().unwrap_or_default();
        match self.canvas.table_window(uid, name, 0, Some(0)) {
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

    /// The item view of field (*uid*, *f*) at *place*: built from the
    /// field's value, and built again when the value changes other than by
    /// an edit in the view itself.
    fn item_view_for(
        &mut self,
        uid: &str,
        f: &Field,
        place: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ItemView> {
        let slot = FieldKey::at(uid, f.name.as_deref().unwrap_or_default(), place);
        if let Some(view) = self.reused_item_view(&slot, uid, f, cx) {
            return view;
        }
        if !cx.has_global::<lace_widgets::LaceStyle>() {
            let chrome = &self.theme.chrome;
            lace_widgets::install(
                lace_widgets::LaceStyle::new(chrome, &lace_gpui::engine::build(chrome)),
                cx,
            );
        }
        let live = f.name.is_some() && f.enabled;
        let mut values = Vec::new();
        let old = self.inspector.item_views.remove(&slot);
        let (entry, follow) = match &old {
            Some(o) => (o.entry.clone(), o.follow.or_else(|| o.view.read(cx).current())),
            None => (None, None),
        };
        let clear_entry = old.as_ref().is_some_and(|o| o.clear_entry);
        let (model, mode, current) = self.build_item_model(uid, f, live, follow, &mut values);
        let (model, view) = new_item_view(model, mode, current, cx);
        self.watch_item_view(&slot, f, live, &model, &view, window, cx);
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
        self.inspector.item_views.insert(slot, slot_state);
        view
    }

    /// The view *slot* already holds, when it still shows *f*'s value; or,
    /// for a new array in a table display that showed one, the same view,
    /// which keeps its scroll and reads the rows it draws again.
    fn reused_item_view(
        &mut self,
        slot: &FieldKey,
        uid: &str,
        f: &Field,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ItemView>> {
        if let Some(s) =
            self.inspector.item_views.get(slot).filter(|s| s.shown == f.value && s.widget == f.widget)
        {
            return Some(s.view.clone());
        }
        let model = self
            .inspector
            .item_views
            .get(slot)
            .filter(|s| f.value.get("$table").is_some() && s.widget == f.widget && s.model.read(cx).is_lazy())
            .map(|s| s.model.clone())?;
        let (headers, rows) = self.table_head(uid, f);
        model.update(cx, |m, cx| {
            m.set_headers(headers);
            m.reset_rows(rows);
            cx.notify();
        });
        let s = self.inspector.item_views.get_mut(slot).expect("held above");
        s.shown = f.value.clone();
        Some(s.view.clone())
    }

    /// The model field *f*'s widget shows, its mode, and the row current
    /// in it; *values* gets each row's value.
    fn build_item_model(
        &mut self,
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
                let (headers, rows) = self.table_head(uid, f);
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
                (self.permission_model(uid, f, scope, live, values), Mode::Tree, None)
            }
            _ => (ItemModel::new([""]), Mode::List, None),
        }
    }

    /// The roots the node shows, each listed (through the host) and open;
    /// a folder below lists when it is first opened. Ticks are set from
    /// the rules, never spread by the model: a click is cycled here (see
    /// `permissions::click`).
    fn permission_model(
        &mut self,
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
        let open =
            self.inspector.tree_open.get(&(uid.to_string(), field.clone())).cloned().unwrap_or_default();
        for root in &scope.roots {
            let label =
                root.trim_end_matches('/').rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(root);
            let id = m.add_row(None, vec![ItemValue::from(label)]);
            m.set_editable(id, false);
            put_value(values, id, J::String(root.clone()));
            let entries = self.canvas.list_folder(uid, &field, root).unwrap_or_default();
            fill_folder(&mut m, values, id, entries);
            if open.is_open(root, true) {
                m.set_expanded(id, true);
                open_saved(&mut self.canvas, uid, &field, &mut m, values, id, &open);
            }
        }
        paint_permissions(&mut m, values, &f.value, scope.ceiling.as_ref(), live);
        m
    }

    /// Commit what is edited in the item view at *slot*, and read a lazy
    /// table's rows as it draws them.
    #[allow(clippy::too_many_arguments)]
    fn watch_item_view(
        &mut self,
        slot: &FieldKey,
        f: &Field,
        live: bool,
        model: &Entity<ItemModel>,
        view: &Entity<ItemView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_permissions = matches!(f.widget, Widget::PermissionTree { .. });
        if is_permissions {
            self.watch_permission_tree(slot, model, live, window, cx);
        }
        if live && !is_permissions {
            self.watch_item_edits(slot, f, model, view, window, cx);
        }
        if model.read(cx).is_lazy() {
            self.watch_lazy_rows(slot, model, window, cx);
        }
    }

    /// Commit the item view's edits, ticks and (a plain tree's) current row
    /// as the field's value.
    fn watch_item_edits(
        &mut self,
        slot: &FieldKey,
        f: &Field,
        model: &Entity<ItemModel>,
        view: &Entity<ItemView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = slot.clone();
        let is_list = matches!(f.widget, Widget::List { .. });
        let sub = cx.subscribe_in(model, window, move |this, model, ev: &ModelEvent, _window, cx| {
            if let Some(value) = this.item_event_value(&s, is_list, model, ev, cx) {
                this.commit_item_value(&s, value, cx);
            }
        });
        self.subscriptions.push(sub);
        if matches!(f.widget, Widget::Tree { checkable: false, .. }) {
            let s = slot.clone();
            let sub = cx.subscribe_in(view, window, move |this, _view, ev: &ViewEvent, _window, cx| {
                let ViewEvent::CurrentChanged(Some(id)) = ev else { return };
                let Some(value) =
                    this.inspector.item_views.get(&s).and_then(|slot| slot.values.get(*id).cloned())
                else {
                    return;
                };
                this.commit_item_value(&s, value, cx);
            });
            self.subscriptions.push(sub);
        }
    }

    /// The field's new value after model event *ev*: its rows (a list's
    /// one column, a table's all), or the ticked rows' values; none for an
    /// event that changes no value.
    fn item_event_value(
        &self,
        s: &FieldKey,
        is_list: bool,
        model: &Entity<ItemModel>,
        ev: &ModelEvent,
        cx: &App,
    ) -> Option<J> {
        let m = model.read(cx);
        match ev {
            ModelEvent::Edited { .. } if is_list => {
                Some(J::Array(m.rows().iter().map(|r| r.first().map(item_json).unwrap_or(J::Null)).collect()))
            }
            ModelEvent::Edited { .. } => {
                Some(J::Array(m.rows().iter().map(|r| J::Array(r.iter().map(item_json).collect())).collect()))
            }
            ModelEvent::Checked { .. } => {
                let slot = self.inspector.item_views.get(s)?;
                let mut order = Vec::new();
                walk_rows(m, None, &mut order);
                Some(J::Array(
                    order
                        .into_iter()
                        .filter(|id| m.node(*id).and_then(|n| n.check) == Some(CheckState::Checked))
                        .filter_map(|id| slot.values.get(id).cloned())
                        .collect(),
                ))
            }
            ModelEvent::Sorted { .. } | ModelEvent::FetchRows { .. } => None,
        }
    }

    /// Read a lazy table's rows with `node.table` as its view asks for them.
    fn watch_lazy_rows(
        &mut self,
        slot: &FieldKey,
        model: &Entity<ItemModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (uid, name) = (slot.uid.clone(), slot.field.clone());
        let sub = cx.subscribe_in(model, window, move |this, model, ev: &ModelEvent, _window, cx| {
            let ModelEvent::FetchRows { first, count } = *ev else { return };
            // A failed read leaves the rows asked for: drawn empty, not
            // asked again every frame.
            let Ok(w) = this.canvas.table_window(&uid, &name, first, Some(count)) else { return };
            let rows = table_cells(&w);
            model.update(cx, |m, cx| {
                m.fill_rows(first, rows);
                cx.notify();
            });
        });
        self.subscriptions.push(sub);
    }

    /// A `list` field: its items in an item view (edited in place), and
    /// when editable a field to add one plus buttons to remove the current
    /// item and move it up or down. `height` fixes the box.
    #[allow(clippy::too_many_arguments)]
    fn list_box(
        &mut self,
        id: String,
        uid: &str,
        f: &Field,
        place: &str,
        height: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = self.item_view_for(uid, f, place, window, cx);
        let slot = FieldKey::at(uid, f.name.as_deref().unwrap_or_default(), place);
        let mut col = div().w_full().h(height).flex().flex_col().gap_1().debug_selector(sel(id.clone()));
        col = col.child(div().flex_1().min_h_0().debug_selector(sel(format!("{id}:items"))).child(view));
        let Some(entry) = self.list_entry_for(&slot, window, cx) else { return col.into_any_element() };
        let button = |this: &Self, name: &str, label: &str, op: ListOp, cx: &mut Context<Self>| {
            let s = slot.clone();
            this.stepper(format!("{id}:{name}"), label, move |w, cx| w.list_edit_at(&s, op, cx), cx)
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
                    .child(self.line_edit(format!("{id}:entry:edit"), &entry, true, cx).fill()),
            )
            .child(button(self, "add", "+", ListOp::Add, cx))
            .child(button(self, "remove", "\u{2212}", ListOp::Remove, cx))
            .child(button(self, "up", "\u{2191}", ListOp::Move(-1), cx))
            .child(button(self, "down", "\u{2193}", ListOp::Move(1), cx));
        let row = match &f.widget {
            Widget::List { browse, .. } if !browse.is_empty() => {
                row.child(button(self, "browse", "\u{2026}", ListOp::Browse, cx))
            }
            _ => row,
        };
        col.child(row).into_any_element()
    }

    /// The add field of the `list` view in *slot* (none: not editable),
    /// kept across rebuilds of the view; Enter adds its text.
    fn list_entry_for(
        &mut self,
        slot: &FieldKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<InputState>> {
        let s = self.inspector.item_views.get_mut(slot)?;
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
        let sl = slot.clone();
        let sub = cx.subscribe_in(&entry, window, move |this, _e, ev: &InputEvent, _window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.list_edit_at(&sl, ListOp::Add, cx);
            }
        });
        self.subscriptions.push(sub);
        s.entry = Some(entry.clone());
        Some(entry)
    }

    /// Add the entry's text to, remove the current item from, or move the
    /// current item in the `list` field of *slot*.
    /// Edit the `list` field of *slot* -- `(uid, field, place)`, as the shell's
    /// callers and its tests name a field -- with *op*.
    pub fn list_edit(&mut self, slot: &(String, String, String), op: ListOp, cx: &mut Context<Self>) {
        self.list_edit_at(&FieldKey::from(slot), op, cx);
    }

    /// [`WeaveWindow::list_edit`], with the field's own key.
    pub(crate) fn list_edit_at(&mut self, slot: &FieldKey, op: ListOp, cx: &mut Context<Self>) {
        if op == ListOp::Browse {
            self.browse_list(slot, cx);
            return;
        }
        let Some(f) = self
            .canvas
            .form(&slot.uid)
            .and_then(|form| form.fields.into_iter().find(|f| f.name.as_deref() == Some(&slot.field)))
        else {
            return;
        };
        let Some(s) = self.inspector.item_views.get_mut(slot) else { return };
        let mut items = list_items(&f.value);
        let current = s.view.read(cx).current().filter(|&i| i < items.len());
        match op {
            ListOp::Add => {
                let Some(entry) = &s.entry else { return };
                let text = entry.read(cx).value().trim().to_string();
                if text.is_empty() {
                    return;
                }
                items.push(text);
                s.follow = Some(items.len() - 1);
                s.clear_entry = true;
            }
            ListOp::Remove => {
                let Some(i) = current else { return };
                items.remove(i);
                s.follow = (!items.is_empty()).then(|| i.min(items.len() - 1));
            }
            ListOp::Move(step) => {
                let Some(i) = current else { return };
                let to = i as i64 + step;
                if to < 0 || to >= items.len() as i64 {
                    return;
                }
                items.swap(i, to as usize);
                s.follow = Some(to as usize);
            }
            ListOp::Browse => return,
        }
        self.edit_field(&slot.uid, &f, json!(items), cx);
    }

    /// A `list`'s browse button: the system's dialog for a file or a folder
    /// (the list's `browse`), then [`Self::list_add_path`] with the choice.
    fn browse_list(&mut self, slot: &FieldKey, cx: &mut Context<Self>) {
        let Some(Widget::List { browse, .. }) = self.inspector.item_views.get(slot).map(|s| s.widget.clone())
        else {
            return;
        };
        let folder = browse == "folder";
        let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: Some(if folder { "Select Folder" } else { "Select File" }.into()),
        });
        let sl = slot.clone();
        cx.spawn(async move |this, cx| {
            let chosen = rx.await.ok().and_then(Result::ok).flatten().and_then(|p| p.into_iter().next());
            let Some(path) = chosen else { return };
            let text = path.to_string_lossy().replace('\\', "/");
            let _ = this.update(cx, |w, cx| w.list_add_path_at(&sl, &text, cx));
        })
        .detach();
    }

    /// Add *path* as the last item of the `list` field of *slot*, unless it
    /// is there already (a browsed folder list keeps each folder once).
    pub fn list_add_path(&mut self, slot: &(String, String, String), path: &str, cx: &mut Context<Self>) {
        self.list_add_path_at(&FieldKey::from(slot), path, cx);
    }

    /// [`WeaveWindow::list_add_path`], with the field's own key.
    pub(crate) fn list_add_path_at(&mut self, slot: &FieldKey, path: &str, cx: &mut Context<Self>) {
        let Some(f) = self
            .canvas
            .form(&slot.uid)
            .and_then(|form| form.fields.into_iter().find(|f| f.name.as_deref() == Some(&slot.field)))
        else {
            return;
        };
        let mut items = list_items(&f.value);
        let path = path.trim();
        if path.is_empty() || items.iter().any(|i| i == path) {
            return;
        }
        items.push(path.to_string());
        if let Some(s) = self.inspector.item_views.get_mut(slot) {
            s.follow = Some(items.len() - 1);
        }
        self.edit_field(&slot.uid, &f, json!(items), cx);
    }

    /// Commit *value* from the item view in *slot*: the field's new value,
    /// which the view already shows (so it is not built again).
    /// A permission tree's two listeners: a folder opened for the first
    /// time is listed (`fs.list`), and, when *live*, a click on a box
    /// cycles that path's mode within its ceiling, repaints every box from
    /// the rules and sends them.
    fn watch_permission_tree(
        &mut self,
        slot: &FieldKey,
        model: &Entity<ItemModel>,
        live: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = slot.clone();
        let sub = cx.observe_in(model, window, move |this, model, _window, cx| {
            let Some(held) = this.inspector.item_views.get(&s) else { return };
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
            let saved = this.inspector.tree_open.get(&key).cloned().unwrap_or_default();
            for (id, path) in opened {
                // A folder that cannot be listed shows empty, and is not
                // asked again.
                let entries = this.canvas.list_folder(&s.uid, &s.field, &path).unwrap_or_default();
                let Some(held) = this.inspector.item_views.get_mut(&s) else { return };
                let Widget::PermissionTree { scope } = &held.widget else { return };
                let (ceiling, shown, live) = (scope.ceiling.clone(), held.shown.clone(), held.live);
                let values = &mut held.values;
                let canvas = &mut this.canvas;
                model.update(cx, |m, cx| {
                    fill_folder(m, values, id, entries);
                    // Its folders another place has open, open here too.
                    open_saved(canvas, &s.uid, &s.field, m, values, id, &saved);
                    paint_permissions(m, values, &shown, ceiling.as_ref(), live);
                    cx.notify();
                });
            }
            // What is open here now, for every other place to open too.
            let Some(held) = this.inspector.item_views.get(&s) else { return };
            let open = open_folders(model.read(cx), &held.values, &saved);
            if open == saved {
                return;
            }
            this.inspector.tree_open.insert(key, open.clone());
            let others: Vec<(Entity<ItemModel>, Vec<J>)> = this
                .inspector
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
        });
        self.subscriptions.push(sub);
        if !live {
            return;
        }
        let s = slot.clone();
        let sub = cx.subscribe_in(model, window, move |this, model, ev: &ModelEvent, _window, cx| {
            let ModelEvent::Checked { node, .. } = ev else { return };
            let Some(held) = this.inspector.item_views.get(&s) else { return };
            let Some(J::String(path)) = held.values.get(*node).cloned() else { return };
            let Widget::PermissionTree { scope } = &held.widget else { return };
            let ceiling = scope.ceiling.clone();
            let modes = permissions::click(&permissions::modes_of(&held.shown), ceiling.as_ref(), &path);
            let value = permissions::entries_of(&modes);
            let values = held.values.clone();
            model.update(cx, |m, cx| {
                paint_permissions(m, &values, &value, ceiling.as_ref(), true);
                cx.notify();
            });
            this.commit_item_value(&s, value, cx);
        });
        self.subscriptions.push(sub);
    }

    fn commit_item_value(&mut self, slot: &FieldKey, value: J, cx: &mut Context<Self>) {
        let Some(f) = self
            .canvas
            .form(&slot.uid)
            .and_then(|form| form.fields.into_iter().find(|f| f.name.as_deref() == Some(&slot.field)))
        else {
            return;
        };
        let value = f.widget_value(&value);
        if let Some(s) = self.inspector.item_views.get_mut(slot) {
            s.shown = value.clone();
        }
        if value != f.value {
            self.edit_field(&slot.uid, &f, value, cx);
        }
        cx.notify();
    }

    /// The item model of tree or table field (*uid*, *name*) at *place*.
    pub fn item_model(&self, uid: &str, name: &str, place: &str) -> Option<Entity<ItemModel>> {
        self.inspector.item_views.get(&FieldKey::at(uid, name, place)).map(|s| s.model.clone())
    }

    /// Every place tree or table field (*uid*, *name*) shows in: `node`,
    /// and each panel's key.
    pub fn item_places(&self, uid: &str, name: &str) -> Vec<String> {
        self.inspector
            .item_views
            .keys()
            .filter(|k| k.is_field(uid, name))
            .map(|k| k.part.place().to_owned())
            .collect()
    }

    /// The item view of tree or table field (*uid*, *name*) at *place*.
    pub fn item_view(&self, uid: &str, name: &str, place: &str) -> Option<Entity<ItemView>> {
        self.inspector.item_views.get(&FieldKey::at(uid, name, place)).map(|s| s.view.clone())
    }

    /// A number field (*uid*, *f*) as lace's `QSpinBox`: typed into through
    /// the field's own text box (`input_for`, which the field menu edits),
    /// and stepped by its up/down buttons, the wheel and the arrow keys. It
    /// keeps the field's range, step, decimals and suffix; an Int has no
    /// decimals.
    fn spin_box(
        &mut self,
        id: String,
        uid: &str,
        f: &Field,
        place: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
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
        self.ensure_lace(cx);
        let state = self.input_for(uid, f, place, window, cx);
        let handle = cx.entity().downgrade();
        let (u, field) = (uid.to_string(), f.clone());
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
                let _ = handle.update(cx, |w, cx| w.edit_field(&u, &field, value, cx));
            })
            .into_any_element()
    }

    /// Lace's widget style, for the LaceStyle controls (installed with the
    /// theme; a window made without one gets the current theme's here), and
    /// Weave's icon sets: the menu icons first, then the control icons, as
    /// Qt's menus look a stem up.
    pub(crate) fn ensure_lace(&self, cx: &mut Context<Self>) {
        if !cx.has_global::<lace_widgets::LaceStyle>() {
            let chrome = &self.theme.chrome;
            lace_widgets::install(
                lace_widgets::LaceStyle::new(chrome, &lace_gpui::engine::build(chrome)),
                cx,
            );
        }
        if !cx.has_global::<lace_widgets::icons::Icons>() {
            use lace_widgets::icons::{IconSet, register};
            register(IconSet::from_static("weave-menu", icons::MENU_ICONS), cx);
            register(IconSet::from_static("weave-widget", icons::WIDGET_ICONS), cx);
        }
    }

    /// A choice field (*uid*, *f*) as lace's `QComboBox`: a button face with
    /// a drop-down chevron. It holds no state of its own: each render shows
    /// the field's value, so a pick never goes stale.
    fn combo_box(
        &self,
        id: String,
        uid: &str,
        f: &Field,
        items: &[(String, Option<J>)],
        cx: &mut Context<Self>,
    ) -> ComboBox {
        self.ensure_lace(cx);
        let current = f.value.as_i64().filter(|i| *i >= 0).map(|i| i as usize);
        let handle = cx.entity().downgrade();
        let (u, field) = (uid.to_string(), f.clone());
        ComboBox::new(SharedString::from(id), items.iter().map(|(t, _)| SharedString::from(t.clone())))
            .selected(current)
            .disabled(!f.enabled)
            .on_select(move |i, _, cx| {
                if current != Some(i) {
                    let _ = handle.update(cx, |w, cx| w.edit_field(&u, &field, json!(i), cx));
                }
            })
    }

    /// Lace's `QPushButton` labelled *label*, with the icon (and tint) Qt's
    /// `SyncButton` gives that label, if any.
    pub(crate) fn push_button(
        &self,
        id: impl Into<SharedString>,
        label: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> PushButton {
        self.ensure_lace(cx);
        lace_button(id, label).disabled(!enabled)
    }

    /// An icon-only Lace button (Qt's `SyncButton(show_label=False)`) for
    /// *action* (a `SEMANTIC_MAP` label), *tip* shown on hover.
    fn icon_button(
        &self,
        id: String,
        action: &str,
        tip: &str,
        enabled: bool,
        on: impl Fn(&mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_lace(cx);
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
    fn line_edit(
        &self,
        id: String,
        state: &Entity<InputState>,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> LineEdit {
        self.ensure_lace(cx);
        LineEdit::new(ElementId::Name(SharedString::from(id)), state).disabled(!enabled)
    }

    /// A bool field (*uid*, *f*) as lace's `QCheckBox`.
    fn check_box(&self, id: String, uid: &str, f: &Field, text: &str, cx: &mut Context<Self>) -> CheckBox {
        self.ensure_lace(cx);
        let handle = cx.entity().downgrade();
        let (u, field) = (uid.to_string(), f.clone());
        let check = CheckBox::new(SharedString::from(id));
        let check = if text.is_empty() { check } else { check.label(text.to_string()) };
        check.checked(f.value.as_bool().unwrap_or(false)).disabled(!f.enabled).on_change(move |v, _, cx| {
            let on = v == CheckState::Checked;
            let _ = handle.update(cx, |w, cx| w.edit_field(&u, &field, json!(on), cx));
        })
    }

    pub(crate) fn tool(
        &self,
        id: &str,
        label: &str,
        on: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let handle = cx.entity().downgrade();
        let button = self.push_button(format!("tool:{id}"), label, true, cx).on_click(move |window, cx| {
            let _ = handle.update(cx, |w, cx| {
                on(w, cx);
                w.focus_canvas(window, cx);
            });
        });
        div().debug_selector(sel(format!("tool:{id}"))).child(button).into_any_element()
    }

    fn stepper(
        &self,
        id: String,
        label: &str,
        on: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let handle = cx.entity().downgrade();
        // Qt's text `QToolButton`.
        self.ensure_lace(cx);
        let button = ToolButton::new(ElementId::Name(SharedString::from(id.clone())), label.to_string())
            .on_click(move |_, cx| {
                let _ = handle.update(cx, |w, cx| on(w, cx));
            });
        div().debug_selector(sel(id)).child(button).into_any_element()
    }

    fn field_row(
        &mut self,
        uid: &str,
        f: &Field,
        prefix: &str,
        place: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !f.visible {
            return None;
        }
        let key = f.name.clone().unwrap_or_else(|| f.kind.clone());
        // Qt's `QFormLayout` rows: each at least a control high, so a spin
        // box's row is as far from the next as a label's or a radio's.
        self.ensure_lace(cx);
        let control = px(cx.global::<lace_widgets::LaceStyle>().control_height);
        // As wide as the panel and no wider, so a wide table scrolls in it.
        let mut row = div()
            .flex()
            .w_full()
            .min_w_0()
            .gap_2()
            .items_center()
            .when(!matches!(f.widget, Widget::Separator), |d| d.min_h(control))
            .debug_selector(sel(format!("{prefix}field:{key}")));
        if let Some(caption) = &f.caption {
            row = row.child(div().min_w(px(80.0)).child(SharedString::from(caption.clone())));
        }
        let uid_s = uid.to_string();
        let handle = cx.entity().downgrade();
        if let Some(renderer) = self.extensions.control_arc(&f.kind) {
            let ctx = self.build_field_ctx(uid, f, place, 1.0, cx);
            let built = renderer.build(&ctx, window, cx);
            if renderer.row_size(f) == RowSize::Tall {
                row = row.items_start();
            }
            row = row.child(div().flex_1().min_w_0().child(built));
            return Some(row.into_any_element());
        }
        row = match &f.widget {
            Widget::Float { .. } | Widget::Int { .. } if f.name.is_some() => {
                let spin = self.spin_box(format!("{prefix}field:{key}:spin"), uid, f, place, window, cx);
                row.child(
                    div().w(px(120.0)).debug_selector(sel(format!("{prefix}field:{key}:input"))).child(spin),
                )
            }
            Widget::Text { multiline: true, .. } if f.name.is_some() => {
                let area = self.text_area_box(
                    format!("{prefix}field:{key}:input"),
                    uid,
                    f,
                    place,
                    px(110.0),
                    window,
                    cx,
                );
                row.items_start().child(div().flex_1().min_w_0().child(area))
            }
            Widget::Text { .. } if f.name.is_some() => {
                let state = self.input_for(uid, f, place, window, cx);
                let edit = self.line_edit(format!("{prefix}field:{key}:edit"), &state, f.enabled, cx).fill();
                row.child(
                    div()
                        .flex_1()
                        .h(gpui_kit::rems(1.5))
                        .debug_selector(sel(format!("{prefix}field:{key}:input")))
                        .child(edit),
                )
            }
            Widget::Path { .. } if f.name.is_some() && f.enabled => {
                row.child(self.path_field(&format!("{prefix}field:{key}"), uid, f, place, window, cx))
            }
            Widget::Markdown | Widget::Display { format: DisplayFormat::Markdown, .. } => {
                let md = self.markdown_box(format!("{prefix}field:{key}:markdown"), uid, f, place, None, cx);
                row.items_start().child(div().flex_1().min_w_0().child(md))
            }
            Widget::Code { .. }
            | Widget::Display { format: DisplayFormat::Code { .. } | DisplayFormat::Diff, .. } => {
                let code =
                    self.code_box(format!("{prefix}field:{key}:code"), uid, f, place, px(150.0), window, cx);
                row.items_start().child(div().flex_1().min_w_0().child(code))
            }
            Widget::Display { format: DisplayFormat::Plot, .. } => {
                let plot = self.plot_box(format!("{prefix}field:{key}:plot"), f, px(180.0), cx);
                row.items_start().child(div().flex_1().min_w_0().child(plot))
            }
            Widget::List { .. } => {
                let list =
                    self.list_box(format!("{prefix}field:{key}:list"), uid, f, place, px(180.0), window, cx);
                row.items_start().child(div().flex_1().min_w_0().child(list))
            }
            Widget::Tree { .. }
            | Widget::Table { .. }
            | Widget::PermissionTree { .. }
            | Widget::Display { format: DisplayFormat::Table { .. }, .. } => {
                let items =
                    self.item_box(format!("{prefix}field:{key}:items"), uid, f, place, px(180.0), window, cx);
                row.items_start().child(div().flex_1().min_w_0().child(items))
            }
            Widget::Bool { text } => {
                let id = format!("{prefix}field:{key}:toggle");
                let check = self.check_box(id.clone(), uid, f, text, cx);
                row.child(div().debug_selector(sel(id)).child(check))
            }
            // A drop-down, as on the node (Qt's `QComboBox` in both).
            Widget::Choice { items } => {
                let combo = self.combo_box(format!("{prefix}field:{key}:combo"), uid, f, items, cx).fill();
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(control)
                        .debug_selector(sel(format!("{prefix}field:{key}:select")))
                        .child(combo),
                )
            }
            Widget::Action { .. } => {
                let label = f.caption_text();
                let name = key.clone();
                let button = self
                    .push_button(format!("{prefix}field:{key}:press"), &label, f.enabled, cx)
                    .on_click(move |_, cx| {
                        let (u, n) = (uid_s.clone(), name.clone());
                        let _ = handle.update(cx, |w, cx| w.press(&u, &n, cx));
                    });
                row.child(div().debug_selector(sel(format!("{prefix}field:{key}:press"))).child(button))
            }
            Widget::Progress => {
                self.ensure_lace(cx);
                let pct = f.value.as_f64().unwrap_or(0.0) / weave_view::form::PROGRESS_STEPS as f64 * 100.0;
                row.child(
                    div()
                        .w(px(160.0))
                        .debug_selector(sel(format!("{prefix}field:{key}:progress")))
                        .child(ProgressBar::new(pct).disabled(!f.enabled)),
                )
                .child(SharedString::from(format!("{pct:.0}%")))
            }
            Widget::Text { .. }
            | Widget::Path { .. }
            | Widget::Display { .. }
            | Widget::Float { .. }
            | Widget::Int { .. } => row.child(SharedString::from(input_text(f))),
            Widget::Heading { text } => row
                .child(div().font_weight(gpui_kit::FontWeight::BOLD).child(SharedString::from(text.clone()))),
            Widget::Separator => {
                self.ensure_lace(cx);
                row.w_full().child(Separator::horizontal())
            }
            Widget::Dynamic => row.child("(dynamic controls)"),
            Widget::Opaque { class } => {
                let kind_label = if weave_view::form::is_extension_control_kind(&f.kind) {
                    f.kind.as_str()
                } else {
                    class.as_str()
                };
                let fb = self.extensions.resolve_control_or_fallback(kind_label, &f.value);
                row.child(
                    div().flex_1().min_w_0().child(
                        fb.build_element(cx.theme().muted_foreground, &format!("{prefix}field:{key}")),
                    ),
                )
            }
        };
        Some(row.into_any_element())
    }

    /// Panel *key*'s body: the node it shows (the selected one, or the
    /// one it is pinned to or mirrors), its form as kit widgets.
    pub(crate) fn panel_body(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(panel) = self.panels.get(key).cloned() else { return div().into_any_element() };
        let first = key == dock::FIRST_INSPECTOR;
        let prefix = if first { String::new() } else { format!("{key}/") };
        let mut body = div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .debug_selector(sel(if first { "inspector".into() } else { format!("panel:{key}") }));
        let selected: Vec<String> = self.canvas.selection.iter().cloned().collect();
        // A node, or a group (V6's inspector shows a group as its members'
        // forms in its layout).
        let target = self.panel_target(key);
        let group = target
            .as_ref()
            .filter(|u| !self.canvas.graph.nodes.contains_key(u.as_str()))
            .and_then(|u| self.canvas.layout.group(u))
            .cloned();
        let shown = target.clone().filter(|_| group.is_none());
        // The title row: what it shows, then (an inspector) the lock that
        // keeps it on that whatever is selected.
        let title = match (&target, &group) {
            (_, Some(g)) => g.title.clone(),
            (Some(u), None) => self.canvas.graph.nodes.get(u).map_or_else(|| u.clone(), |n| n.title.clone()),
            (None, _) if selected.is_empty() => "Nothing selected".to_string(),
            (None, _) => format!("{} nodes selected", selected.len()),
        };
        let mut title_row = div().flex().items_center().gap_2().min_w_0().child(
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
        if let weave_view::panels::PanelKind::Inspector { pinned } = &panel.kind {
            // Qt's pin, as a lock: closed while it keeps what it shows.
            let (action, tip, enabled) = if pinned.is_some() {
                ("icon:lock", "Unlock: follow the selection", true)
            } else {
                ("icon:lock-open", "Lock to what is shown", target.is_some())
            };
            let (handle, k) = (cx.entity().downgrade(), key.to_string());
            title_row = title_row.child(self.icon_button(
                format!("{prefix}pin"),
                action,
                tip,
                enabled,
                move |_, cx| {
                    let k = k.clone();
                    let _ = handle.update(cx, |w, cx| w.toggle_pin(&k, cx));
                },
                cx,
            ));
        }
        body = body.child(title_row);
        // V6's state badge under the title (`PanelHeader.set_state_text`):
        // the state's name, small and grey; a group's, its members' worst.
        let state = match (&group, &target) {
            (Some(g), _) => self.canvas.group_state(&g.uid),
            (None, Some(u)) => self.canvas.graph.nodes.get(u).map(|n| n.state.clone()),
            _ => None,
        };
        if let Some(state) = state {
            body = body.child(
                div()
                    .mt(px(-6.0))
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .debug_selector(sel(format!("{prefix}panel-state")))
                    .child(SharedString::from(state)),
            );
        }
        if let Some(g) = &group {
            body = body.child(self.inspector_group(g, &prefix, key, window, cx));
        }
        if let Some(uid) = &shown {
            if let Some(node) = self.canvas.graph.nodes.get(uid)
                && let Some(e) = &node.error
            {
                body = body.child(div().text_color(cx.theme().danger).child(SharedString::from(e.clone())));
                if node.waiting {
                    body = body.child(
                        div()
                            .debug_selector(sel("inspector:waiting".to_string()))
                            .text_color(cx.theme().muted_foreground)
                            .child(WAITING_NOTE),
                    );
                }
            }
            // Chunks the live mailbox refused for this node: the stream under
            // it is short, so the panel says so instead of drawing less as if
            // it were all.
            if let Some(note) =
                self.canvas.graph.nodes.get(uid).and_then(|n| stream_dropped_note(&n.stream_dropped))
            {
                body = body.child(
                    div()
                        .debug_selector(sel("inspector:stream-dropped".to_string()))
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(SharedString::from(note)),
                );
            }
            // The form's rows a control high, closer than the panel's
            // other parts.
            let body_ext = self
                .canvas
                .graph
                .nodes
                .get(uid)
                .and_then(|n| self.extensions.body_arc(&n.kind).map(|b| (n.clone(), b)));
            let full_body =
                body_ext.as_ref().is_some_and(|(_, b)| b.placement() == weave_gpui_ext::BodyPlacement::Full);
            if !full_body {
                let form: Option<Form> = self.canvas.form(uid);
                let mut rows = div().flex().flex_col().w_full().min_w_0().gap_1();
                for mut f in form.map(|f| f.fields).unwrap_or_default() {
                    if let Some(name) = f.name.as_deref() {
                        f.enabled &= !self.field_wired(uid, name);
                    }
                    if let Some(row) = self.field_row(uid, &f, &prefix, key, window, cx) {
                        rows = rows.child(row);
                    }
                }
                body = body.child(self.panel_accented(uid, rows));
            }
            if let Some((node, renderer)) = body_ext {
                let ctx = weave_gpui_ext::BodyCtx::new(
                    node,
                    weave_gpui_ext::BodyPlace::Panel { key: key.to_string() },
                    self.extension_host(cx),
                );
                let built = renderer.build(&ctx, window, cx);
                // Its width is the panel's, never its own: a wide view
                // scrolls inside the panel rather than widening it.
                body = body.child(
                    div().w_full().min_w_0().debug_selector(sel(format!("{prefix}node-body"))).child(built),
                );
            }
        }
        // Inputs of nodes no longer shown here are dropped.
        let kept: Vec<String> =
            group.as_ref().map_or_else(|| shown.iter().cloned().collect(), |g| g.members.clone());
        self.edits.inputs.retain(|k, _| !k.at_place(key) || kept.contains(&k.uid));
        self.edits.markdown_edits.retain(|k, _| !k.at_place(key) || kept.contains(&k.uid));
        self.edits.code_editors.retain(|k, _| !k.at_place(key) || kept.contains(&k.uid));
        self.edits.text_areas.retain(|k, _| !k.at_place(key) || kept.contains(&k.uid));
        self.inspector.item_views.retain(|k, _| !k.at_place(key) || kept.contains(&k.uid));
        body.into_any_element()
    }

    /// Node *uid*'s panel *rows*, in its header colour when
    /// [`panel_accent`](Self::panel_accent) is on.
    fn panel_accented(&self, uid: &str, rows: gpui_kit::Div) -> AnyElement {
        match self.canvas.graph.nodes.get(uid).filter(|_| self.panel_accent) {
            Some(n) => lace_widgets::with_accent(self.theme.header(n.color), rows).into_any_element(),
            None => rows.into_any_element(),
        }
    }

    /// Group *g* in a panel (V6's group inspector): each member's form in a
    /// pane, laid out as the group is, in Lace's restacking splitters
    /// (Weave's `WeaveSplitter`: a split too cramped its own way turns the
    /// other, and turns back only with 30 px to spare).
    fn inspector_group(
        &mut self,
        g: &weave_view::GroupBox,
        prefix: &str,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = format!("{prefix}group:{}", g.uid);
        let layout = g.spec.layout.clone();
        let props = InspectorSplitProps { id: &id, g, prefix, key };
        let inner = self.inspector_split(&layout, &[], props, window, cx);
        div().flex_1().min_h_0().w_full().debug_selector(sel(id.clone())).child(inner).into_any_element()
    }

    /// One split (or pane) of [`inspector_group`](Self::inspector_group) at *path*.
    fn inspector_split(
        &mut self,
        split: &weave_view::group::Split,
        path: &[usize],
        props: InspectorSplitProps<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use weave_view::group::Split;
        match split {
            Split::Leaf(member) => self.inspector_member_pane(member, props, window, cx),
            Split::Split { horizontal, sizes, children } => {
                self.inspector_splitter(*horizontal, sizes, children, path, props, window, cx)
            }
        }
    }

    /// A member's pane: its title over its form.
    fn inspector_member_pane(
        &mut self,
        member: &str,
        props: InspectorSplitProps<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let InspectorSplitProps { id, prefix, key, .. } = props;
        let title =
            self.canvas.graph.nodes.get(member).map_or_else(|| member.to_string(), |n| n.title.clone());
        let member_prefix = format!("{prefix}{member}/");
        let mut rows = div().flex().flex_col().w_full().min_w_0().gap_1();
        for mut f in self.canvas.form(member).map(|f| f.fields).unwrap_or_default() {
            if let Some(name) = f.name.as_deref() {
                f.enabled &= !self.field_wired(member, name);
            }
            if let Some(row) = self.field_row(member, &f, &member_prefix, key, window, cx) {
                rows = rows.child(row);
            }
        }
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
            .child(self.panel_accented(member, rows))
            .into_any_element()
    }

    /// A split's restacking splitter, its children's panes in it.
    #[allow(clippy::too_many_arguments)]
    fn inspector_splitter(
        &mut self,
        horizontal: bool,
        sizes: &[i64],
        children: &[weave_view::group::Split],
        path: &[usize],
        props: InspectorSplitProps<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use weave_view::group::{GUTTER, natural};
        // A pane's least size: its form, under a caption row.
        let least: HashMap<String, (f64, f64)> = props
            .g
            .members
            .iter()
            .filter_map(|u| {
                self.canvas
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
            let pane = self.inspector_split(c, &p, props, window, cx);
            let stretch = sizes.get(i).copied().filter(|v| *v > 0).unwrap_or(1) as f32;
            s = s.pane(pane, stretch);
        }
        s.into_any_element()
    }

    /// One field of a node's form, drawn in the node's body the way the Qt
    /// node lays out its widgets: a caption and the kit widget, a row each.
    pub(crate) fn node_field(
        &mut self,
        uid: &str,
        f: &Field,
        g: RowGeometry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !f.visible {
            return None;
        }
        // A field that backs an input greys out while a wire feeds it.
        let wired = f.name.as_deref().is_some_and(|name| self.field_wired(uid, name));
        let mut f = f.clone();
        f.enabled &= !wired;
        let f = &f;
        let ext_renderer = self.extensions.control_arc(&f.kind);
        let fr = self.node_field_row(uid, f, g, ext_renderer.as_deref());
        let el = if let Some(renderer) = ext_renderer {
            let ctx = self.build_field_ctx(uid, f, "node", fr.z, cx);
            let built = renderer.build(&ctx, window, cx);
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
                    self.node_field_editor(uid, f, fr, window, cx)
                }
                Widget::Markdown
                | Widget::Code { .. }
                | Widget::List { .. }
                | Widget::Tree { .. }
                | Widget::Table { .. }
                | Widget::PermissionTree { .. }
                | Widget::Display {
                    format:
                        DisplayFormat::Markdown
                        | DisplayFormat::Code { .. }
                        | DisplayFormat::Diff
                        | DisplayFormat::Plot
                        | DisplayFormat::Table { .. },
                    ..
                } => self.node_field_tall(uid, f, fr, window, cx),
                _ => self.node_field_plain(uid, f, fr, cx),
            }
        };
        Some(el)
    }

    /// Field *f*'s row in node *uid*: rows grow with the central font size;
    /// a tall row also takes `extra`, its share of a sized node's room
    /// beyond its form.
    fn node_field_row(
        &self,
        uid: &str,
        f: &Field,
        g: RowGeometry,
        ext: Option<&dyn weave_gpui_ext::ControlRenderer>,
    ) -> FieldRow {
        let RowGeometry { zoom: z, extra, column } = g;
        let key = f.name.clone().unwrap_or_else(|| f.kind.clone());
        let id = format!("node-field:{uid}:{key}");
        let row_sz = ext.map_or_else(|| f.row_size(), |r| r.row_size(f));
        let fs = self.font_scale;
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
            .text_size(px(12.0 * z * self.font_scale))
            .text_color(hsla(self.theme.body_text))
            .debug_selector(sel(id.clone()));
        FieldRow { id, row, column, tall: px(tall_h - 6.0 * fs * z), z, fs }
    }

    /// An editable number, text or path field.
    fn node_field_editor(
        &mut self,
        uid: &str,
        f: &Field,
        fr: FieldRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let FieldRow { id, row, column, tall, .. } = fr;
        let control = match &f.widget {
            Widget::Text { multiline: true, .. } => {
                let area = self.text_area_box(format!("{id}:input"), uid, f, "node", tall, window, cx);
                return with_caption(row.items_start(), f, column)
                    .child(div().flex_1().min_w_0().child(area))
                    .into_any_element();
            }
            Widget::Path { .. } => {
                let path = self.path_field(&id, uid, f, "node", window, cx);
                return with_caption(row, f, column).child(path).into_any_element();
            }
            Widget::Text { .. } => {
                let state = self.input_for(uid, f, "node", window, cx);
                self.line_edit(format!("{id}:edit"), &state, f.enabled, cx).fill().into_any_element()
            }
            _ => self.spin_box(format!("{id}:spin"), uid, f, "node", window, cx).into_any_element(),
        };
        with_caption(row, f, column).child(control_box(format!("{id}:input"), control)).into_any_element()
    }

    /// A tall field: markdown, code, a plot, a list, or an item view (tree,
    /// table or permissions), under its caption.
    fn node_field_tall(
        &mut self,
        uid: &str,
        f: &Field,
        fr: FieldRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let FieldRow { id, row, column, tall: h, .. } = fr;
        let body = match &f.widget {
            Widget::Markdown | Widget::Display { format: DisplayFormat::Markdown, .. } => {
                self.markdown_box(format!("{id}:markdown"), uid, f, "node", Some(h), cx).into_any_element()
            }
            Widget::Code { .. }
            | Widget::Display { format: DisplayFormat::Code { .. } | DisplayFormat::Diff, .. } => {
                self.code_box(format!("{id}:code"), uid, f, "node", h, window, cx).into_any_element()
            }
            Widget::Display { format: DisplayFormat::Plot, .. } => {
                self.plot_box(format!("{id}:plot"), f, h, cx).into_any_element()
            }
            Widget::List { .. } => {
                self.list_box(format!("{id}:list"), uid, f, "node", h, window, cx).into_any_element()
            }
            _ => self.item_box(format!("{id}:items"), uid, f, "node", h, window, cx).into_any_element(),
        };
        with_caption(row.items_start(), f, column)
            .child(div().flex_1().min_w_0().child(body))
            .into_any_element()
    }

    /// The other fields: a separator, choice, check box, button, progress
    /// bar or heading, a read-only value, or a control nothing here draws.
    fn node_field_plain(&mut self, uid: &str, f: &Field, fr: FieldRow, cx: &mut Context<Self>) -> AnyElement {
        let FieldRow { id, row, column, z, fs, .. } = fr;
        let muted = hsla(mix_rgb(self.theme.body_text, self.theme.body_bg, 0.55, 255));
        match &f.widget {
            Widget::Separator => {
                self.ensure_lace(cx);
                div()
                    .h(px((SEPARATOR_ROW as f32) * fs * z))
                    .w_full()
                    .flex()
                    .items_center()
                    .child(Separator::horizontal())
                    .into_any_element()
            }
            Widget::Choice { items } => {
                // It fills a row sized in rems, so it zooms with the node,
                // as the spin box does.
                let combo = self.combo_box(format!("{id}:combo"), uid, f, items, cx).fill();
                with_caption(row, f, column)
                    .child(control_box(format!("{id}:select"), combo))
                    .into_any_element()
            }
            Widget::Bool { text } => {
                let check = self.check_box(format!("{id}:toggle"), uid, f, text, cx);
                with_caption(row, f, column)
                    .child(div().debug_selector(sel(format!("{id}:toggle"))).child(check))
                    .into_any_element()
            }
            Widget::Action { .. } => row.child(self.node_field_button(uid, f, &id, cx)).into_any_element(),
            Widget::Progress => {
                self.ensure_lace(cx);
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
                let kind_label = if weave_view::form::is_extension_control_kind(&f.kind) {
                    f.kind.as_str()
                } else {
                    class.as_str()
                };
                let fb = self.extensions.resolve_control_or_fallback(kind_label, &f.value);
                with_caption(row, f, column)
                    .child(div().flex_1().min_w_0().child(fb.build_element(muted, &id)))
                    .into_any_element()
            }
            // Read-only values (a disabled spin box, a display): the
            // caption in its column, the value muted in the field's.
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

    /// An action field's push button, pressing the node's action.
    fn node_field_button(&mut self, uid: &str, f: &Field, id: &str, cx: &mut Context<Self>) -> gpui_kit::Div {
        let name = f.name.clone().unwrap_or_else(|| f.kind.clone());
        let uid_s = uid.to_string();
        let handle = cx.entity().downgrade();
        control_box(
            format!("{id}:press"),
            self.push_button(format!("{id}:press"), &f.caption_text(), f.enabled, cx).fill().on_click(
                move |_, cx| {
                    let (u, n) = (uid_s.clone(), name.clone());
                    let _ = handle.update(cx, |w, cx| w.press(&u, &n, cx));
                },
            ),
        )
    }

    pub fn press(&mut self, uid: &str, name: &str, cx: &mut Context<Self>) {
        let r = self.canvas.client.call("node.press", json!({"uid": uid, "action": name}));
        self.report(r);
        let r = self.canvas.sync();
        self.report(r);
        cx.notify();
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
}

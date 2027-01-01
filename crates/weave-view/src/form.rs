// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Node forms from control-schema rows: the non-Qt half of R7.
//!
//! A node's body (and its dock mirror) is built from its declaration's
//! control rows (`weave-declaration-2`, `controls`) -- the rows Python's
//! `weave.widgetcore.spec_render` turns into Qt widgets. [`Form`] reads the
//! same rows into toolkit-free fields with exactly what the Qt renderer
//! gives each widget: range, step, decimals, items, caption, tooltip, the
//! initial value as the widget holds it, and which rows the `show_when`
//! rules show. A shell draws the fields; [`Form::render_json`] is the
//! parity record a test compares with the Qt widgets.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use serde_json::{Value as J, json};
use weave_component::buttons::{self, Tone};

use crate::geometry::RowSize;
use crate::graph::ParamView;
use crate::permissions::{Scope, entries_of, modes_of};

/// What the Qt renderer counts a progress bar in (``PROGRESS_STEPS``).
pub const PROGRESS_STEPS: i64 = 1000;

/// A row's widget and what it is built with.
#[derive(Clone, Debug, PartialEq)]
pub enum Widget {
    Float {
        decimals: u32,
        minimum: f64,
        maximum: f64,
        step: f64,
        suffix: String,
    },
    Int {
        minimum: i64,
        maximum: i64,
        step: i64,
        suffix: String,
    },
    Bool {
        text: String,
    },
    /// Items as shown and stored: `data` is `None` for a bare-string
    /// option (the widget reads back its text).
    Choice {
        items: Vec<(String, Option<J>)>,
    },
    /// A text field; `multiline` is a box of several lines (Enter starts a
    /// new line) rather than one line.
    Text {
        placeholder: String,
        multiline: bool,
    },
    /// A text field with a button that opens the system's file dialog:
    /// `mode` is `file`, `folder` or `save_file`; `filters` are Qt's
    /// (`"Images (*.png *.jpg)"`). With a `history` (`Path(history=N)`)
    /// the field also offers its `recent` paths, newest first, which the
    /// node keeps (`param.remember`).
    Path {
        mode: String,
        filters: Vec<String>,
        placeholder: String,
        history: usize,
        recent: Vec<String>,
    },
    /// Markdown text: shown rendered, edited as its source.
    Markdown,
    /// Source code in an editor, highlighted as `language` where the front
    /// end can.
    Code {
        language: String,
    },
    /// A pick out of a tree of items (the picked value), or with
    /// `checkable` ticks (the ticked values, in tree order).
    Tree {
        items: Vec<TreeItem>,
        checkable: bool,
    },
    /// Rows of values under `columns` (the value: the rows).
    Table {
        columns: Vec<String>,
        editable: bool,
    },
    /// An ordered list of text items (the value: the strings), added from
    /// a field showing `placeholder`, removed, moved and edited in place
    /// when `editable`. A `browse` of `file` or `folder` also adds the
    /// path picked in that dialog (empty: typed only).
    List {
        placeholder: String,
        editable: bool,
        browse: String,
    },
    /// Paths under the `scope`'s roots, each with an access mode (the
    /// value: the rules, `[{"path", "mode"}]`, see [`crate::permissions`]).
    /// The node sets the scope with a display of the control's own name;
    /// the shell lists folders through the host (`fs.list`).
    PermissionTree {
        scope: Scope,
    },
    /// A read-only readout, shown as its `format` says (only a plain one
    /// can be muted). A plain one shows `lines` lines (1 to 4).
    Display {
        muted: bool,
        format: DisplayFormat,
        lines: u32,
    },
    Progress,
    /// A button; with `icon_only` it shows its icon alone.
    Action {
        enabled: bool,
        icon: Option<String>,
        tone: Option<Tone>,
        icon_only: bool,
    },
    Separator,
    Heading {
        text: String,
    },
    /// A dynamic node's controls go here; the node's shape says what they are.
    Dynamic,
    /// A widget with no declared kind (a probed Qt widget, `"widget"`, or a
    /// kind this renderer does not know): shown by name, not editable.
    Opaque {
        class: String,
    },
}

impl Widget {
    /// How tall this widget's row is; an extension's says so itself.
    fn row_size(&self) -> RowSize {
        match self {
            Widget::Separator => RowSize::Separator,
            Widget::Heading { .. } => RowSize::Heading,
            Widget::Markdown
            | Widget::Code { .. }
            | Widget::Tree { .. }
            | Widget::Table { .. }
            | Widget::List { .. }
            | Widget::PermissionTree { .. }
            | Widget::Text { multiline: true, .. } => RowSize::Tall,
            Widget::Display { format, .. } if *format != DisplayFormat::Plain => RowSize::Tall,
            Widget::Display { lines, .. } if *lines > 1 => RowSize::Lines(*lines),
            Widget::Display { .. } | Widget::Bool { .. } => RowSize::Text,
            Widget::Float { .. } | Widget::Int { .. } | Widget::Text { .. } | Widget::Path { .. } => {
                RowSize::Typed
            }
            _ => RowSize::Field,
        }
    }
}

/// How a [`Widget::Display`] shows its text (`DISPLAY_FORMATS`).
#[derive(Clone, Debug, PartialEq)]
pub enum DisplayFormat {
    /// As it is: a label.
    Plain,
    /// Rendered as Markdown.
    Markdown,
    /// A source listing in `language`.
    Code { language: String },
    /// A unified diff, added and removed lines marked.
    Diff,
    /// A read-only table: the value is `{"columns", "rows"}` or bare rows
    /// under the declared `columns`.
    Table { columns: Vec<String> },
    /// Line series, as Qt's `ThemeAwarePlotWidget` draws them: the value
    /// is `{"x", "ys"}` or one series as a bare list (see [`plot_series`]).
    Plot,
    /// A structured chart (`weave_protocol::chart::ChartData`).
    Chart,
}

/// One item of a [`Widget::Tree`].
#[derive(Clone, Debug, PartialEq)]
pub struct TreeItem {
    pub label: String,
    pub value: J,
    /// What it means.
    pub doc: String,
    pub children: Vec<TreeItem>,
    /// Its own settings, as control rows.
    pub settings: Vec<J>,
}

/// The name option *value* has in the control that keeps its settings.
pub fn option_key(value: &J) -> String {
    value.as_str().map_or_else(|| py_str(value), str::to_string)
}

impl TreeItem {
    fn parse(row: &J) -> TreeItem {
        let label = match &row["label"] {
            J::String(s) => s.clone(),
            J::Null => String::new(),
            other => py_str(other),
        };
        let value = row.get("value").cloned().unwrap_or_else(|| J::String(label.clone()));
        let children =
            row.get("children").and_then(J::as_array).map(|c| c.iter().map(TreeItem::parse).collect());
        let settings = row.get("settings").and_then(J::as_array).cloned().unwrap_or_default();
        TreeItem { label, value, doc: st(row, "doc"), children: children.unwrap_or_default(), settings }
    }

    /// As a schema row (a leaf has no `children`).
    pub fn to_json(&self) -> J {
        let mut o = json!({"label": self.label, "value": self.value});
        if !self.children.is_empty() {
            o["children"] = J::Array(self.children.iter().map(TreeItem::to_json).collect());
        }
        if !self.settings.is_empty() {
            o["settings"] = J::Array(self.settings.clone());
        }
        o
    }

    /// Every item, depth first in tree order.
    pub fn walk<'a>(items: &'a [TreeItem], out: &mut Vec<&'a TreeItem>) {
        for item in items {
            out.push(item);
            TreeItem::walk(&item.children, out);
        }
    }
}

/// Which of *items* are ticked when *ticked* values are: a listed leaf, and
/// everything under a listed parent; a parent is ticked when all its
/// children are (Qt's auto-tristate). Depth first, in tree order.
pub fn tree_ticks(items: &[TreeItem], ticked: &[J]) -> Vec<bool> {
    fn go(items: &[TreeItem], ticked: &[J], forced: bool, out: &mut Vec<bool>) -> bool {
        let mut all = true;
        for item in items {
            let at = out.len();
            out.push(false);
            let forced = forced || ticked.contains(&item.value);
            let on = if item.children.is_empty() { forced } else { go(&item.children, ticked, forced, out) };
            out[at] = on;
            all &= on;
        }
        all
    }
    let mut out = Vec::new();
    go(items, ticked, false, &mut out);
    out
}

/// `(columns, rows)` of a table value: bare rows under *columns*, or a
/// `{"columns", "rows"}` object whose columns win; every row padded with
/// nulls (and the columns with blanks) to the widest, as Qt's table is.
pub fn table_parts(value: &J, columns: &[String]) -> (Vec<String>, Vec<Vec<J>>) {
    let (mut cols, rows) = match value {
        J::Object(o) => (
            o.get("columns")
                .and_then(J::as_array)
                .map(|c| c.iter().map(|c| c.as_str().map_or_else(|| py_str(c), str::to_string)).collect())
                .unwrap_or_else(|| columns.to_vec()),
            o.get("rows").cloned().unwrap_or(J::Null),
        ),
        other => (columns.to_vec(), other.clone()),
    };
    let mut rows: Vec<Vec<J>> = match rows {
        J::Array(rows) => rows.into_iter().map(|r| if let J::Array(r) = r { r } else { vec![r] }).collect(),
        _ => Vec::new(),
    };
    let width = rows.iter().map(Vec::len).chain([cols.len()]).max().unwrap_or(0);
    for r in &mut rows {
        r.resize(width, J::Null);
    }
    cols.resize(width, String::new());
    (cols, rows)
}

impl DisplayFormat {
    /// The format's name in a control-schema row.
    pub fn name(&self) -> &'static str {
        match self {
            DisplayFormat::Plain => "plain",
            DisplayFormat::Markdown => "markdown",
            DisplayFormat::Code { .. } => "code",
            DisplayFormat::Diff => "diff",
            DisplayFormat::Table { .. } => "table",
            DisplayFormat::Plot => "plot",
            DisplayFormat::Chart => "chart",
        }
    }
}

/// True for vendor extension control kinds of the form `x-<vendor>.<kind>`,
/// where `<vendor>` and `<kind>` start with `[a-z]` and contain only `[a-z0-9_-]`.
///
/// One definition, in `weave-protocol`: the engine's declaration reader, the
/// guest SDK and this form builder classify a control with the same function.
/// It is `weave-protocol` and not `weave-core` on purpose — a form is drawn
/// without an engine, and a `wasm32` guest build must not pull one in.
pub use weave_protocol::is_extension_control_kind;

/// One column offered by a `text` or `list` control with `columns_of`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnChoice {
    pub name: String,
    pub dtype: String,
}

impl ColumnChoice {
    /// Parse a display payload (`[{"name", "type"}]` or `["a", "b"]`).
    /// `null` clears the list (`None`); an empty array means a table ran
    /// with zero columns (`Some(vec![])`).
    pub fn parse_list(value: &J) -> Option<Vec<ColumnChoice>> {
        let items = value.as_array()?;
        Some(
            items
                .iter()
                .filter_map(|item| match item {
                    J::String(s) => Some(ColumnChoice { name: s.clone(), dtype: String::new() }),
                    J::Object(o) => {
                        let name = o.get("name")?.as_str()?.to_string();
                        let dtype = o.get("type").and_then(J::as_str).unwrap_or_default().to_string();
                        Some(ColumnChoice { name, dtype })
                    }
                    _ => None,
                })
                .collect(),
        )
    }

    pub fn to_json(&self) -> J {
        json!({"name": self.name, "type": self.dtype})
    }
}

/// One row of a form.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: Option<String>,
    pub kind: String,
    /// The form's caption ("Label:"), or `None` for a full-width row.
    pub caption: Option<String>,
    pub label: Option<String>,
    /// The caption stands above a tall widget, which has the whole width.
    pub label_above: bool,
    pub tooltip: String,
    pub role: String,
    pub datatype: String,
    pub widget: Widget,
    /// The value as the widget holds it (a choice: its index; progress: steps).
    pub value: J,
    pub enabled: bool,
    pub visible: bool,
    pub debounce_ms: u64,
    pub show_when: Option<(String, Vec<J>)>,
    /// Table input name whose columns populate this `text` or `list` control.
    pub columns_of: Option<String>,
    /// Columns reported by the node display for a `columns_of` control:
    /// `None` when no table has run yet, `Some(cols)` when one has.
    pub column_choices: Option<Arc<Vec<ColumnChoice>>>,
    /// Precomputed set of column names for O(1) missing-column checks.
    pub column_name_set: Option<Arc<HashSet<String>>>,
    /// The control that keeps the settings of this tree's options.
    pub settings_in: Option<String>,
    /// Full control-schema row for `x-<vendor>.<kind>` extension controls.
    pub schema: Option<J>,
    /// How an extension control is drawn from the node's other controls,
    /// when its `view` can be used.
    pub component: Option<std::sync::Arc<weave_component::View>>,
    /// A component shows it: it has no row of its own.
    pub owned: bool,
    /// The icon buttons after this one on its line ([`ICONS_IN_LINE`]).
    pub line: Vec<Field>,
    /// An icon button on the line of the one before it.
    pub in_line: bool,
}

/// The most icon buttons on one line.
pub const ICONS_IN_LINE: usize = 8;

impl Field {
    /// Whether this field chooses one or more columns from a table input.
    pub fn is_column_chooser(&self) -> bool {
        self.columns_of.is_some()
            && matches!(self.widget, Widget::Text { multiline: false, .. } | Widget::List { .. })
    }

    /// Whether this field is a multiline formula input checked against a table's columns.
    pub fn is_formula_field(&self) -> bool {
        self.columns_of.is_some() && matches!(self.widget, Widget::Text { multiline: true, .. })
    }

    /// Error/warning message when the saved column or key *name* is not in
    /// the connected data. Returns `None` when no table has run yet, when *name* is empty,
    /// or when the data has it.
    pub fn missing_column_message(&self, name: &str) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        let names = self.column_name_set.as_ref()?;
        let input = self.columns_of.as_deref().unwrap_or_default();
        (!names.contains(name)).then(|| format!("\"{name}\" is not in \"{input}\"."))
    }

    /// Whether it is drawn as a row of the form.
    pub fn has_row(&self) -> bool {
        self.visible && !self.owned && !self.in_line
    }

    /// Whether it is a button that shows its icon alone.
    pub fn is_icon_button(&self) -> bool {
        matches!(self.widget, Widget::Action { icon_only: true, .. })
    }

    /// A button's icon and what its colour says: what its row names, and for
    /// the rest what a button of its label has.
    pub fn button_look(&self) -> Option<(String, Tone)> {
        let Widget::Action { icon, tone, icon_only, .. } = &self.widget else { return None };
        let known = buttons::of_label(&self.caption_text(), *icon_only);
        let stem = icon.clone().or_else(|| known.map(|b| b.icon.to_string()))?;
        // An icon of its own is not in the colour of another's meaning.
        let usual = known.filter(|_| icon.is_none()).map_or(Tone::Neutral, |b| b.tone);
        Some((stem, tone.unwrap_or(usual)))
    }

    pub fn is_value(&self) -> bool {
        matches!(
            self.widget,
            Widget::Float { .. }
                | Widget::Int { .. }
                | Widget::Bool { .. }
                | Widget::Choice { .. }
                | Widget::Text { .. }
                | Widget::Path { .. }
                | Widget::Markdown
                | Widget::Code { .. }
                | Widget::Tree { .. }
                | Widget::Table { .. }
                | Widget::List { .. }
                | Widget::PermissionTree { .. }
        ) || (matches!(self.widget, Widget::Opaque { .. })
            && is_extension_control_kind(&self.kind)
            && !matches!(self.role.as_str(), "DISPLAY" | "ACTION"))
    }

    /// How tall the row is drawn on a node: a Markdown or code editor or
    /// view is a tall box, as Qt's `MarkdownWidget` and `CodeWidget` are.
    pub fn row_size(&self) -> RowSize {
        match &self.widget {
            Widget::Opaque { .. } if is_extension_control_kind(&self.kind) => {
                let tall = self.schema.as_ref().is_some_and(|s| {
                    s.get("tall").and_then(J::as_bool) == Some(true)
                        || s.get("size").and_then(J::as_str) == Some("tall")
                });
                if tall { RowSize::Tall } else { RowSize::Field }
            }
            _ if self.label_above => RowSize::TallLabelled,
            widget => widget.row_size(),
        }
    }

    /// The definition-level value this widget value stands for (what a
    /// `param.set` sends): a choice's option, a progress fraction.
    pub fn param_value(&self, widget_value: &J) -> J {
        match &self.widget {
            Widget::Choice { items } => {
                let i = widget_value.as_i64().unwrap_or(-1);
                match items.get(i.max(0) as usize).filter(|_| i >= 0) {
                    Some((text, None)) => J::String(text.clone()),
                    Some((_, Some(data))) => data.clone(),
                    None => J::Null,
                }
            }
            Widget::Progress => json!(widget_value.as_f64().unwrap_or(0.0) / PROGRESS_STEPS as f64),
            _ => widget_value.clone(),
        }
    }

    /// A definition-level value as this widget holds it (the inverse of
    /// [`Field::param_value`]); Qt's clamping and rounding included.
    pub fn widget_value(&self, value: &J) -> J {
        match &self.widget {
            Widget::Float { decimals, minimum, maximum, .. } => {
                let v = value.as_f64().unwrap_or(0.0).clamp(*minimum, maximum.max(*minimum));
                let scale = 10f64.powi(*decimals as i32);
                json!((v * scale).round() / scale)
            }
            Widget::Int { minimum, maximum, .. } => {
                let v = value.as_f64().map(|f| f as i64).or_else(|| value.as_i64()).unwrap_or(0);
                json!(v.clamp(*minimum, (*maximum).max(*minimum)))
            }
            Widget::Bool { .. } => json!(truthy(value)),
            Widget::Choice { items } => {
                let index = items.iter().position(|(text, data)| match data {
                    Some(d) => d == value,
                    None => value.as_str() == Some(text.as_str()),
                });
                json!(index.map_or(if items.is_empty() { -1 } else { 0 }, |i| i as i64))
            }
            Widget::Text { .. } | Widget::Path { .. } | Widget::Markdown | Widget::Code { .. } => {
                J::String(match value {
                    J::Null => String::new(),
                    J::String(s) => s.clone(),
                    other => py_str(other),
                })
            }
            Widget::Tree { items, checkable: true } => {
                let ticked = value.as_array().cloned().unwrap_or_default();
                let mut all = Vec::new();
                TreeItem::walk(items, &mut all);
                let ticks = tree_ticks(items, &ticked);
                J::Array(all.iter().zip(ticks).filter(|(_, on)| *on).map(|(i, _)| i.value.clone()).collect())
            }
            Widget::Tree { items, checkable: false } => {
                let mut all = Vec::new();
                TreeItem::walk(items, &mut all);
                if all.iter().any(|i| &i.value == value) { value.clone() } else { J::Null }
            }
            Widget::Table { columns, .. } => {
                J::Array(table_parts(value, columns).1.into_iter().map(J::Array).collect())
            }
            // Qt's list takes a list (anything else: none, or one item)
            // and holds each item as `str(item)` ("" for none).
            Widget::List { .. } => J::Array(list_items(value).into_iter().map(J::String).collect()),
            // The rules, cleaned and sorted by path (Qt's model holds a
            // `{path: mode}` map and hands it back sorted).
            Widget::PermissionTree { .. } => entries_of(&modes_of(value)),
            // An array described by its size stays so: its cells are read
            // by window (`node.table`), never held here.
            Widget::Display { format: DisplayFormat::Table { .. }, .. } if value.get("$table").is_some() => {
                value.clone()
            }
            Widget::Display { format: DisplayFormat::Table { columns }, .. } => {
                let (columns, rows) = table_parts(value, columns);
                json!({"columns": columns, "rows": rows})
            }
            // The data as given (none: no series); `plot_series` reads it.
            Widget::Display { format: DisplayFormat::Plot, .. } => {
                if value.is_object() || value.is_array() {
                    value.clone()
                } else {
                    J::Null
                }
            }
            // Keep the raw value (except null) so invalid payloads show an error
            // in place of the chart instead of disappearing silently.
            Widget::Display { format: DisplayFormat::Chart, .. } => value.clone(),
            // Qt's Markdown and code views take `str(value or "")`.
            Widget::Display { format, .. } if *format != DisplayFormat::Plain && !truthy(value) => {
                J::String(String::new())
            }
            Widget::Display { .. } => J::String(py_str(value)),
            Widget::Progress => {
                let f = value.as_f64().unwrap_or(0.0).clamp(0.0, 1.0);
                json!((f * PROGRESS_STEPS as f64).round() as i64)
            }
            Widget::Opaque { .. } if is_extension_control_kind(&self.kind) => value.clone(),
            Widget::Action { .. }
            | Widget::Separator
            | Widget::Heading { .. }
            | Widget::Dynamic
            | Widget::Opaque { .. } => J::Null,
        }
    }
}

fn truthy(v: &J) -> bool {
    match v {
        J::Null => false,
        J::Bool(b) => *b,
        J::Number(n) => n.as_f64() != Some(0.0),
        J::String(s) => !s.is_empty(),
        J::Array(a) => !a.is_empty(),
        J::Object(o) => !o.is_empty(),
    }
}

/// A float as Python's `repr` writes it (`1.0`, `1e-05`, `1e+16`).
pub fn py_float(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    // The shortest digits that round-trip, and the decimal exponent.
    let sci = format!("{:e}", x.abs());
    let (mantissa, exp) = sci.split_once('e').expect("LowerExp has an exponent");
    let exp: i32 = exp.parse().expect("an integer exponent");
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let sign = if x < 0.0 { "-" } else { "" };
    if (-4..16).contains(&exp) {
        let n = digits.len() as i32;
        let body = if exp >= n - 1 {
            format!("{digits}{}.0", "0".repeat((exp - n + 1) as usize))
        } else if exp >= 0 {
            let (a, b) = digits.split_at((exp + 1) as usize);
            format!("{a}.{b}")
        } else {
            format!("0.{}{digits}", "0".repeat((-exp - 1) as usize))
        };
        format!("{sign}{body}")
    } else {
        let (first, rest) = digits.split_at(1);
        let m = if rest.is_empty() { first.to_string() } else { format!("{first}.{rest}") };
        format!("{sign}{m}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
    }
}

/// A JSON value as Python's `str` writes the value it stands for.
pub fn py_str(v: &J) -> String {
    fn repr(v: &J) -> String {
        match v {
            J::String(s) => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'")),
            other => py_str(other),
        }
    }
    match v {
        J::Null => "None".into(),
        J::Bool(true) => "True".into(),
        J::Bool(false) => "False".into(),
        J::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => i.to_string(),
            (None, Some(u)) => u.to_string(),
            _ => py_float(n.as_f64().unwrap_or(0.0)),
        },
        J::String(s) => s.clone(),
        J::Array(a) => format!("[{}]", a.iter().map(repr).collect::<Vec<_>>().join(", ")),
        J::Object(o) => {
            format!(
                "{{{}}}",
                o.iter().map(|(k, v)| format!("'{k}': {}", repr(v))).collect::<Vec<_>>().join(", ")
            )
        }
    }
}

fn st(row: &J, key: &str) -> String {
    row.get(key).and_then(J::as_str).unwrap_or_default().to_string()
}

/// The `(x, y)` points of each line a plot display draws, as Qt's
/// `ThemeAwarePlotWidget` does: `{"x", "ys"}` draws each series against
/// `x` when it is as long, else against its index (an empty series draws
/// nothing); a bare list of numbers is one series against its index;
/// anything else (none included) is no series. A non-number is NaN.
pub fn plot_series(value: &J) -> Vec<(Vec<f64>, Vec<f64>)> {
    let numbers = |v: &J| -> Vec<f64> {
        v.as_array().map(|a| a.iter().map(|n| n.as_f64().unwrap_or(f64::NAN)).collect()).unwrap_or_default()
    };
    let index = |n: usize| (0..n).map(|i| i as f64).collect::<Vec<f64>>();
    match value {
        J::Object(o) if o.contains_key("ys") => {
            let x = o.get("x").filter(|x| x.is_array()).map(numbers);
            let ys = o.get("ys").and_then(J::as_array).cloned().unwrap_or_default();
            ys.iter()
                .map(|y| {
                    let y = numbers(y);
                    match &x {
                        Some(x) if x.len() == y.len() => (x.clone(), y),
                        _ => (index(y.len()), y),
                    }
                })
                .collect()
        }
        J::Array(a) if !a.is_empty() && a.iter().all(J::is_number) => {
            let y = numbers(value);
            vec![(index(y.len()), y)]
        }
        _ => Vec::new(),
    }
}

/// A list value's items as Qt's list holds them: each `str(item)`, none
/// as `""`; a value that is not a list is no items (null) or one.
pub fn list_items(value: &J) -> Vec<String> {
    let text = |v: &J| match v {
        J::Null => String::new(),
        J::String(s) => s.clone(),
        other => py_str(other),
    };
    match value {
        J::Array(items) => items.iter().map(text).collect(),
        J::Null => Vec::new(),
        other => vec![text(other)],
    }
}

/// A row's list of strings under *key* (none: empty).
fn strings(row: &J, key: &str) -> Vec<String> {
    row.get(key)
        .and_then(J::as_array)
        .map(|v| v.iter().map(|s| s.as_str().map_or_else(|| py_str(s), str::to_string)).collect())
        .unwrap_or_default()
}

/// A code row's language: `python` when it names none.
fn language(row: &J) -> String {
    row.get("language").and_then(J::as_str).filter(|l| !l.is_empty()).unwrap_or("python").to_string()
}

fn num(row: &J, key: &str, default: f64) -> f64 {
    row.get(key).and_then(J::as_f64).unwrap_or(default)
}

/// A row's boolean under *key* (*default* when it has none).
fn flag(row: &J, key: &str, default: bool) -> bool {
    row.get(key).and_then(J::as_bool).unwrap_or(default)
}

/// A float row's spin box. Qt's spin box rounds its range to its decimals
/// (±2π at four decimals is ±6.2832), so a value can't go past what it shows.
fn float_widget(row: &J) -> Widget {
    let decimals = row.get("decimals").and_then(J::as_u64).unwrap_or(3) as u32;
    let scale = 10f64.powi(decimals as i32);
    let round = |v: f64| (v * scale).round() / scale;
    Widget::Float {
        decimals,
        minimum: round(num(row, "minimum", -1e9)),
        maximum: round(num(row, "maximum", 1e9)),
        step: num(row, "step", 1.0),
        suffix: st(row, "suffix"),
    }
}

fn int_widget(row: &J) -> Widget {
    Widget::Int {
        minimum: num(row, "minimum", -2_147_483_647.0) as i64,
        maximum: num(row, "maximum", 2_147_483_647.0) as i64,
        step: num(row, "step", 1.0) as i64,
        suffix: st(row, "suffix"),
    }
}

fn bool_widget(row: &J) -> Widget {
    Widget::Bool { text: st(row, "text") }
}

/// A choice row's items: each option's label, and its value unless its
/// `option_pairs` entry says it has none.
fn choice_widget(row: &J) -> Widget {
    let options = row.get("options").and_then(J::as_array).cloned().unwrap_or_default();
    let pairs: Vec<bool> = row
        .get("option_pairs")
        .and_then(J::as_array)
        .map(|p| p.iter().map(|b| b.as_bool().unwrap_or(true)).collect())
        .unwrap_or_else(|| vec![true; options.len()]);
    let item = |(o, pair): (&J, &bool)| {
        let label = match &o["label"] {
            J::String(s) => s.clone(),
            other => py_str(other),
        };
        (label, if *pair { Some(o["value"].clone()) } else { None })
    };
    Widget::Choice {
        items: options.iter().zip(pairs.iter().chain(std::iter::repeat(&true))).map(item).collect(),
    }
}

fn text_widget(row: &J) -> Widget {
    Widget::Text { placeholder: st(row, "placeholder"), multiline: flag(row, "multiline", false) }
}

fn path_widget(row: &J) -> Widget {
    Widget::Path {
        mode: row.get("mode").and_then(J::as_str).unwrap_or("file").to_string(),
        filters: row
            .get("filters")
            .and_then(J::as_array)
            .map(|f| f.iter().filter_map(J::as_str).map(str::to_string).collect())
            .unwrap_or_default(),
        placeholder: st(row, "placeholder"),
        history: row.get("history").and_then(J::as_u64).unwrap_or(0) as usize,
        recent: Vec::new(),
    }
}

fn code_widget(row: &J) -> Widget {
    Widget::Code { language: language(row) }
}

fn tree_widget(row: &J) -> Widget {
    Widget::Tree {
        items: row
            .get("options")
            .and_then(J::as_array)
            .map(|o| o.iter().map(TreeItem::parse).collect())
            .unwrap_or_default(),
        checkable: flag(row, "checkable", false),
    }
}

fn table_widget(row: &J) -> Widget {
    Widget::Table { columns: strings(row, "columns"), editable: flag(row, "editable", true) }
}

fn list_widget(row: &J) -> Widget {
    Widget::List {
        placeholder: st(row, "placeholder"),
        editable: flag(row, "editable", true),
        browse: st(row, "mode"),
    }
}

/// The kind of the separator the renderer adds above a plain status: it is
/// drawn and measured, but never saved or recorded.
pub const STATUS_LINE: &str = "status-line";

/// Whether *f* is more than a separator or a heading.
fn is_row(f: &Field) -> bool {
    !matches!(f.widget, Widget::Separator | Widget::Heading { .. })
}

/// Whether a collapsible section stands in *f*'s row.
fn is_section(f: &Field) -> bool {
    let root = f.component.as_ref().map(|view| &view.root.kind);
    matches!(root, Some(weave_component::PartKind::Section { .. }))
}

/// A display row: its format, and whether a plain one is muted.
fn display_widget(row: &J) -> Widget {
    let format = match row.get("format").and_then(J::as_str) {
        Some("markdown") => DisplayFormat::Markdown,
        Some("code") => DisplayFormat::Code { language: language(row) },
        Some("diff") => DisplayFormat::Diff,
        Some("table") => DisplayFormat::Table { columns: strings(row, "columns") },
        Some("plot") => DisplayFormat::Plot,
        Some("chart") => DisplayFormat::Chart,
        _ => DisplayFormat::Plain,
    };
    let plain = format == DisplayFormat::Plain;
    let lines = if plain { row.get("lines").and_then(J::as_i64).unwrap_or(1).clamp(1, 4) as u32 } else { 1 };
    Widget::Display { muted: plain && flag(row, "muted", true), format, lines }
}

fn action_widget(row: &J) -> Widget {
    let text = |key: &str| row.get(key).and_then(J::as_str).filter(|s| !s.is_empty());
    Widget::Action {
        enabled: flag(row, "enabled", true),
        icon: text("icon").map(str::to_string),
        tone: text("tone").and_then(Tone::parse),
        icon_only: flag(row, "icon_only", false),
    }
}

fn heading_widget(row: &J) -> Widget {
    Widget::Heading { text: st(row, "text") }
}

/// Builds one kind of control row's widget.
type WidgetBuilder = fn(&J) -> Widget;

/// Each built-in control kind's widget builder.
const WIDGETS: &[(&str, WidgetBuilder)] = &[
    ("float", float_widget),
    ("int", int_widget),
    ("bool", bool_widget),
    ("choice", choice_widget),
    ("text", text_widget),
    ("path", path_widget),
    ("markdown", |_| Widget::Markdown),
    ("code", code_widget),
    ("tree", tree_widget),
    ("table", table_widget),
    ("list", list_widget),
    ("permission_tree", |_| Widget::PermissionTree { scope: Scope::default() }),
    ("display", display_widget),
    ("progress", |_| Widget::Progress),
    ("action", action_widget),
    ("heading", heading_widget),
    ("dynamic", |_| Widget::Dynamic),
    ("separator", |_| Widget::Separator),
];

/// The widget a row of *kind* shows: a built-in kind's, else an opaque one
/// named for its widget class.
fn widget(kind: &str, row: &J) -> Widget {
    match WIDGETS.iter().find(|(k, _)| *k == kind) {
        Some((_, build)) => build(row),
        None => Widget::Opaque { class: row.get("widget").and_then(J::as_str).unwrap_or(kind).to_string() },
    }
}

/// A field's caption, `"Label:"`: only a named row with a label shows one,
/// and not an action (built-in or extension).
fn caption(name: &Option<String>, label: Option<&str>, kind: &str, ext: bool, role: &str) -> Option<String> {
    match (name, label) {
        (Some(_), Some(label)) if kind != "action" && !(ext && role == "ACTION") => Some(format!("{label}:")),
        _ => None,
    }
}

/// A row's default as its widget starts from.
fn default_value(widget: &Widget, row: &J) -> J {
    match (widget, row.get("default")) {
        // `s.get("default") or 0`: a missing or falsy default is zero.
        (Widget::Float { .. } | Widget::Int { .. }, d) => {
            d.filter(|d| truthy(d)).cloned().unwrap_or(json!(0))
        }
        (Widget::Display { .. }, None) => J::String(String::new()),
        (Widget::Progress, None) => json!(0.0),
        (_, d) => d.cloned().unwrap_or(J::Null),
    }
}

/// Whether a field starts enabled: an extension control as its row says,
/// an action as its widget says, a muted display never.
fn starts_enabled(widget: &Widget, row: &J, ext: bool) -> bool {
    match widget {
        Widget::Action { enabled, .. } => *enabled,
        Widget::Display { muted: true, .. } => false,
        _ => !ext || flag(row, "enabled", true),
    }
}

/// A field from one control-schema row.
pub fn field(row: &J) -> Field {
    let kind = st(row, "kind");
    let name = row.get("name").and_then(J::as_str).map(str::to_string);
    let widget = widget(&kind, row);
    let label = row.get("label").and_then(J::as_str).filter(|l| !l.is_empty());
    let role = row.get("role").and_then(J::as_str).unwrap_or("INTERNAL").to_string();
    let ext = is_extension_control_kind(&kind);
    let caption = caption(&name, label, &kind, ext, &role);
    let show_when = row
        .get("show_when")
        .and_then(|s| Some((s.get("control")?.as_str()?.to_string(), s.get("values")?.as_array()?.clone())));
    let enabled = starts_enabled(&widget, row, ext);
    let label_above =
        flag(row, "label_above", false) && !ext && caption.is_some() && widget.row_size().is_tall();
    let mut f = Field {
        name,
        kind: kind.clone(),
        caption,
        label: label.map(str::to_string),
        label_above,
        tooltip: st(row, "description"),
        role,
        datatype: row.get("datatype").and_then(J::as_str).unwrap_or("any").to_string(),
        widget,
        value: J::Null,
        enabled,
        visible: true,
        debounce_ms: row.get("debounce_ms").and_then(J::as_u64).unwrap_or(0),
        show_when,
        columns_of: row.get("columns_of").and_then(J::as_str).filter(|s| !s.is_empty()).map(str::to_string),
        column_choices: None,
        column_name_set: None,
        settings_in: row.get("settings_in").and_then(J::as_str).filter(|s| !s.is_empty()).map(str::to_string),
        schema: ext.then(|| row.clone()),
        component: None,
        owned: false,
        line: Vec::new(),
        in_line: false,
    };
    f.value = f.widget_value(&default_value(&f.widget, row));
    f
}

/// A node's form: its rows, in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Form {
    pub fields: Vec<Field>,
}

impl Form {
    pub fn from_rows(rows: &[J]) -> Form {
        let mut form = Form { fields: rows.iter().map(field).collect() };
        // What keeps the settings of a tree's options is edited there.
        let kept: Vec<String> = form.fields.iter().filter_map(|f| f.settings_in.clone()).collect();
        for f in &mut form.fields {
            f.owned |= f.name.as_ref().is_some_and(|n| kept.contains(n));
        }
        form.add_status_line();
        form.apply_visibility();
        form
    }

    /// Give a plain display named `status` a separator above it, unless one
    /// is there already. The renderer adds it itself, never a declaration.
    fn add_status_line(&mut self) {
        let Some(at) = self.fields.iter().position(|f| {
            f.name.as_deref() == Some("status")
                && matches!(f.widget, Widget::Display { format: DisplayFormat::Plain, .. })
        }) else {
            return;
        };
        if at > 0 && matches!(self.fields[at - 1].widget, Widget::Separator) {
            return;
        }
        let mut separator = field(&json!({"kind": "separator"}));
        separator.kind = STATUS_LINE.into();
        self.fields.insert(at, separator);
    }

    /// The form of a declaration (its `controls`).
    pub fn from_declaration(decl: &J) -> Form {
        Form::from_rows(decl.get("controls").and_then(J::as_array).map(Vec::as_slice).unwrap_or(&[]))
    }

    pub fn get(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name.as_deref() == Some(name))
    }

    /// The node's current values and enabled flags (`node.describe`), then
    /// the visibility they give.
    pub fn with_params(mut self, params: &[ParamView]) -> Form {
        for p in params {
            if let Some(f) = self.fields.iter_mut().find(|f| f.name.as_deref() == Some(p.name.as_str())) {
                f.value = f.widget_value(&p.value);
                if !matches!(f.widget, Widget::Display { muted: true, .. }) {
                    f.enabled = p.enabled;
                }
                if let (Widget::Path { recent, .. }, Some(now)) = (&mut f.widget, &p.recent) {
                    recent.clone_from(now);
                }
            }
        }
        self.apply_visibility();
        self
    }

    /// What the node's displays show now (`NodeView::displays`), over the
    /// defaults its parameters hold. *described* is the describe that read
    /// them (`NodeView::described`): an array table carries it as
    /// `"$table"."read"`, so a new array the same size as the last still
    /// reads as a new value.
    pub fn with_displays(mut self, displays: &BTreeMap<String, J>, described: usize) -> Form {
        for (name, value) in displays {
            let Some(f) = self.fields.iter_mut().find(|f| f.name.as_deref() == Some(name.as_str())) else {
                continue;
            };
            // A permission tree's display is its scope, not its value.
            if let Widget::PermissionTree { scope } = &mut f.widget {
                *scope = Scope::parse(value);
                continue;
            }
            // A column chooser's or formula field's display is its table's column list, not its value.
            if f.is_column_chooser() || f.is_formula_field() {
                match ColumnChoice::parse_list(value) {
                    Some(cols) => {
                        let set: HashSet<String> = cols.iter().map(|c| c.name.clone()).collect();
                        f.column_choices = Some(Arc::new(cols));
                        f.column_name_set = Some(Arc::new(set));
                    }
                    None => {
                        f.column_choices = None;
                        f.column_name_set = None;
                    }
                }
                continue;
            }
            if matches!(f.widget, Widget::Progress) {
                let raw = value.as_f64().unwrap_or(0.0);
                let frac = if raw > 1.0 { raw / 100.0 } else { raw };
                f.value = f.widget_value(&json!(frac));
                continue;
            }
            let is_ext_display = matches!(f.widget, Widget::Opaque { .. })
                && is_extension_control_kind(&f.kind)
                && f.role == "DISPLAY";
            if !matches!(f.widget, Widget::Display { .. }) && !is_ext_display {
                continue;
            }
            f.value = f.widget_value(value);
            if let Some(J::Object(table)) = f.value.get_mut("$table") {
                table.insert("read".into(), json!(described));
            }
        }
        self
    }

    /// Apply `progress` (`0..=100`) to `Widget::Progress` fields except any
    /// listed in `overrides` (explicit `ctx.display` updates for the current
    /// run).
    pub fn with_progress_except(mut self, progress: Option<i32>, overrides: &BTreeSet<String>) -> Form {
        let Some(pct) = progress else {
            return self;
        };
        let frac = (pct.clamp(0, 100) as f64) / 100.0;
        let val = json!(frac);
        for f in &mut self.fields {
            if matches!(f.widget, Widget::Progress)
                && !f.name.as_deref().is_some_and(|n| overrides.contains(n))
            {
                f.value = f.widget_value(&val);
            }
        }
        self
    }

    /// Apply `progress` (`0..=100`) to every `Widget::Progress` field.
    ///
    /// Call this after [`Form::with_displays`] when `ctx.progress` is active
    /// (so stale or default `displays` entries do not shadow it), or before
    /// [`Form::with_displays`] when `ctx.display` drives the progress bar.
    pub fn with_progress(self, progress: Option<i32>) -> Form {
        self.with_progress_except(progress, &BTreeSet::new())
    }

    /// The `show_when` rules as `{trigger: [(value, [names])]}` -- what
    /// Python's `spec_render.visibility_rules` gives, in row order.
    pub fn rules(&self) -> BTreeMap<String, Vec<(J, Vec<String>)>> {
        let mut rules: BTreeMap<String, Vec<(J, Vec<String>)>> = BTreeMap::new();
        for f in &self.fields {
            let (Some(name), Some((trigger, values))) = (&f.name, &f.show_when) else {
                continue;
            };
            let mapping = rules.entry(trigger.clone()).or_default();
            for value in values {
                match mapping.iter_mut().find(|(v, _)| v == value) {
                    Some((_, names)) => names.push(name.clone()),
                    None => mapping.push((value.clone(), vec![name.clone()])),
                }
            }
        }
        rules
    }

    /// Show and hide rows as `WidgetCore._apply_visibility_rules` does: a
    /// row a rule names is shown when its trigger holds one of the row's
    /// values, hidden when it holds another rule value.
    pub fn apply_visibility(&mut self) {
        for (trigger, mapping) in self.rules() {
            let Some(current) = self.get(&trigger).map(|f| f.param_value(&f.value)) else {
                continue;
            };
            let show: Vec<String> =
                mapping.iter().filter(|(v, _)| *v == current).flat_map(|(_, n)| n.clone()).collect();
            let hide: Vec<String> = mapping
                .iter()
                .filter(|(v, _)| *v != current)
                .flat_map(|(_, n)| n.clone())
                .filter(|n| !show.contains(n))
                .collect();
            for f in &mut self.fields {
                if let Some(name) = &f.name {
                    if show.contains(name) {
                        f.visible = true;
                    } else if hide.contains(name) {
                        f.visible = false;
                    }
                }
            }
        }
        self.tidy_rows();
    }

    /// Hide the separators and headings that do not separate or introduce
    /// anything shown now: the first or last row, a second separator in a
    /// row, one directly above a heading or a section's title (which have a
    /// line of their own), and a heading with no shown row
    /// before the next heading, separator or the end. Computed from the
    /// rows each time, so one hidden only because its group is hidden comes
    /// back with the group. A layout row's own `show_when` still applies.
    pub(crate) fn tidy_rows(&mut self) {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Kind {
            Other,
            Separator,
            Heading,
        }
        let kind = |f: &Field| match f.widget {
            Widget::Separator => Kind::Separator,
            Widget::Heading { .. } => Kind::Heading,
            _ => Kind::Other,
        };
        // Layout rows derive their visibility from their own rule and from
        // this pass; other rows keep what `show_when` gave them.
        let candidates: Vec<(usize, Kind)> = self
            .fields
            .iter()
            .enumerate()
            .filter_map(|(i, f)| {
                let kind = kind(f);
                let shown = match kind {
                    Kind::Other => f.visible && !f.owned,
                    Kind::Separator | Kind::Heading => {
                        let rule = match &f.show_when {
                            Some((trigger, values)) => {
                                self.get(trigger).is_some_and(|t| values.contains(&t.param_value(&t.value)))
                            }
                            None => true,
                        };
                        // The line the renderer added for status goes when
                        // status does.
                        let tied = f.kind != STATUS_LINE
                            || self.fields.get(i + 1).is_some_and(|next| next.visible && !next.owned);
                        let titled = kind == Kind::Separator
                            && self.fields[i + 1..]
                                .iter()
                                .find(|next| next.visible && !next.owned && is_row(next))
                                .is_some_and(is_section);
                        rule && !f.owned && tied && !titled
                    }
                };
                shown.then_some((i, kind))
            })
            .collect();
        let mut keep = vec![false; candidates.len()];
        let mut last_kept: Option<Kind> = None;
        for (pos, &(_, row_kind)) in candidates.iter().enumerate() {
            let kept = match row_kind {
                Kind::Other => true,
                Kind::Heading => matches!(candidates.get(pos + 1).map(|c| c.1), Some(Kind::Other)),
                Kind::Separator => {
                    // Between two shown rows, not above a heading and not
                    // the second in a row.
                    let after = candidates[pos + 1..].iter().find(|c| c.1 != Kind::Separator).map(|c| c.1);
                    last_kept == Some(Kind::Other) && after == Some(Kind::Other)
                }
            };
            keep[pos] = kept;
            if kept {
                last_kept = Some(row_kind);
            }
        }
        let mut kept = std::collections::HashSet::new();
        for (pos, &(i, _)) in candidates.iter().enumerate() {
            if keep[pos] {
                kept.insert(i);
            }
        }
        for (i, f) in self.fields.iter_mut().enumerate() {
            if kind(f) != Kind::Other {
                f.visible = kept.contains(&i);
            }
        }
        self.fill_lines();
    }

    /// Put icon buttons that follow each other on one line: the first has
    /// the row and the others with it.
    fn fill_lines(&mut self) {
        let mut first: Option<usize> = None;
        for i in 0..self.fields.len() {
            self.fields[i].line.clear();
            self.fields[i].in_line = false;
            if !self.fields[i].has_row() {
                continue;
            }
            if !self.fields[i].is_icon_button() {
                first = None;
                continue;
            }
            match first.filter(|at| self.fields[*at].line.len() + 1 < ICONS_IN_LINE) {
                Some(at) => {
                    let button = self.fields[i].clone();
                    self.fields[at].line.push(button);
                    self.fields[i].in_line = true;
                }
                None => first = Some(i),
            }
        }
    }

    /// Set a widget value (an edit in the shell); returns the parameter
    /// value to send, and re-applies visibility.
    pub fn edit(&mut self, name: &str, widget_value: J) -> Option<J> {
        let f = self.fields.iter_mut().find(|f| f.name.as_deref() == Some(name))?;
        if !f.is_value() {
            return None;
        }
        let param = f.param_value(&widget_value);
        f.value = f.widget_value(&param);
        self.apply_visibility();
        Some(param)
    }

    /// What the Qt renderer builds, row by row (the parity record).
    pub fn render_json(&self) -> J {
        J::Array(
            self.fields
                .iter()
                .filter(|f| f.kind != STATUS_LINE)
                .map(|f| {
                    let mut out = json!({"kind": f.kind, "name": f.name, "caption": f.caption,
                                         "tooltip": f.tooltip});
                    let o = out.as_object_mut().expect("an object");
                    match &f.widget {
                        Widget::Float { decimals, minimum, maximum, step, suffix } => {
                            o.insert("decimals".into(), json!(decimals));
                            o.insert("range".into(), json!([minimum, maximum]));
                            o.insert("step".into(), json!(step));
                            o.insert("suffix".into(), json!(suffix));
                            o.insert("value".into(), f.value.clone());
                        }
                        Widget::Int { minimum, maximum, step, suffix } => {
                            o.insert("range".into(), json!([minimum, maximum]));
                            o.insert("step".into(), json!(step));
                            o.insert("suffix".into(), json!(suffix));
                            o.insert("value".into(), f.value.clone());
                        }
                        Widget::Bool { text } => {
                            o.insert("text".into(), json!(text));
                            o.insert("value".into(), f.value.clone());
                        }
                        Widget::Choice { items } => {
                            o.insert(
                                "items".into(),
                                J::Array(items.iter().map(|(t, d)| json!([t, d])).collect()),
                            );
                            o.insert("value".into(), f.value.clone());
                        }
                        Widget::Text { placeholder, multiline } => {
                            o.insert("placeholder".into(), json!(placeholder));
                            if *multiline {
                                o.insert("multiline".into(), json!(true));
                            }
                            o.insert("value".into(), f.value.clone());
                        }
                        Widget::Path { mode, filters, placeholder, history, recent } => {
                            o.insert("mode".into(), json!(mode));
                            o.insert("filters".into(), json!(filters));
                            o.insert("placeholder".into(), json!(placeholder));
                            if *history > 0 {
                                o.insert("history".into(), json!(history));
                                o.insert("recent".into(), json!(recent));
                            }
                            o.insert("value".into(), f.value.clone());
                        }
                        Widget::Markdown => {
                            o.insert("value".into(), f.value.clone());
                        }
                        Widget::Code { language } => {
                            o.insert("language".into(), json!(language));
                            o.insert("value".into(), f.value.clone());
                        }
                        Widget::Tree { items, checkable } => {
                            o.insert(
                                "options".into(),
                                J::Array(items.iter().map(TreeItem::to_json).collect()),
                            );
                            o.insert("checkable".into(), json!(checkable));
                            o.insert("value".into(), f.value.clone());
                        }
                        Widget::Table { columns, editable } => {
                            let (columns, _) = table_parts(&f.value, columns);
                            o.insert("columns".into(), json!(columns));
                            o.insert("editable".into(), json!(editable));
                            o.insert("value".into(), f.value.clone());
                        }
                        Widget::List { placeholder, editable, browse } => {
                            o.insert("placeholder".into(), json!(placeholder));
                            o.insert("editable".into(), json!(editable));
                            if !browse.is_empty() {
                                o.insert("mode".into(), json!(browse));
                            }
                            o.insert("value".into(), f.value.clone());
                        }
                        Widget::PermissionTree { scope } => {
                            o.insert("scope".into(), scope.to_json());
                            o.insert("value".into(), f.value.clone());
                        }
                        Widget::Display { format: DisplayFormat::Plot, .. } => {
                            o.insert("format".into(), json!("plot"));
                            let series: Vec<J> =
                                plot_series(&f.value).into_iter().map(|(x, y)| json!([x, y])).collect();
                            o.insert("series".into(), J::Array(series));
                            o.insert("enabled".into(), json!(f.enabled));
                        }
                        Widget::Display { format: DisplayFormat::Chart, .. } => {
                            o.insert("format".into(), json!("chart"));
                            o.insert("value".into(), f.value.clone());
                            o.insert("enabled".into(), json!(f.enabled));
                        }
                        Widget::Display { format: DisplayFormat::Table { .. }, .. } => {
                            o.insert("format".into(), json!("table"));
                            if let Some(table) = f.value.get("$table") {
                                // An array: its size, not its cells.
                                o.insert("columns".into(), table["columns"].clone());
                                o.insert("value".into(), f.value.clone());
                            } else {
                                o.insert("columns".into(), f.value["columns"].clone());
                                o.insert("value".into(), f.value["rows"].clone());
                            }
                            o.insert("enabled".into(), json!(f.enabled));
                        }
                        Widget::Display { format, lines, .. } => {
                            if *format != DisplayFormat::Plain {
                                o.insert("format".into(), json!(format.name()));
                            }
                            if let DisplayFormat::Code { language } = format {
                                o.insert("language".into(), json!(language));
                            }
                            if *lines > 1 {
                                o.insert("lines".into(), json!(lines));
                            }
                            o.insert("value".into(), f.value.clone());
                            o.insert("enabled".into(), json!(f.enabled));
                        }
                        Widget::Progress => {
                            o.insert("value".into(), f.value.clone());
                        }
                        Widget::Action { .. } => {
                            o.insert("text".into(), json!(f.caption_text()));
                            o.insert("enabled".into(), json!(f.enabled));
                        }
                        Widget::Heading { text } => {
                            o.insert("text".into(), json!(text));
                        }
                        Widget::Separator | Widget::Dynamic => {}
                        Widget::Opaque { class } => {
                            o.insert("class".into(), json!(class));
                        }
                    }
                    if let Some(src) = &f.columns_of {
                        o.insert("columns_of".into(), json!(src));
                        if let Some(cols) = &f.column_choices {
                            o.insert(
                                "column_choices".into(),
                                J::Array(cols.iter().map(ColumnChoice::to_json).collect()),
                            );
                        }
                    }
                    out
                })
                .collect(),
        )
    }
}

/// The width of a caption's character, on average, at font scale 1 (12 px
/// Segoe UI): the pixel sizes below are for text of that size.
pub const CHAR_WIDTH: f64 = 6.5;

/// How wide a button showing its icon alone is, at font scale 1, px.
pub const ICON_BUTTON: f64 = 30.0;
/// The room between two of them on a line.
pub const ICON_BUTTON_GAP: f64 = 4.0;

impl Field {
    /// A button's text: its label, else its name.
    pub fn caption_text(&self) -> String {
        self.label.clone().or_else(|| self.name.clone()).unwrap_or_default()
    }

    /// Whether the row's caption sits in the form's caption column, as a
    /// `QFormLayout` label does; a row without one (a button, a heading, a
    /// separator, a progress bar, an uncaptioned check box) spans the form,
    /// as one with its caption above it does.
    pub fn in_caption_column(&self) -> bool {
        !self.label_above
            && self.caption.as_deref().is_some_and(|c| !c.is_empty())
            && !matches!(
                self.widget,
                Widget::Action { .. } | Widget::Heading { .. } | Widget::Separator | Widget::Progress
            )
    }

    /// The width its caption ("Label:") needs in the caption column when a
    /// character is *ch* wide, gap included; 0 for a spanning row.
    pub fn caption_width(&self, ch: f64) -> f64 {
        match self.caption.as_deref() {
            Some(c) if self.in_caption_column() => {
                (c.chars().count() as f64 + 1.0) * ch + 6.0 * ch / CHAR_WIDTH
            }
            _ => 0.0,
        }
    }

    /// The least width the row takes on a node when a caption character
    /// is *ch* wide: its caption beside the widget's own least width.
    pub fn least_width(&self, ch: f64) -> f64 {
        self.caption_width(ch) + self.widget_width(ch)
    }

    /// The widget's own least width (a dropdown's longest item, drawn a
    /// little larger than captions, plus its padding and arrow), as Qt's
    /// layout takes a combo's size hint. All of it grows with the text, as
    /// the drawn widget does.
    pub fn widget_width(&self, ch: f64) -> f64 {
        let chars = |s: &str| s.chars().count() as f64;
        let k = ch / CHAR_WIDTH;
        match &self.widget {
            Widget::Choice { items } => {
                let longest = items.iter().map(|(t, _)| chars(t)).fold(0.0, f64::max);
                longest * ch * 14.0 / 12.0 + 36.0 * k
            }
            Widget::Text { .. } if self.is_column_chooser() => 140.0 * k,
            Widget::List { .. } if self.is_column_chooser() => 240.0 * k,
            Widget::Float { .. } | Widget::Int { .. } => 90.0 * k,
            Widget::Path { .. } => (80.0 + 56.0) * k,
            Widget::List { editable: true, browse, .. } => {
                if browse.is_empty() {
                    180.0 * k
                } else {
                    210.0 * k
                }
            }
            Widget::Bool { text } => 22.0 * k + chars(text) * ch,
            Widget::Action { icon_only: true, .. } => {
                let n = self.line.len() as f64 + 1.0;
                (n * ICON_BUTTON + (n - 1.0) * ICON_BUTTON_GAP) * k
            }
            Widget::Action { .. } => {
                let icon = if self.button_look().is_some() { 20.0 } else { 0.0 };
                chars(&self.caption_text()) * ch + (24.0 + icon) * k
            }
            Widget::Heading { text } => chars(text) * ch,
            Widget::Separator => 0.0,
            _ => 80.0 * k,
        }
    }
}

/// The width *fields* need together on a node, as Qt's `QFormLayout` lays
/// them out: one caption column as wide as the widest caption, beside the
/// widest widget, or a wider spanning row. A shell that knows better than
/// [`Field::widget_width`] what a widget needs feeds it in.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FormWidth {
    column: f64,
    widget: f64,
    span: f64,
}

impl FormWidth {
    /// Add row *f*, a caption character *ch* wide, whose widget takes
    /// *widget_w*.
    pub fn add(&mut self, f: &Field, ch: f64, widget_w: f64) {
        if f.in_caption_column() {
            self.column = self.column.max(f.caption_width(ch));
            self.widget = self.widget.max(widget_w);
        } else {
            self.span = self.span.max(f.caption_width(ch) + widget_w);
        }
    }

    /// The width the rows added so far take.
    pub fn width(&self) -> f64 {
        (self.column + self.widget).max(self.span)
    }
}

/// The least width *fields* take together on a node, as Qt's
/// `QFormLayout` lays them out: one caption column as wide as the widest
/// caption, beside the widest widget, or a wider spanning row.
pub fn form_least_width<'a>(fields: impl IntoIterator<Item = &'a Field>, ch: f64) -> f64 {
    let mut w = FormWidth::default();
    for f in fields {
        w.add(f, ch, f.widget_width(ch));
    }
    w.width()
}

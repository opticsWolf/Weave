// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Controls a plugin describes (`weave-control-view-1`) in a node's form:
//! which view each extension control has, which controls it shows in place of
//! their own rows, and how much room it takes. Reading and working out a
//! view is `weave-component`'s; this ties it to a [`Form`].
//!
//! A component keeps no value: every place draws the one form
//! [`crate::CanvasView::form`] makes, so a node, its inspector and its
//! mirrors cannot disagree.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::Value as J;
pub use weave_component::*;

use crate::form::{Field, Form, FormWidth, Widget, py_str};
use crate::geometry::FIELD_ROW;

/// The gap between the parts of a column, and of a row, in logical pixels.
pub const COLUMN_GAP: f64 = 4.0;
pub const ROW_GAP: f64 = 6.0;
/// Room inside a group's frame, on each side.
pub const GROUP_PAD: f64 = 8.0;
/// A group's or section's title line, and a row of tabs.
pub const TITLE: f64 = 22.0;
pub const TABS: f64 = 28.0;
/// Room under a component, so the next row does not touch it.
pub const FOOT: f64 = 6.0;

/// The room above *part* under *prev*. Two field rows have room of their own
/// between them, so they are as far apart in a section as outside one.
pub fn gap_above(prev: Option<&Part>, part: &Part) -> f64 {
    let row = |p: &Part| matches!(p.kind, PartKind::Field(_));
    match prev {
        None => 0.0,
        Some(prev) if row(prev) && row(part) => 0.0,
        Some(_) => COLUMN_GAP,
    }
}

/// A node as a view reads it: its form's values, and its displays as sent.
pub struct NodeSource<'a> {
    pub form: &'a Form,
    pub displays: &'a BTreeMap<String, J>,
}

impl Source for NodeSource<'_> {
    fn value(&self, name: &str) -> Option<J> {
        let f = self.form.get(name)?;
        match (&f.widget, self.displays.get(name)) {
            // As the node sent it: the form keeps a display's text.
            (Widget::Display { .. } | Widget::Progress, Some(v)) => Some(v.clone()),
            _ => Some(f.param_value(&f.value)),
        }
    }

    fn shown(&self, name: &str) -> Option<String> {
        let f = self.form.get(name)?;
        Some(match &f.widget {
            Widget::Choice { items } => {
                f.value.as_u64().and_then(|i| items.get(i as usize)).map(|(t, _)| t.clone())?
            }
            Widget::Float { decimals, .. } => {
                format!("{:.*}", *decimals as usize, f.value.as_f64().unwrap_or(0.0))
            }
            Widget::Bool { .. } | Widget::Progress => return None,
            _ => match &f.value {
                J::Null => return None,
                J::String(s) => s.clone(),
                other => py_str(other),
            },
        })
    }
}

/// Whether *part* takes room: its condition holds, and the control it is
/// bound to is not hidden by a rule of its own.
pub fn is_shown(part: &Part, form: &Form, env: &Env<'_>) -> bool {
    let bound = match &part.kind {
        PartKind::Edit { bind, .. } => Some(bind),
        PartKind::Button { press } => Some(press),
        PartKind::Field(name) => Some(name),
        _ => None,
    };
    bound.is_none_or(|name| form.get(name).is_some_and(|f| f.visible)) && env.holds(part.when.as_ref())
}

/// The page tabs show: the last one there is, when the state names a later one.
pub fn page_of(pages: usize, env: &Env<'_>, bind: &str) -> usize {
    env.page(bind).min(pages.saturating_sub(1))
}

/// The height of a part that holds no others, in logical pixels: the same
/// number measures it and draws it. `None`: its content says (a field), or
/// it is a container.
pub fn leaf_height(kind: &PartKind) -> Option<f64> {
    Some(match kind {
        PartKind::Label(_) | PartKind::Value(_) | PartKind::Icon(_) => 20.0,
        PartKind::Tag { .. } => 22.0,
        PartKind::Progress { ring: false, .. } => 20.0,
        PartKind::Progress { ring: true, .. } => 48.0,
        PartKind::Separator => 10.0,
        PartKind::Edit { edit: Edit::Dial, .. } => 52.0,
        PartKind::Edit { edit: Edit::Slider, .. } => 24.0,
        PartKind::Edit { .. } | PartKind::Button { .. } => 26.0,
        PartKind::Draw(d) => d.size.1,
        _ => return None,
    })
}

/// How tall and wide an ordinary field's row is.
pub type FieldSize<'a> = &'a dyn Fn(&Field) -> (f64, f64);

/// Measures a view of one node.
pub struct Measure<'a> {
    pub form: &'a Form,
    pub env: &'a Env<'a>,
    /// A node's field row under the current font size; 0 draws no forms.
    pub field_row: f64,
    /// The width of a character.
    pub ch: f64,
    pub field: FieldSize<'a>,
}

impl Measure<'_> {
    /// The font size's factor.
    fn k(&self) -> f64 {
        self.field_row / FIELD_ROW
    }

    /// The height and least width of *view*.
    pub fn view(&self, view: &View) -> (f64, f64) {
        if self.field_row <= 0.0 {
            return (0.0, 0.0);
        }
        let (h, w) = self.part(&view.root);
        (h + FOOT * self.k(), w.max(view.min_width * self.k()))
    }

    /// How many tall rows *view* shows now: they share a node's spare
    /// height with the form's own.
    pub fn tall_rows(&self, view: &View) -> usize {
        self.tall_in(&[&view.root])
    }

    fn tall_in(&self, parts: &[&Part]) -> usize {
        let shown = parts.iter().filter(|p| is_shown(p, self.form, self.env));
        shown
            .map(|p| match &p.kind {
                PartKind::Field(name) => {
                    usize::from(self.form.get(name).is_some_and(|f| f.row_size().is_tall()))
                }
                PartKind::Section { open, .. } if !self.env.is_on(open) => 0,
                PartKind::Tabs { bind, pages } => pages
                    .get(page_of(pages.len(), self.env, bind))
                    .map_or(0, |(_, c)| self.tall_in(&c.iter().collect::<Vec<_>>())),
                // Beside each other they stand in the same height.
                PartKind::Row(_) => usize::from(self.tall_in(&p.children()) > 0),
                _ => self.tall_in(&p.children()),
            })
            .sum()
    }

    /// Parts under each other.
    fn stack(&self, parts: &[Part]) -> (f64, f64) {
        let mut height = 0.0_f64;
        let mut width = 0.0_f64;
        let mut prev = None;
        let mut fields = FormWidth::default();
        for p in parts.iter().filter(|p| is_shown(p, self.form, self.env)) {
            height += gap_above(prev, p) * self.k();
            prev = Some(p);
            if let PartKind::Field(name) = &p.kind
                && let Some(f) = self.form.get(name)
            {
                let (h, w) = (self.field)(f);
                height += h;
                fields.add(f, self.ch, w);
            } else {
                let (h, w) = self.part(p);
                height += h;
                width = width.max(w);
            }
        }
        (height, width.max(fields.width()))
    }

    fn sizes<'b>(&'b self, parts: &'b [Part]) -> impl Iterator<Item = (f64, f64)> + 'b {
        parts.iter().filter(|p| is_shown(p, self.form, self.env)).map(|p| self.part(p))
    }

    fn part(&self, part: &Part) -> (f64, f64) {
        let k = self.k();
        match &part.kind {
            PartKind::Column(parts) => self.stack(parts),
            PartKind::Row(parts) => {
                let sizes: Vec<_> = self.sizes(parts).collect();
                let gaps = sizes.len().saturating_sub(1) as f64 * ROW_GAP * k;
                (sizes.iter().map(|s| s.0).fold(0.0, f64::max), sizes.iter().map(|s| s.1).sum::<f64>() + gaps)
            }
            PartKind::Group { children, .. } => {
                let (h, w) = self.stack(children);
                (h + (TITLE + 2.0 * GROUP_PAD) * k, w + 2.0 * GROUP_PAD * k)
            }
            PartKind::Section { title, open, children } => {
                let (h, w) = self.stack(children);
                let title = self.chars(&self.env.text(title)) + 24.0 * k;
                let body = if self.env.is_on(open) && h > 0.0 { h + COLUMN_GAP * k } else { 0.0 };
                // As wide open as closed, so a node does not jump sideways.
                (TITLE * k + body, w.max(title))
            }
            PartKind::Tabs { bind, pages } => {
                let sizes: Vec<_> = pages.iter().map(|(_, c)| self.stack(c)).collect();
                let bar: f64 =
                    pages.iter().map(|(t, _)| self.chars(&self.env.text(t)) + 20.0 * k).sum::<f64>();
                let h = sizes.get(page_of(pages.len(), self.env, bind)).map_or(0.0, |s| s.0);
                ((TABS + COLUMN_GAP) * k + h, sizes.iter().map(|s| s.1).fold(bar, f64::max))
            }
            PartKind::Field(name) => self.form.get(name).map_or((0.0, 0.0), |f| {
                let (h, w) = (self.field)(f);
                (h, w + f.caption_width(self.ch))
            }),
            leaf => (leaf_height(leaf).unwrap_or(0.0) * k, self.leaf_width(leaf)),
        }
    }

    fn chars(&self, text: &str) -> f64 {
        text.chars().count() as f64 * self.ch
    }

    /// The least width of a part that holds no others: what it gets in a
    /// row, unless it grows.
    pub fn leaf_width(&self, kind: &PartKind) -> f64 {
        let k = self.k();
        let bound = |name: &str| self.form.get(name);
        match kind {
            PartKind::Label(t) | PartKind::Value(t) => self.chars(&self.env.text(t)),
            PartKind::Tag { text, .. } => self.chars(&self.env.text(text)) + 14.0 * k,
            PartKind::Icon(_) => 18.0 * k,
            PartKind::Progress { ring: true, .. } => 48.0 * k,
            PartKind::Progress { .. } => 60.0 * k,
            PartKind::Separator => 0.0,
            PartKind::Button { press } => {
                bound(press).map_or(0.0, |f| self.chars(&f.caption_text())) + 44.0 * k
            }
            PartKind::Draw(d) => d.size.0 * k,
            PartKind::Edit { edit, bind } => match edit {
                Edit::Slider | Edit::Text => 80.0 * k,
                Edit::Dial => 52.0 * k,
                Edit::Number => 90.0 * k,
                Edit::CheckBox => bound(bind).map_or(0.0, |f| self.chars(&switch_text(f))) + 24.0 * k,
                Edit::Switch => bound(bind).map_or(0.0, |f| self.chars(&switch_text(f))) + 44.0 * k,
                Edit::Choice => bound(bind).map_or(0.0, |f| f.widget_width(self.ch)),
                Edit::Segmented => match bound(bind).map(|f| &f.widget) {
                    Some(Widget::Choice { items }) => {
                        items.iter().map(|(t, _)| self.chars(t) + 20.0 * k).sum::<f64>()
                    }
                    _ => 0.0,
                },
            },
            _ => 0.0,
        }
    }
}

/// What a check box or switch of *f* says: its own text, else its label.
pub fn switch_text(f: &Field) -> String {
    match &f.widget {
        Widget::Bool { text } if !text.is_empty() => text.clone(),
        _ => f.caption_text(),
    }
}

/// A view that was read, with what it was read from.
struct Kept {
    view: J,
    /// The name, kind and `owns` of the node's controls it was checked with.
    controls: Vec<(J, J, J)>,
    read: Option<Arc<View>>,
}

/// The views of the node kinds on a canvas, each read once.
#[derive(Default)]
pub struct Views(Mutex<BTreeMap<(String, String), Kept>>);

impl Views {
    /// The usable view of control *name* of *kind*: none when something is
    /// wrong with it, and the node shows its ordinary rows.
    fn get(&self, kind: &str, name: &str, view: &J, rows: &[&J]) -> Option<Arc<View>> {
        let same = |k: &Kept| {
            k.view == *view
                && k.controls.len() == rows.len()
                && k.controls
                    .iter()
                    .zip(rows)
                    .all(|(c, r)| c.0 == r["name"] && c.1 == r["kind"] && c.2 == r["owns"])
        };
        let mut kept = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (kind.to_string(), name.to_string());
        if let Some(k) = kept.get(&key).filter(|k| same(k)) {
            return k.read.clone();
        }
        let controls: Vec<J> = rows.iter().map(|r| (*r).clone()).collect();
        let read = weave_component::read(view)
            .0
            .filter(|v| !weave_component::check(v, name, &controls).iter().any(|p| p.fatal))
            .map(Arc::new);
        let controls =
            rows.iter().map(|r| (r["name"].clone(), r["kind"].clone(), r["owns"].clone())).collect();
        kept.insert(key, Kept { view: view.clone(), controls, read: read.clone() });
        read
    }

    /// Give the extension controls of *form*, built from *rows* of node kind
    /// *kind*, their views, and take the rows of the controls they show.
    pub(crate) fn fit(&self, kind: &str, rows: &[J], form: &mut Form) {
        if !rows.iter().any(|r| r.get("view").is_some()) {
            return;
        }
        let refs: Vec<&J> = rows.iter().collect();
        for row in rows {
            let (Some(view), Some(name)) = (row.get("view"), row["name"].as_str()) else { continue };
            let Some(read) = self.get(kind, name, view, &refs) else { continue };
            for owned in row["owns"].as_array().into_iter().flatten().filter_map(J::as_str) {
                if let Some(f) = form.fields.iter_mut().find(|f| f.name.as_deref() == Some(owned)) {
                    // One the view leaves out keeps its row, so nothing a
                    // node has becomes unreachable.
                    f.owned =
                        read.edits(owned) || (!f.is_value() && read.uses.iter().any(|u| u.name == owned));
                }
            }
            if let Some(f) = form.fields.iter_mut().find(|f| f.name.as_deref() == Some(name)) {
                // Its titles are its own parts.
                f.caption = None;
                f.component = Some(read);
            }
        }
        // Ownership can take the row a separator sat between.
        form.tidy_rows();
    }
}

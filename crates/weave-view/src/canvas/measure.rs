// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Laying a canvas's nodes out: each node's form measured under the current
//! metrics, then the layout rebuilt.

use crate::client::Client;
use crate::component::{Env, Measure, NodeSource, Place, State, View};
use crate::form::{Field, Form, FormWidth};
use crate::geometry::{Layout, Metrics, RowSize};

use super::{BodyExtent, CanvasView};

/// Lay *view* out again: its forms measured, its layout rebuilt in its wire
/// style, and its generation bumped (a shell repaints).
pub(super) fn relayout<C: Client>(view: &mut CanvasView<C>) {
    let sizes = FormSizer { m: view.metrics, view: &*view }.sizes();
    for (uid, h, w) in sizes {
        if let Some(n) = view.graph.nodes.get_mut(&uid) {
            n.form_height = h;
            n.form_width = w;
        }
    }
    view.layout = Layout::styled(&view.graph, &view.metrics, view.wire_style);
    view.generation += 1;
}

/// Measures each node's form height in its body, and the least width its
/// form takes, under the current metrics.
///
/// An extension control is measured by the view's control measure when the
/// shell has a renderer for it: the height it asks for instead of its row's,
/// and the width its widget needs instead of the field's own. An extension
/// body is measured by the view's body measure, and adds its width to the
/// node's as well as its height.
struct FormSizer<'a, C: Client> {
    view: &'a CanvasView<C>,
    m: Metrics,
}

impl<C: Client> CanvasView<C> {
    /// How many tall rows field *f* of node *uid* shows: itself, or those in
    /// its component. They share what a sized node has beyond its form.
    pub fn tall_rows(&self, uid: &str, f: &Field) -> usize {
        let sizer = FormSizer { view: self, m: self.metrics };
        if sizer.has_renderer(f) || f.component.is_none() {
            return usize::from(sizer.field_extent(f).0.is_tall());
        }
        let (Some(view), Some(form)) = (&f.component, self.form(uid)) else { return 0 };
        sizer.measured(uid, &form, f, view, |measure| measure.tall_rows(view)).unwrap_or(0)
    }
}

impl<C: Client> FormSizer<'_, C> {
    /// `(uid, form height, form width)` for every node, in the canvas's order.
    fn sizes(&self) -> Vec<(String, f64, f64)> {
        self.view.graph.order.iter().map(|uid| self.size_of(uid)).collect()
    }

    fn size_of(&self, uid: &String) -> (String, f64, f64) {
        let m = self.m;
        // A ghost has a row for its note instead of a form.
        if self.view.is_ghost(uid) {
            return (uid.clone(), m.form_height([RowSize::Field]), 0.0);
        }
        let (base_h, form_w) = self.form_extent(uid);
        // A node is also never too narrow for its title and the labels of
        // its ports: a narrow node truncates them otherwise.
        let labels_w = self
            .view
            .graph
            .nodes
            .get(uid)
            .map_or(0.0, |node| crate::geometry::labels_least_width(node, m.form_char));
        let base_w = form_w.max(labels_w);
        let (h, w) = match self.body_extent(uid) {
            Some(ext) => self.with_body(ext, (base_h, base_w), labels_w),
            None => (base_h, base_w),
        };
        (uid.clone(), h, w)
    }

    /// The form's rows' height and width: a caption column beside the
    /// widgets, and the rows that span the whole form.
    fn form_extent(&self, uid: &str) -> (f64, f64) {
        let m = self.m;
        let form = self.view.form(uid).unwrap_or_default();
        let mut row_h = 0.0_f64;
        let mut width = FormWidth::default();
        for f in form.fields.iter().filter(|f| f.has_row()) {
            let (row_height, widget_w) = match &f.component {
                Some(view) if !self.has_renderer(f) => self.component_extent(uid, &form, f, view),
                _ => {
                    let (_, h, w) = self.field_extent(f);
                    (h, w)
                }
            };
            row_h += row_height;
            width.add(f, m.form_char, widget_w);
        }
        let base_h = if row_h > 0.0 { row_h + m.form_gap } else { 0.0 };
        let form_w = if m.form_char > 0.0 && base_h > 0.0 { width.width() + 2.0 * m.form_inset } else { 0.0 };
        (base_h, form_w)
    }

    /// What node *uid*'s extension body needs, when the shell measures one.
    fn body_extent(&self, uid: &str) -> Option<BodyExtent> {
        let measure = self.view.body_measure.as_ref()?;
        measure(self.view.graph.nodes.get(uid)?)
    }

    /// A node's form height and width with its extension body *ext*: below
    /// its form rows, or in their place for a full body.
    fn with_body(&self, ext: BodyExtent, (base_h, base_w): (f64, f64), labels_w: f64) -> (f64, f64) {
        let m = self.m;
        let floor = if m.field_row > 0.0 { m.field_row * 2.0 } else { 40.0 };
        let body_h = if ext.height > 0.0 { ext.height } else { floor };
        let body_w = if ext.width > 0.0 { ext.width + 2.0 * m.form_inset } else { 0.0 };
        if ext.full {
            // A body that takes the node's whole body has no form rows
            // beside it.
            (body_h + m.form_gap, body_w.max(labels_w))
        } else {
            let total_h = if base_h > 0.0 { base_h + body_h } else { body_h + m.form_gap };
            (total_h, base_w.max(body_w))
        }
    }

    /// Whether the shell draws the extension control itself, whatever its
    /// view says.
    fn has_renderer(&self, f: &Field) -> bool {
        self.view.control_measure.as_ref().is_some_and(|measure| measure(f).is_some())
    }

    /// How much room the component *f* of node *uid* takes: it depends on
    /// the values of the other controls and on what is open in it.
    fn component_extent(&self, uid: &str, form: &Form, f: &Field, view: &View) -> (f64, f64) {
        self.measured(uid, form, f, view, |measure| measure.view(view)).unwrap_or((0.0, 0.0))
    }

    /// What *read* finds in component *f* of node *uid*, as it stands now.
    fn measured<R>(
        &self,
        uid: &str,
        form: &Form,
        f: &Field,
        view: &View,
        read: impl FnOnce(&Measure<'_>) -> R,
    ) -> Option<R> {
        let node = self.view.graph.nodes.get(uid)?;
        let source = NodeSource { form, displays: &node.displays };
        let closed = State::new();
        let state = f.name.as_deref().and_then(|name| self.view.view_state(uid, name)).unwrap_or(&closed);
        let env = Env::new(view, &source, state, Place::Node);
        let field = |f: &Field| {
            let (_, h, w) = self.field_extent(f);
            (h, w)
        };
        let measure =
            Measure { form, env: &env, field_row: self.m.field_row, ch: self.m.form_char, field: &field };
        Some(read(&measure))
    }

    /// How tall one visible field's row is, and how wide its widget is: what
    /// its extension control asks for when the shell has one for its kind,
    /// and its own row size and widget width otherwise.
    fn field_extent(&self, f: &Field) -> (RowSize, f64, f64) {
        let m = self.m;
        match self.view.control_measure.as_ref().and_then(|measure| measure(f)) {
            Some((row_sz, preferred_h, preferred_w)) => {
                let row_h = if preferred_h > 0.0 { preferred_h } else { m.row_height(row_sz) };
                let widget_w = if preferred_w > 0.0 { preferred_w } else { f.widget_width(m.form_char) };
                (row_sz, row_h, widget_w)
            }
            None => (f.row_size(), m.row_height(f.row_size()), f.widget_width(m.form_char)),
        }
    }
}

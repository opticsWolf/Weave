// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! What a component and the drawings in it share while they are drawn: the
//! values they read, the colours, and how a number control counts.

use weave_view::component::{self as view, Env, Measure, NodeSource, Place, State as ViewState, View};

use lace_widgets::LaceStyle;

use super::*;

/// Where a component is drawn: in a node at the canvas's zoom, or in a panel
/// whose selectors start with a prefix.
#[derive(Clone, Copy)]
pub(super) struct Shown<'a> {
    pub(super) node: bool,
    pub(super) zoom: f32,
    pub(super) prefix: &'a str,
}

impl<'a> Shown<'a> {
    pub(super) fn node(zoom: f32) -> Self {
        Shown { node: true, zoom, prefix: "" }
    }

    pub(super) fn panel(prefix: &'a str) -> Self {
        Shown { node: false, zoom: 1.0, prefix }
    }
}

/// What a view reads from, held by the closures that paint its drawings.
pub(super) struct Values {
    pub(super) view: std::sync::Arc<View>,
    pub(super) form: Form,
    pub(super) displays: BTreeMap<String, J>,
    pub(super) state: ViewState,
    pub(super) place: Place,
}

impl Values {
    /// Run *f* with the view's values.
    pub(super) fn with<R>(&self, f: impl FnOnce(&Env<'_>) -> R) -> R {
        let source = NodeSource { form: &self.form, displays: &self.displays };
        f(&Env::new(&self.view, &source, &self.state, self.place))
    }
}

/// The colours a component draws in: the theme's, and the node's accent.
#[derive(Clone)]
pub(super) struct Inks {
    pub(super) text: Hsla,
    pub(super) muted: Hsla,
    pub(super) accent: Hsla,
    pub(super) surface: Hsla,
    pub(super) border: Hsla,
    pub(super) success: Hsla,
    pub(super) warning: Hsla,
    pub(super) danger: Hsla,
    pub(super) series: Vec<Hsla>,
}

/// One component as it is being drawn.
pub(super) struct Component<'a> {
    pub(super) uid: &'a str,
    /// The control that carries the view.
    pub(super) control: &'a str,
    /// The text boxes' place: `node`, or the panel's key.
    pub(super) place: &'a str,
    pub(super) shown: Shown<'a>,
    /// What its parts' selectors start with.
    pub(super) id: &'a str,
    pub(super) values: &'a Rc<Values>,
    pub(super) env: &'a Env<'a>,
    pub(super) measure: &'a Measure<'a>,
    /// Pixels to a logical pixel: zoom times font size.
    pub(super) k: f32,
    pub(super) inks: &'a Inks,
    pub(super) style: &'a LaceStyle,
}

/// A number control's least and greatest value, and its step.
pub(super) fn number_range(f: &Field) -> Option<(f64, f64, f64)> {
    match &f.widget {
        Widget::Float { minimum, maximum, step, .. } => Some((*minimum, *maximum, *step)),
        Widget::Int { minimum, maximum, step, .. } => Some((*minimum as f64, *maximum as f64, *step as f64)),
        _ => None,
    }
    // A step of nothing would divide by it.
    .map(|(min, max, step)| (min, max.max(min), if step > 0.0 { step } else { (max - min).abs() / 100.0 }))
    .map(|(min, max, step)| (min, max, if step > 0.0 { step } else { 1.0 }))
}

/// *v* as the widget of *f* holds it: a whole number for an int.
pub(super) fn number_value(f: &Field, v: f64) -> J {
    if matches!(f.widget, Widget::Int { .. }) { json!(v.round() as i64) } else { json!(v) }
}

/// The commit a drag in a view is sent with.
pub(super) type Commit = view::Commit;

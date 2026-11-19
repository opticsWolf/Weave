//! An element that lays out, prepaints and paints its child under its own
//! rem size.
//!
//! The kit's controls size themselves in rems (an input is `h_6`, its text
//! `text_sm`), so a node's form scales with the canvas zoom when it is drawn
//! under `rem * zoom`, the way the Qt canvas scales a node's proxy widgets
//! with the view. Lengths given in pixels are untouched, so a caller that
//! already multiplies those by the zoom keeps doing so.
//!
//! The wrapper adds no layout node of its own: it hands back the child's, so
//! the child's own position (an absolute form, say) stays as it was.

use gpui_kit::{AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels, Window};

pub struct RemScaled {
    scale: f32,
    child: AnyElement,
}

/// Draw *child* under the window's rem size times *scale*.
pub fn rem_scaled(scale: f32, child: impl IntoElement) -> RemScaled {
    RemScaled { scale, child: child.into_any_element() }
}

impl RemScaled {
    fn rem(&self, window: &Window) -> Pixels {
        window.rem_size() * self.scale
    }
}

impl IntoElement for RemScaled {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for RemScaled {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let rem = self.rem(window);
        (window.with_rem_size(Some(rem), |window| self.child.request_layout(window, cx)), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let rem = self.rem(window);
        window.with_rem_size(Some(rem), |window| {
            self.child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let rem = self.rem(window);
        window.with_rem_size(Some(rem), |window| self.child.paint(window, cx));
    }
}

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Moving a canvas's viewport: fitting, framing, centring and wheel zoom.

use crate::geometry::{Point, Rect, Viewport};

/// Pan and zoom over a canvas's [`Viewport`].
pub(super) struct ViewportControl<'a> {
    viewport: &'a mut Viewport,
}

impl<'a> ViewportControl<'a> {
    pub(super) fn new(viewport: &'a mut Viewport) -> Self {
        ViewportControl { viewport }
    }

    /// Fit *content* (world) into *screen*; whether there was any.
    pub(super) fn fit(&mut self, content: Option<Rect>, screen: Rect) -> bool {
        let Some(bounds) = content else { return false };
        self.viewport.fit(bounds, screen, 40.0);
        true
    }

    /// Frame *r* (world) in *screen* with 5 % round it (Qt's
    /// `_focus_on_item`: a small one zooms in, up to the most, a large one
    /// out).
    pub(super) fn frame(&mut self, r: Rect, screen: Rect) {
        let (mx, my) = (r.w * 0.05, r.h * 0.05);
        self.viewport.fit(Rect::new(r.x - mx, r.y - my, r.w + 2.0 * mx, r.h + 2.0 * my), screen, 0.0);
    }

    /// Centre *screen* on the world point *world*, zoom kept.
    pub(super) fn center_on(&mut self, world: Point, screen: Rect) {
        let z = self.viewport.zoom;
        self.viewport.pan =
            Point::new(screen.x + screen.w / 2.0 - world.x * z, screen.y + screen.h / 2.0 - world.y * z);
    }

    /// Zoom to 1 about *content*'s middle, as Qt's `reset_zoom`; about the
    /// screen's own middle when there is none.
    pub(super) fn reset_zoom(&mut self, content: Option<Rect>, screen: Rect) {
        let mid = Point::new(screen.x + screen.w / 2.0, screen.y + screen.h / 2.0);
        let world = content
            .map_or_else(|| self.viewport.to_world(mid), |b| Point::new(b.x + b.w / 2.0, b.y + b.h / 2.0));
        self.viewport.zoom = 1.0;
        self.center_on(world, screen);
    }

    /// Zoom by wheel *notches* around the screen point *at*, each a
    /// [`Viewport::ZOOM_STEP`]; a notch that would leave
    /// [`Viewport::MIN_ZOOM`]..=[`Viewport::MAX_ZOOM`] is dropped. Whether
    /// the zoom changed.
    pub(super) fn scroll(&mut self, at: Point, notches: i32) -> bool {
        let factor = if notches > 0 { Viewport::ZOOM_STEP } else { 1.0 / Viewport::ZOOM_STEP };
        let mut moved = false;
        for _ in 0..notches.unsigned_abs() {
            let next = self.viewport.zoom * factor;
            if !(Viewport::MIN_ZOOM..=Viewport::MAX_ZOOM).contains(&next) {
                break;
            }
            self.viewport.zoom_at(at, factor);
            moved = true;
        }
        moved
    }
}

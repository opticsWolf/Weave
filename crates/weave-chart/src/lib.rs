// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Weave's charts without a window.
//!
//! [`layout`] turns chart data into shapes, [`view`] holds what a person
//! zoomed and hid, and [`paint`] draws the shapes on any [`paint::Surface`].
//! The canvas is one surface; [`export`] has the other, which writes SVG (and
//! PNG from it). A saved chart is therefore the chart on screen, and the
//! Write Chart node draws it the same with no window at all.

pub mod export;
pub mod layout;
pub mod paint;
pub mod view;

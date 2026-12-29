// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `WriteChart` ("Write Chart"): saves a chart as a PNG or SVG picture on Save.
//!
//! The picture is drawn by [`weave_chart`], the painter the canvas uses, so
//! it needs no window: a compiled graph saves the same one.

use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;

use weave_chart::export::{Format, Picture};
use weave_chart::paint::ChartColors;
use weave_chart::view::ChartViewState;
use weave_core::chart::ChartData;
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Ui};
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;
use weave_stdlib::text_files::write_atomic;

use crate::{entry, get, get_i64, get_str, out};

const SIDES: std::ops::RangeInclusive<i64> = 100..=8_000;
const SCALES: std::ops::RangeInclusive<i64> = 1..=8;

/// Setting *name* in *range*, named by its *label* in an error.
fn whole(
    inputs: &ValueMap,
    name: &str,
    label: &str,
    default: i64,
    range: std::ops::RangeInclusive<i64>,
) -> Result<f32, String> {
    let v = get_i64(inputs, name, label, default)?;
    if range.contains(&v) {
        Ok(v as f32)
    } else {
        Err(format!("{label} must be between {} and {}, got {v}.", range.start(), range.end()))
    }
}

/// `WriteChart`: saves a chart as a picture on Save.
#[derive(Default)]
pub struct WriteChart;

impl WriteChart {
    fn write(inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, String> {
        let chart = get(inputs, "chart");
        if chart.is_none() {
            return Err("Nothing to save: connect a chart first.".into());
        }
        let data = chart
            .to_json()
            .ok_or_else(|| format!("Expected a chart, got {}.", py::type_with_article(chart)))
            .and_then(|json| ChartData::parse(&json).map_err(|e| format!("This is not a chart: {e}")))?;
        let target = get_str(inputs, "target", "").trim().to_string();
        if target.is_empty() {
            return Err("Pick where to save the chart.".into());
        }
        let path = weave_stdlib::text_files::expand_user(&target);
        let format = Format::of(&path).ok_or("The file name must end in .png or .svg.")?;
        let size =
            [whole(inputs, "width", "Width", 960, SIDES)?, whole(inputs, "height", "Height", 600, SIDES)?];
        let colors = match get_str(inputs, "colors", "light").as_str() {
            "light" => ChartColors::light(),
            "dark" => ChartColors::dark(),
            other => return Err(format!("Colours must be light or dark, got {other:?}.")),
        };
        let scale = whole(inputs, "scale", "PNG sharpness", 2, SCALES)?;
        let picture = Picture { size, colors, font: None, scale };
        let bytes = picture.draw(&data, &ChartViewState::default(), format)?;
        if ctx.is_cancelled() {
            return Err("Cancelled before saving.".into());
        }
        let suffix = if format == Format::Png { "png" } else { "svg" };
        let name = name_of(&path);
        write_atomic(&path, suffix, |file| {
            file.write_all(&bytes).map_err(|e| format!("Could not write {name}: {e}"))
        })?;
        let pixels = if format == Format::Png { scale } else { 1.0 };
        let (w, h) = (size[0] * pixels, size[1] * pixels);
        ctx.display("status", format!("Saved {name} ({w} × {h})."));
        out([("path", Value::str(path.to_string_lossy()))]).map_err(|e| e.message)
    }
}

fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Kernel for WriteChart {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        Self::write(inputs, ctx).map_err(|why| {
            ctx.display("status", format!("Failed: {why}"));
            KernelError::new(why)
        })
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(SaveOn))
    }
}

struct SaveOn;
impl Hooks for SaveOn {
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        if name == "btn_save" || name == "save" {
            ui.execute();
        }
        Ok(())
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![entry::<WriteChart>("WriteChart")]
}

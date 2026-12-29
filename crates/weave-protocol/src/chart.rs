// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The plain-JSON format of a `chart` display (`DisplayFormat::Chart`).
//!
//! A chart value describes *what* to draw with no theme colours and no pixel
//! coordinates. Missing, `NaN` and infinite numbers travel as JSON `null` and
//! become [`f64::NAN`] on read (so a line chart leaves a gap there).
//!
//! The object carries:
//! - `"type"`: `"line"`, `"scatter"`, `"bar"`, `"histogram"`, `"heatmap"` or `"box"`
//! - `"title"`, `"x_label"`, `"y_label"`: optional strings
//! - `"x_scale"`, `"y_scale"`: optional `"linear"` (default) or `"log"`
//! - type-specific data fields documented on each [`ChartData`] variant.
//!
//! [`ChartData::parse`] is strict: wrong types, unknown chart types,
//! mismatched array lengths and invalid domains return a short plain-English
//! error message instead of panicking or guessing.

use serde_json::{Map, Value as J, json};

/// Axis scale kind in a chart JSON value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChartScale {
    #[default]
    Linear,
    Log,
}

impl ChartScale {
    pub fn as_str(self) -> &'static str {
        match self {
            ChartScale::Linear => "linear",
            ChartScale::Log => "log",
        }
    }

    fn parse(v: &J, field: &str) -> Result<Self, String> {
        match v.as_str() {
            Some("linear") => Ok(ChartScale::Linear),
            Some("log") => Ok(ChartScale::Log),
            _ => Err(format!("Chart field '{field}' must be 'linear' or 'log'.")),
        }
    }
}

/// Bar arrangement mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BarStackMode {
    #[default]
    Grouped,
    Stacked,
}

impl BarStackMode {
    pub fn as_str(self) -> &'static str {
        match self {
            BarStackMode::Grouped => "grouped",
            BarStackMode::Stacked => "stacked",
        }
    }

    fn parse(v: &J) -> Result<Self, String> {
        match v.as_str() {
            Some("grouped") => Ok(BarStackMode::Grouped),
            Some("stacked") => Ok(BarStackMode::Stacked),
            _ => Err("Chart field 'mode' must be 'grouped' or 'stacked'.".into()),
        }
    }
}

/// Valid named colour scales for scatter and heatmap charts.
pub const COLOR_SCALES: &[&str] = &[
    "viridis", "plasma", "inferno", "magma", "cividis", "coolwarm", "heat", "greys", "turbo", "warm", "cool",
    "ylgnbu", "ylorrd", "rdbu", "spectral", "sinebow",
];

/// Common optional metadata shared by every chart variant.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChartMeta {
    pub title: Option<String>,
    pub x_label: Option<String>,
    pub y_label: Option<String>,
    pub x_scale: ChartScale,
    pub y_scale: ChartScale,
}

impl ChartMeta {
    fn parse(obj: &Map<String, J>) -> Result<Self, String> {
        Ok(Self {
            title: opt_string(obj, "title")?,
            x_label: opt_string(obj, "x_label")?,
            y_label: opt_string(obj, "y_label")?,
            x_scale: match obj.get("x_scale") {
                None | Some(J::Null) => ChartScale::Linear,
                Some(v) => ChartScale::parse(v, "x_scale")?,
            },
            y_scale: match obj.get("y_scale") {
                None | Some(J::Null) => ChartScale::Linear,
                Some(v) => ChartScale::parse(v, "y_scale")?,
            },
        })
    }

    fn write_into(&self, obj: &mut Map<String, J>) {
        if let Some(t) = &self.title
            && !t.is_empty()
        {
            obj.insert("title".into(), J::String(t.clone()));
        }
        if let Some(l) = &self.x_label
            && !l.is_empty()
        {
            obj.insert("x_label".into(), J::String(l.clone()));
        }
        if let Some(l) = &self.y_label
            && !l.is_empty()
        {
            obj.insert("y_label".into(), J::String(l.clone()));
        }
        if self.x_scale != ChartScale::Linear {
            obj.insert("x_scale".into(), J::String(self.x_scale.as_str().into()));
        }
        if self.y_scale != ChartScale::Linear {
            obj.insert("y_scale".into(), J::String(self.y_scale.as_str().into()));
        }
    }
}

/// One series of a line chart. Non-finite values travel as `null` (gaps).
#[derive(Clone, Debug, PartialEq)]
pub struct LineSeries {
    pub name: Option<String>,
    /// Optional X values; when `None`, points are plotted against `0, 1, 2, ...`.
    pub x: Option<Vec<f64>>,
    pub y: Vec<f64>,
}

/// One series of a bar chart.
#[derive(Clone, Debug, PartialEq)]
pub struct BarSeriesData {
    pub name: Option<String>,
    pub values: Vec<f64>,
}

/// Summary statistics for one box of a box plot.
#[derive(Clone, Debug, PartialEq)]
pub struct BoxGroup {
    pub name: String,
    pub min: f64,
    pub q1: f64,
    pub median: f64,
    pub q3: f64,
    pub max: f64,
    pub outliers: Vec<f64>,
}

/// A validated chart specification (no theme colours, no pixels).
#[derive(Clone, Debug, PartialEq)]
pub enum ChartData {
    /// One or more polylines (`"type": "line"`).
    /// Fields: `"series": [{"name"?, "x"?, "y": [num|null, ...]}]`, `"show_points"?: bool`.
    Line { meta: ChartMeta, series: Vec<LineSeries>, show_points: bool },
    /// Scatter cloud (`"type": "scatter"`).
    /// Fields: `"x"`, `"y"`, optional `"color"`, `"color_scale"`, `"name"`.
    Scatter {
        meta: ChartMeta,
        name: Option<String>,
        x: Vec<f64>,
        y: Vec<f64>,
        color: Option<Vec<f64>>,
        color_scale: String,
    },
    /// Vertical bars (`"type": "bar"`).
    /// Fields: `"labels": [str, ...]`, `"series": [{"name"?, "values": [num|null, ...]}]`,
    /// optional `"mode": "grouped" | "stacked"`.
    Bar { meta: ChartMeta, labels: Vec<String>, series: Vec<BarSeriesData>, mode: BarStackMode },
    /// Histogram bins (`"type": "histogram"`).
    /// Fields: `"edges": [num, ...]` (len >= 2, strictly increasing),
    /// `"counts": [num, ...]` (len == edges.len() - 1, >= 0), optional `"name"`.
    Histogram { meta: ChartMeta, name: Option<String>, edges: Vec<f64>, counts: Vec<f64> },
    /// 2-D matrix (`"type": "heatmap"`).
    /// Fields: `"values": [[num|null, ...], ...]`, optional `"x"`, `"y"`, `"color_scale"`.
    Heatmap {
        meta: ChartMeta,
        values: Vec<Vec<f64>>,
        x: Option<Vec<f64>>,
        y: Option<Vec<f64>>,
        color_scale: String,
    },
    /// Box-and-whisker summary per group (`"type": "box"`).
    /// Fields: `"groups": [{"name", "min", "q1", "median", "q3", "max", "outliers"?: [num, ...]}]`.
    Box { meta: ChartMeta, groups: Vec<BoxGroup> },
}

impl ChartData {
    /// Strict parser for a `chart` display JSON value.
    pub fn parse(value: &J) -> Result<Self, String> {
        let obj = value.as_object().ok_or_else(|| "Chart value must be a JSON object.".to_string())?;
        let kind = obj
            .get("type")
            .and_then(J::as_str)
            .ok_or_else(|| "Chart value is missing string field 'type'.".to_string())?;
        let meta = ChartMeta::parse(obj)?;
        match kind {
            "line" => parse_line(obj, meta),
            "scatter" => parse_scatter(obj, meta),
            "bar" => parse_bar(obj, meta),
            "histogram" => parse_histogram(obj, meta),
            "heatmap" => parse_heatmap(obj, meta),
            "box" => parse_box(obj, meta),
            other => Err(format!("Unknown chart type '{other}'.")),
        }
    }

    /// Reads the legacy `plot` display format (`{"x": [...], "ys": [[...], ...]}`
    /// or a bare list of numbers) as a line chart.
    ///
    /// Returns `Ok(None)` when there is no data to draw (null, empty list, or
    /// object without `ys`), matching the old `plot` display behaviour.
    pub fn from_plot(value: &J) -> Result<Option<Self>, String> {
        let to_f64 = |v: &J| match v {
            J::Number(n) => n.as_f64().unwrap_or(f64::NAN),
            _ => f64::NAN,
        };
        let series = match value {
            J::Null => return Ok(None),
            J::Object(o) => {
                let Some(ys_val) = o.get("ys") else { return Ok(None) };
                let ys_arr = ys_val
                    .as_array()
                    .ok_or_else(|| "Plot field 'ys' must be an array of series.".to_string())?;
                let x_opt =
                    o.get("x").and_then(J::as_array).map(|a| a.iter().map(to_f64).collect::<Vec<_>>());
                let mut out = Vec::new();
                for (i, s) in ys_arr.iter().enumerate() {
                    let y: Vec<f64> =
                        s.as_array().map(|a| a.iter().map(to_f64).collect()).unwrap_or_default();
                    if y.is_empty() {
                        continue;
                    }
                    let x = x_opt.as_ref().filter(|x| x.len() == y.len()).cloned();
                    let name = (ys_arr.len() > 1).then(|| format!("Series {}", i + 1));
                    out.push(LineSeries { name, x, y });
                }
                out
            }
            J::Array(a) => {
                if a.is_empty() {
                    return Ok(None);
                }
                if !a.iter().all(|v| v.is_number() || v.is_null()) {
                    return Err("Plot list must contain numbers.".into());
                }
                vec![LineSeries { name: None, x: None, y: a.iter().map(to_f64).collect() }]
            }
            _ => return Err("Plot value must be an object or a list of numbers.".into()),
        };
        if series.is_empty() {
            return Ok(None);
        }
        Ok(Some(ChartData::Line { meta: ChartMeta::default(), series, show_points: false }))
    }

    /// Serializes this chart to plain JSON. Non-finite floats become `null`.
    pub fn to_json(&self) -> J {
        let mut obj = Map::new();
        match self {
            ChartData::Line { meta, series, show_points } => {
                obj.insert("type".into(), "line".into());
                meta.write_into(&mut obj);
                if *show_points {
                    obj.insert("show_points".into(), J::Bool(true));
                }
                let arr: Vec<J> = series
                    .iter()
                    .map(|s| {
                        let mut so = Map::new();
                        if let Some(name) = &s.name {
                            so.insert("name".into(), J::String(name.clone()));
                        }
                        if let Some(x) = &s.x {
                            so.insert("x".into(), nums_to_json(x));
                        }
                        so.insert("y".into(), nums_to_json(&s.y));
                        J::Object(so)
                    })
                    .collect();
                obj.insert("series".into(), J::Array(arr));
            }
            ChartData::Scatter { meta, name, x, y, color, color_scale } => {
                obj.insert("type".into(), "scatter".into());
                meta.write_into(&mut obj);
                if let Some(n) = name {
                    obj.insert("name".into(), J::String(n.clone()));
                }
                obj.insert("x".into(), nums_to_json(x));
                obj.insert("y".into(), nums_to_json(y));
                if let Some(c) = color {
                    obj.insert("color".into(), nums_to_json(c));
                }
                if color_scale != "viridis" {
                    obj.insert("color_scale".into(), J::String(color_scale.clone()));
                }
            }
            ChartData::Bar { meta, labels, series, mode } => {
                obj.insert("type".into(), "bar".into());
                meta.write_into(&mut obj);
                obj.insert("labels".into(), json!(labels));
                if *mode != BarStackMode::Grouped {
                    obj.insert("mode".into(), J::String(mode.as_str().into()));
                }
                let arr: Vec<J> = series
                    .iter()
                    .map(|s| {
                        let mut so = Map::new();
                        if let Some(name) = &s.name {
                            so.insert("name".into(), J::String(name.clone()));
                        }
                        so.insert("values".into(), nums_to_json(&s.values));
                        J::Object(so)
                    })
                    .collect();
                obj.insert("series".into(), J::Array(arr));
            }
            ChartData::Histogram { meta, name, edges, counts } => {
                obj.insert("type".into(), "histogram".into());
                meta.write_into(&mut obj);
                if let Some(n) = name {
                    obj.insert("name".into(), J::String(n.clone()));
                }
                obj.insert("edges".into(), nums_to_json(edges));
                obj.insert("counts".into(), nums_to_json(counts));
            }
            ChartData::Heatmap { meta, values, x, y, color_scale } => {
                obj.insert("type".into(), "heatmap".into());
                meta.write_into(&mut obj);
                let rows: Vec<J> = values.iter().map(|r| nums_to_json(r)).collect();
                obj.insert("values".into(), J::Array(rows));
                if let Some(xs) = x {
                    obj.insert("x".into(), nums_to_json(xs));
                }
                if let Some(ys) = y {
                    obj.insert("y".into(), nums_to_json(ys));
                }
                if color_scale != "viridis" {
                    obj.insert("color_scale".into(), J::String(color_scale.clone()));
                }
            }
            ChartData::Box { meta, groups } => {
                obj.insert("type".into(), "box".into());
                meta.write_into(&mut obj);
                let arr: Vec<J> = groups
                    .iter()
                    .map(|g| {
                        let mut go = Map::new();
                        go.insert("name".into(), J::String(g.name.clone()));
                        go.insert("min".into(), num_to_json(g.min));
                        go.insert("q1".into(), num_to_json(g.q1));
                        go.insert("median".into(), num_to_json(g.median));
                        go.insert("q3".into(), num_to_json(g.q3));
                        go.insert("max".into(), num_to_json(g.max));
                        if !g.outliers.is_empty() {
                            go.insert("outliers".into(), nums_to_json(&g.outliers));
                        }
                        J::Object(go)
                    })
                    .collect();
                obj.insert("groups".into(), J::Array(arr));
            }
        }
        J::Object(obj)
    }

    /// The chart type name (`"line"`, `"scatter"`, etc.).
    pub fn kind(&self) -> &'static str {
        match self {
            ChartData::Line { .. } => "line",
            ChartData::Scatter { .. } => "scatter",
            ChartData::Bar { .. } => "bar",
            ChartData::Histogram { .. } => "histogram",
            ChartData::Heatmap { .. } => "heatmap",
            ChartData::Box { .. } => "box",
        }
    }

    /// The common metadata.
    pub fn meta(&self) -> &ChartMeta {
        match self {
            ChartData::Line { meta, .. }
            | ChartData::Scatter { meta, .. }
            | ChartData::Bar { meta, .. }
            | ChartData::Histogram { meta, .. }
            | ChartData::Heatmap { meta, .. }
            | ChartData::Box { meta, .. } => meta,
        }
    }
}

fn num_to_json(v: f64) -> J {
    if v.is_finite() { json!(v) } else { J::Null }
}

fn nums_to_json(vs: &[f64]) -> J {
    J::Array(vs.iter().map(|&v| num_to_json(v)).collect())
}

fn opt_string(obj: &Map<String, J>, key: &str) -> Result<Option<String>, String> {
    match obj.get(key) {
        None | Some(J::Null) => Ok(None),
        Some(J::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("Chart field '{key}' must be a string.")),
    }
}

fn req_nullable_nums(v: &J, field: &str) -> Result<Vec<f64>, String> {
    let arr =
        v.as_array().ok_or_else(|| format!("Chart field '{field}' must be an array of numbers or null."))?;
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        match item {
            J::Null => out.push(f64::NAN),
            J::Number(n) => out.push(n.as_f64().unwrap_or(f64::NAN)),
            _ => return Err(format!("Chart field '{field}' entry {i} must be a number or null.")),
        }
    }
    Ok(out)
}

fn req_finite_nums(v: &J, field: &str) -> Result<Vec<f64>, String> {
    let arr = v.as_array().ok_or_else(|| format!("Chart field '{field}' must be an array of numbers."))?;
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let Some(x) = item.as_f64() else {
            return Err(format!("Chart field '{field}' entry {i} must be a finite number."));
        };
        if !x.is_finite() {
            return Err(format!("Chart field '{field}' entry {i} must be finite."));
        }
        out.push(x);
    }
    Ok(out)
}

fn req_finite_num(obj: &Map<String, J>, key: &str, ctx: &str) -> Result<f64, String> {
    let Some(v) = obj.get(key).and_then(J::as_f64) else {
        return Err(format!("{ctx} field '{key}' must be a finite number."));
    };
    if !v.is_finite() {
        return Err(format!("{ctx} field '{key}' must be finite."));
    }
    Ok(v)
}

fn opt_color_scale(obj: &Map<String, J>) -> Result<String, String> {
    match obj.get("color_scale") {
        None | Some(J::Null) => Ok("viridis".into()),
        Some(J::String(s)) => {
            let lower = s.to_ascii_lowercase();
            if COLOR_SCALES.contains(&lower.as_str()) {
                Ok(lower)
            } else {
                Err(format!("Unknown color_scale '{s}'."))
            }
        }
        Some(_) => Err("Chart field 'color_scale' must be a string.".into()),
    }
}

fn parse_line(obj: &Map<String, J>, meta: ChartMeta) -> Result<ChartData, String> {
    let show_points = match obj.get("show_points") {
        None | Some(J::Null) => false,
        Some(J::Bool(b)) => *b,
        Some(_) => return Err("Chart field 'show_points' must be a boolean.".into()),
    };
    let series_arr = obj
        .get("series")
        .and_then(J::as_array)
        .ok_or_else(|| "Line chart is missing array field 'series'.".to_string())?;
    if series_arr.is_empty() {
        return Err("Line chart 'series' must not be empty.".into());
    }
    let mut series = Vec::with_capacity(series_arr.len());
    for (i, item) in series_arr.iter().enumerate() {
        let so = item.as_object().ok_or_else(|| format!("Line chart series {i} must be an object."))?;
        let name = opt_string(so, "name")?;
        let y_val = so.get("y").ok_or_else(|| format!("Line chart series {i} is missing 'y'."))?;
        let y = req_nullable_nums(y_val, &format!("series[{i}].y"))?;
        if y.is_empty() {
            return Err(format!("Line chart series {i} 'y' must not be empty."));
        }
        let x = match so.get("x") {
            None | Some(J::Null) => None,
            Some(xv) => {
                let xs = req_nullable_nums(xv, &format!("series[{i}].x"))?;
                if xs.len() != y.len() {
                    return Err(format!(
                        "Line chart series {i}: 'x' has length {} but 'y' has length {}.",
                        xs.len(),
                        y.len()
                    ));
                }
                Some(xs)
            }
        };
        series.push(LineSeries { name, x, y });
    }
    Ok(ChartData::Line { meta, series, show_points })
}

fn parse_scatter(obj: &Map<String, J>, meta: ChartMeta) -> Result<ChartData, String> {
    let name = opt_string(obj, "name")?;
    let x_val = obj.get("x").ok_or_else(|| "Scatter chart is missing field 'x'.".to_string())?;
    let y_val = obj.get("y").ok_or_else(|| "Scatter chart is missing field 'y'.".to_string())?;
    let x = req_nullable_nums(x_val, "x")?;
    let y = req_nullable_nums(y_val, "y")?;
    if x.len() != y.len() {
        return Err(format!("Scatter chart: 'x' has length {} but 'y' has length {}.", x.len(), y.len()));
    }
    if x.is_empty() {
        return Err("Scatter chart must have at least one point.".into());
    }
    let color = match obj.get("color") {
        None | Some(J::Null) => None,
        Some(cv) => {
            let cs = req_nullable_nums(cv, "color")?;
            if cs.len() != x.len() {
                return Err(format!(
                    "Scatter chart: 'color' has length {} but 'x' has length {}.",
                    cs.len(),
                    x.len()
                ));
            }
            Some(cs)
        }
    };
    let color_scale = opt_color_scale(obj)?;
    Ok(ChartData::Scatter { meta, name, x, y, color, color_scale })
}

fn parse_bar(obj: &Map<String, J>, meta: ChartMeta) -> Result<ChartData, String> {
    let labels_arr = obj
        .get("labels")
        .and_then(J::as_array)
        .ok_or_else(|| "Bar chart is missing array field 'labels'.".to_string())?;
    if labels_arr.is_empty() {
        return Err("Bar chart 'labels' must not be empty.".into());
    }
    let mut labels = Vec::with_capacity(labels_arr.len());
    for (i, item) in labels_arr.iter().enumerate() {
        let Some(s) = item.as_str() else {
            return Err(format!("Bar chart 'labels' entry {i} must be a string."));
        };
        labels.push(s.to_string());
    }
    let mode = match obj.get("mode") {
        None | Some(J::Null) => BarStackMode::Grouped,
        Some(v) => BarStackMode::parse(v)?,
    };
    let series_arr = obj
        .get("series")
        .and_then(J::as_array)
        .ok_or_else(|| "Bar chart is missing array field 'series'.".to_string())?;
    if series_arr.is_empty() {
        return Err("Bar chart 'series' must not be empty.".into());
    }
    let mut series = Vec::with_capacity(series_arr.len());
    for (i, item) in series_arr.iter().enumerate() {
        let so = item.as_object().ok_or_else(|| format!("Bar chart series {i} must be an object."))?;
        let name = opt_string(so, "name")?;
        let vals_v = so.get("values").ok_or_else(|| format!("Bar chart series {i} is missing 'values'."))?;
        let values = req_nullable_nums(vals_v, &format!("series[{i}].values"))?;
        if values.len() != labels.len() {
            return Err(format!(
                "Bar chart series {i}: 'values' has length {} but 'labels' has length {}.",
                values.len(),
                labels.len()
            ));
        }
        series.push(BarSeriesData { name, values });
    }
    Ok(ChartData::Bar { meta, labels, series, mode })
}

fn parse_histogram(obj: &Map<String, J>, meta: ChartMeta) -> Result<ChartData, String> {
    let name = opt_string(obj, "name")?;
    let edges_v = obj.get("edges").ok_or_else(|| "Histogram chart is missing field 'edges'.".to_string())?;
    let counts_v =
        obj.get("counts").ok_or_else(|| "Histogram chart is missing field 'counts'.".to_string())?;
    let edges = req_finite_nums(edges_v, "edges")?;
    let counts = req_finite_nums(counts_v, "counts")?;
    if edges.len() < 2 {
        return Err("Histogram chart 'edges' must have at least 2 values.".into());
    }
    if edges.windows(2).any(|w| w[1] <= w[0]) {
        return Err("Histogram chart 'edges' must be strictly increasing.".into());
    }
    if counts.len() + 1 != edges.len() {
        return Err(format!(
            "Histogram chart: 'counts' has length {} but 'edges' defines {} bins.",
            counts.len(),
            edges.len() - 1
        ));
    }
    if counts.iter().any(|&c| c < 0.0) {
        return Err("Histogram chart 'counts' must not be negative.".into());
    }
    Ok(ChartData::Histogram { meta, name, edges, counts })
}

fn parse_heatmap(obj: &Map<String, J>, meta: ChartMeta) -> Result<ChartData, String> {
    let rows_arr = obj
        .get("values")
        .and_then(J::as_array)
        .ok_or_else(|| "Heatmap is missing 2-D array field 'values'.".to_string())?;
    if rows_arr.is_empty() {
        return Err("Heatmap 'values' must not be empty.".into());
    }
    let mut values = Vec::with_capacity(rows_arr.len());
    let mut width = None;
    for (r, row_v) in rows_arr.iter().enumerate() {
        let row = req_nullable_nums(row_v, &format!("values[{r}]"))?;
        if row.is_empty() {
            return Err(format!("Heatmap row {r} must not be empty."));
        }
        match width {
            None => width = Some(row.len()),
            Some(w) if row.len() != w => {
                return Err(format!(
                    "Heatmap row {r} has length {len} but row 0 has length {w}.",
                    len = row.len()
                ));
            }
            Some(_) => {}
        }
        values.push(row);
    }
    let cols = width.unwrap_or(0);
    let rows = values.len();
    let x = match obj.get("x") {
        None | Some(J::Null) => None,
        Some(xv) => {
            let xs = req_finite_nums(xv, "x")?;
            if xs.len() != cols {
                return Err(format!("Heatmap 'x' has length {} but values has {cols} columns.", xs.len()));
            }
            if xs.windows(2).any(|w| w[1] <= w[0]) {
                return Err("Heatmap 'x' must be strictly increasing.".into());
            }
            Some(xs)
        }
    };
    let y = match obj.get("y") {
        None | Some(J::Null) => None,
        Some(yv) => {
            let ys = req_finite_nums(yv, "y")?;
            if ys.len() != rows {
                return Err(format!("Heatmap 'y' has length {} but values has {rows} rows.", ys.len()));
            }
            if ys.windows(2).any(|w| w[1] <= w[0]) {
                return Err("Heatmap 'y' must be strictly increasing.".into());
            }
            Some(ys)
        }
    };
    let color_scale = opt_color_scale(obj)?;
    Ok(ChartData::Heatmap { meta, values, x, y, color_scale })
}

fn parse_box(obj: &Map<String, J>, meta: ChartMeta) -> Result<ChartData, String> {
    let groups_arr = obj
        .get("groups")
        .and_then(J::as_array)
        .ok_or_else(|| "Box plot is missing array field 'groups'.".to_string())?;
    if groups_arr.is_empty() {
        return Err("Box plot 'groups' must not be empty.".into());
    }
    let mut groups = Vec::with_capacity(groups_arr.len());
    for (i, item) in groups_arr.iter().enumerate() {
        let ctx = format!("Box plot group {i}");
        let go = item.as_object().ok_or_else(|| format!("{ctx} must be an object."))?;
        let name = opt_string(go, "name")?.unwrap_or_else(|| format!("Group {}", i + 1));
        let min = req_finite_num(go, "min", &ctx)?;
        let q1 = req_finite_num(go, "q1", &ctx)?;
        let median = req_finite_num(go, "median", &ctx)?;
        let q3 = req_finite_num(go, "q3", &ctx)?;
        let max = req_finite_num(go, "max", &ctx)?;
        if !(min <= q1 && q1 <= median && median <= q3 && q3 <= max) {
            return Err(format!("{ctx}: min, q1, median, q3 and max must be in ascending order."));
        }
        let outliers = match go.get("outliers") {
            None | Some(J::Null) => Vec::new(),
            Some(ov) => req_finite_nums(ov, &format!("groups[{i}].outliers"))?,
        };
        groups.push(BoxGroup { name, min, q1, median, q3, max, outliers });
    }
    Ok(ChartData::Box { meta, groups })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_round_trips_and_keeps_nan_as_null() {
        let c = ChartData::Line {
            meta: ChartMeta { title: Some("Wave".into()), y_scale: ChartScale::Log, ..Default::default() },
            series: vec![LineSeries {
                name: Some("s1".into()),
                x: Some(vec![0.0, 1.0, 2.0]),
                y: vec![1.0, f64::NAN, 3.0],
            }],
            show_points: true,
        };
        let j = c.to_json();
        assert_eq!(j["series"][0]["y"][1], J::Null);
        let back = ChartData::parse(&j).unwrap();
        assert_eq!(back.kind(), "line");
        assert_eq!(back.meta().title.as_deref(), Some("Wave"));
        assert_eq!(back.meta().y_scale, ChartScale::Log);
        if let ChartData::Line { series, show_points, .. } = back {
            assert!(show_points);
            assert!(series[0].y[1].is_nan());
            assert_eq!(series[0].y[0], 1.0);
        } else {
            panic!("expected line");
        }
    }

    #[test]
    fn scatter_bar_hist_heatmap_box_round_trip() {
        let cases = [
            ChartData::Scatter {
                meta: ChartMeta::default(),
                name: Some("pts".into()),
                x: vec![1.0, 2.0],
                y: vec![3.0, 4.0],
                color: Some(vec![0.0, 1.0]),
                color_scale: "plasma".into(),
            },
            ChartData::Bar {
                meta: ChartMeta::default(),
                labels: vec!["a".into(), "b".into()],
                series: vec![BarSeriesData { name: Some("s".into()), values: vec![1.0, 2.0] }],
                mode: BarStackMode::Stacked,
            },
            ChartData::Histogram {
                meta: ChartMeta::default(),
                name: None,
                edges: vec![0.0, 1.0, 2.0],
                counts: vec![3.0, 5.0],
            },
            ChartData::Heatmap {
                meta: ChartMeta::default(),
                values: vec![vec![1.0, 2.0], vec![3.0, 4.0]],
                x: Some(vec![0.0, 1.0]),
                y: Some(vec![10.0, 20.0]),
                color_scale: "inferno".into(),
            },
            ChartData::Box {
                meta: ChartMeta::default(),
                groups: vec![BoxGroup {
                    name: "G1".into(),
                    min: 1.0,
                    q1: 2.0,
                    median: 3.0,
                    q3: 4.0,
                    max: 5.0,
                    outliers: vec![9.0],
                }],
            },
        ];
        for case in cases {
            let j = case.to_json();
            let parsed = ChartData::parse(&j).unwrap();
            assert_eq!(parsed, case);
        }
    }

    #[test]
    fn rejects_wrong_and_empty_values() {
        let bad = [
            json!(null),
            json!("hello"),
            json!(42),
            json!({}),
            json!({"type": "pie"}),
            json!({"type": "line", "series": []}),
            json!({"type": "line", "series": [{"y": []}]}),
            json!({"type": "line", "series": [{"x": [1], "y": [1, 2]}]}),
            json!({"type": "line", "series": [{"y": ["bad"]}]}),
            json!({"type": "line", "x_scale": "sqrt", "series": [{"y": [1]}]}),
            json!({"type": "scatter", "x": [1], "y": [1, 2]}),
            json!({"type": "scatter", "x": [], "y": []}),
            json!({"type": "scatter", "x": [1], "y": [2], "color": [1, 2]}),
            json!({"type": "scatter", "x": [1], "y": [2], "color_scale": "nope"}),
            json!({"type": "bar", "labels": [], "series": [{"values": []}]}),
            json!({"type": "bar", "labels": ["a"], "series": [{"values": [1, 2]}]}),
            json!({"type": "histogram", "edges": [1.0], "counts": []}),
            json!({"type": "histogram", "edges": [2.0, 1.0], "counts": [1]}),
            json!({"type": "histogram", "edges": [0.0, 1.0, 2.0], "counts": [1]}),
            json!({"type": "histogram", "edges": [0.0, 1.0], "counts": [-1]}),
            json!({"type": "heatmap", "values": []}),
            json!({"type": "heatmap", "values": [[1, 2], [3]]}),
            json!({"type": "box", "groups": []}),
            json!({"type": "box", "groups": [{"name": "a", "min": 5, "q1": 2, "median": 3, "q3": 4, "max": 6}]}),
        ];
        for v in bad {
            assert!(ChartData::parse(&v).is_err(), "expected error for {v}");
        }
    }

    #[test]
    fn from_plot_accepts_legacy_formats() {
        assert_eq!(ChartData::from_plot(&J::Null).unwrap(), None);
        assert_eq!(ChartData::from_plot(&json!([])).unwrap(), None);
        assert_eq!(ChartData::from_plot(&json!({"x": [1]})).unwrap(), None);
        let one = ChartData::from_plot(&json!([1, 2.5, null])).unwrap().unwrap();
        assert_eq!(one.kind(), "line");
        let multi = ChartData::from_plot(&json!({"x": [0, 1], "ys": [[1, 2], [3, 4]]})).unwrap().unwrap();
        if let ChartData::Line { series, .. } = multi {
            assert_eq!(series.len(), 2);
            assert_eq!(series[0].x.as_deref(), Some([0.0, 1.0].as_slice()));
        } else {
            panic!("expected line");
        }
        assert!(ChartData::from_plot(&json!("bad")).is_err());
    }
}

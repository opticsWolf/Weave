// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The analysis nodes: basic and advanced statistics, the histogram and
//! unique counts, the Z-score and IQR outlier filters, the NaN / Inf
//! handler, and the moving average and rolling aggregation (V6
//! `statistics.py`, `histogram.py`, `outlier.py`, `rolling.py`).
//!
//! The histogram follows `np.histogram`: its outer edges, the bin-width
//! rules of `np.histogram_bin_edges` (`auto`, `fd`, `doane`, `scott`,
//! `stone`, `rice`, `sturges`, `sqrt`), and the binning of uniform bins.
//! The exponential moving average is SciPy's `lfilter` (direct form II
//! transposed) of the EMA recurrence.

use std::cmp::Ordering;
use std::sync::Arc;

use weave_array::DType;
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

use crate::create::linspace_f64;
use crate::math::input;
use crate::nd::{self, Data, Fam, Nd, fam, round_f};
use crate::reduce::{self, Axis};
use crate::{DynamicHooks, entry, get_f64, get_i64, get_str, out};

const BOOL_SUBTRACT: &str =
    "Cannot compute percentiles or range on boolean values. Convert the input to numbers first.";

/// A float copy of *a* (`_as_float`): floats keep their dtype.
fn as_float(a: &Nd) -> Nd {
    if a.fam() == Fam::Float { a.clone() } else { a.astype(DType::F64) }
}

/// An axis value checked against *ndim* (negative ones count from the end).
fn check_axis(axis: i64, ndim: usize) -> Result<usize, String> {
    let n = ndim as i64;
    let a = if axis < 0 { axis + n } else { axis };
    if a < 0 || a >= n {
        return Err(format!("Axis {axis} is out of range for a {ndim}-D array."));
    }
    Ok(a as usize)
}

/// The NaN positions of *a* (none for integers and booleans).
fn isnan(a: &Nd) -> Vec<bool> {
    match &a.data {
        Data::Float(v) => v.iter().map(|x| x.is_nan()).collect(),
        Data::Complex(v) => v.iter().map(|z| z.re.is_nan() || z.im.is_nan()).collect(),
        _ => vec![false; a.size()],
    }
}

fn isinf(a: &Nd) -> Vec<bool> {
    match &a.data {
        Data::Float(v) => v.iter().map(|x| x.is_infinite()).collect(),
        Data::Complex(v) => v.iter().map(|z| z.re.is_infinite() || z.im.is_infinite()).collect(),
        _ => vec![false; a.size()],
    }
}

/// `a[keep]` (1-D, in C order).
fn select(a: &Nd, keep: &[bool]) -> Nd {
    let idx: Vec<usize> = keep.iter().enumerate().filter(|(_, k)| **k).map(|(i, _)| i).collect();
    let n = idx.len();
    a.take(&idx, vec![n])
}

/// *a* (a float array) with the positions *mask* marks set to *fill*.
fn set_where(a: &mut Nd, mask: &[bool], fill: impl Fn(usize) -> f64) {
    let d = a.dtype;
    if let Data::Float(v) = &mut a.data {
        for (i, m) in mask.iter().enumerate() {
            if *m {
                v[i] = round_f(d, fill(i));
            }
        }
    }
}

fn waiting(ctx: &mut Context, text: &str, outputs: &[&str]) -> Result<KernelOutput, KernelError> {
    ctx.display("status", text);
    nones(outputs)
}

fn nones(outputs: &[&str]) -> Result<KernelOutput, KernelError> {
    Ok(KernelOutput::Map(outputs.iter().map(|k| (k.to_string(), Value::None)).collect::<ValueMap>()))
}

fn cancelled() -> Result<KernelOutput, KernelError> {
    Ok(KernelOutput::Map(ValueMap::new()))
}

fn ignore_nan(inputs: &ValueMap) -> bool {
    weave_stdlib::py::truthy(&crate::get_or(inputs, "ignore_nan", Value::Bool(true)))
}

// --- statistics -------------------------------------------------------------

/// The statistic *op* (`nan*` when *nan*).
fn statistic(a: &Nd, op: &str, nan: bool, q: f64, axis: Axis, keepdims: bool) -> Result<Nd, String> {
    Ok(match op {
        "mean" if nan => reduce::nanmean(a, axis, keepdims),
        "mean" => reduce::mean(a, axis, keepdims),
        "median" => reduce::median(a, axis, keepdims, nan),
        "variance" if nan => reduce::nanvar(a, axis, keepdims, false),
        "variance" => reduce::var(a, axis, keepdims, false),
        "std" if nan => reduce::nanvar(a, axis, keepdims, true),
        "std" => reduce::var(a, axis, keepdims, true),
        "min" => reduce::extreme(a, axis, keepdims, false, nan)?,
        "max" => reduce::extreme(a, axis, keepdims, true, nan)?,
        "sum" if nan => reduce::nansum(a, axis, keepdims),
        "sum" => reduce::sum(a, axis, keepdims, None),
        "prod" if nan => reduce::nanprod(a, axis, keepdims),
        "prod" => reduce::prod(a, axis, keepdims),
        "percentile" if a.dtype == DType::Bool => return Err(BOOL_SUBTRACT.into()),
        "percentile" => reduce::percentile(a, q, axis, keepdims, nan),
        other => {
            return Err(format!(
                "Unknown statistic '{other}'. Choose mean, median, variance, std, min, max, sum, prod or percentile."
            ));
        }
    })
}

/// `BasicStatistics`: a statistic of the whole array.
#[derive(Default)]
pub struct BasicStatistics;
impl Kernel for BasicStatistics {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return cancelled();
        }
        let result = (|| -> Result<Option<Nd>, String> {
            let Some(a) = input(inputs, "A")? else { return Ok(None) };
            let q = get_f64(inputs, "percentile", "Percentile", 50.0)?;
            statistic(&a, &get_str(inputs, "op", "mean"), ignore_nan(inputs), q, None, false).map(Some)
        })();
        match result {
            Ok(None) => waiting(ctx, "Waiting for input A", &["result"]),
            Ok(Some(r)) => {
                let value = if r.size() == 1 { r.item_str() } else { "array".into() };
                ctx.display(
                    "status",
                    format!("elements: {}\ndtype: {}\nvalue: {value}", r.size(), r.dtype.name()),
                );
                out([("result", r.to_value())])
            }
            Err(e) => Err(KernelError::new(e)),
        }
    }
}

/// `AxisStatistics`: a statistic along an axis.
#[derive(Default)]
pub struct AdvancedStatistics;
impl Kernel for AdvancedStatistics {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return cancelled();
        }
        let result = (|| -> Result<Option<Nd>, String> {
            let Some(a) = input(inputs, "A")? else { return Ok(None) };
            let axis_val = get_i64(inputs, "axis", "Axis (-1 = flat)", -1)?;
            let keepdims = get_str(inputs, "keepdims", "false") == "true";
            let axis = if a.ndim() == 0 || axis_val == -1 {
                None
            } else {
                Some(check_axis(axis_val.min(a.ndim() as i64 - 1), a.ndim())?)
            };
            let q = get_f64(inputs, "percentile", "Percentile", 50.0)?;
            statistic(&a, &get_str(inputs, "op", "mean"), ignore_nan(inputs), q, axis, keepdims).map(Some)
        })();
        match result {
            Ok(None) => waiting(ctx, "Waiting for A", &["result"]),
            Ok(Some(r)) => {
                ctx.display(
                    "status",
                    format!("shape: ({})\nelements: {}\ndtype: {}", r.shape_str(), r.size(), r.dtype.name()),
                );
                out([("result", r.to_value())])
            }
            Err(e) => Err(KernelError::new(e)),
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(DynamicHooks("AxisStatistics")))
    }
}

// --- histogram --------------------------------------------------------------

/// The data of a histogram, as an array and as floats.
pub(crate) struct Sample {
    nd: Nd,
    x: Vec<f64>,
}

impl Sample {
    pub(crate) fn new(nd: Nd) -> Sample {
        let x = nd.to_f64();
        Sample { nd, x }
    }

    fn n(&self) -> f64 {
        self.x.len() as f64
    }

    /// `np.ptp(x)`.
    fn ptp(&self) -> Result<f64, String> {
        if self.nd.dtype == DType::Bool {
            return Err(BOOL_SUBTRACT.into());
        }
        let max = self.x.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let min = self.x.iter().copied().fold(f64::INFINITY, f64::min);
        Ok(max - min)
    }

    fn std(&self) -> f64 {
        reduce::var(&self.nd, None, false, true).to_f64()[0]
    }

    fn mean(&self) -> f64 {
        reduce::mean(&self.nd, None, false).to_f64()[0]
    }

    fn percentile(&self, q: f64) -> f64 {
        reduce::percentile(&self.nd, q, None, false, false).to_f64()[0]
    }

    fn select(&self, keep: &[bool]) -> Sample {
        Sample::new(select(&self.nd, keep))
    }
}

/// The counts of *x* in *n* equal bins over `first..=last` with *edges*
/// (`np.histogram`'s uniform-bin path).
fn bin_counts(x: &[f64], first: f64, last: f64, n: usize, edges: &[f64]) -> Vec<i64> {
    let mut counts = vec![0i64; n];
    let denom = last - first;
    for v in x.iter().copied().filter(|v| *v >= first && *v <= last) {
        let f = ((v - first) / denom) * n as f64;
        let mut i = nd::f64_to_i64(f);
        if i == n as i64 {
            i -= 1;
        }
        if v < edges[i as usize] {
            i -= 1;
        }
        if i != n as i64 - 1 && v >= edges[i as usize + 1] {
            i += 1;
        }
        counts[i as usize] += 1;
    }
    counts
}

/// `np.histogram(x, bins=n, range=(first, last))[0]`.
fn histogram_counts(x: &[f64], first: f64, last: f64, n: usize) -> Vec<i64> {
    let edges = linspace_f64(first, last, n as i64 + 1).expect("a positive count");
    bin_counts(x, first, last, n, &edges)
}

/// The bin width of rule *rule* (`_hist_bin_*`), for data within `range`.
fn rule_width(rule: &str, s: &Sample, range: (f64, f64)) -> Result<f64, String> {
    let n = s.n();
    let sturges = |s: &Sample| -> Result<f64, String> { Ok(s.ptp()? / (s.n().log2() + 1.0)) };
    let fd = |s: &Sample| -> f64 {
        let iqr = s.percentile(75.0) - s.percentile(25.0);
        2.0 * iqr * s.n().powf(-1.0 / 3.0)
    };
    Ok(match rule {
        "sqrt" => s.ptp()? / n.sqrt(),
        "sturges" => sturges(s)?,
        "rice" => s.ptp()? / (2.0 * n.powf(1.0 / 3.0)),
        "scott" => (24.0 * std::f64::consts::PI.powf(0.5) / n).powf(1.0 / 3.0) * s.std(),
        "fd" => fd(s),
        "auto" => {
            let fd_bw = fd(s);
            let st = sturges(s)?;
            if fd_bw != 0.0 { fd_bw.min(st) } else { st }
        }
        "doane" => {
            if s.x.len() > 2 {
                let sg1 = (6.0 * (n - 2.0) / ((n + 1.0) * (n + 3.0))).sqrt();
                let sigma = s.std();
                if sigma > 0.0 {
                    let mean = s.mean();
                    let temp: Vec<f64> = s.x.iter().map(|v| ((v - mean) / sigma).powf(3.0)).collect();
                    let g1 = reduce::mean(&Nd::floats(vec![temp.len()], temp), None, false).to_f64()[0];
                    return Ok(s.ptp()? / (1.0 + n.log2() + (1.0 + g1.abs() / sg1).log2()));
                }
            }
            0.0
        }
        "stone" => {
            let ptp = s.ptp()?;
            if s.x.len() <= 1 || ptp == 0.0 {
                return Ok(0.0);
            }
            let upper = 100usize.max(n.sqrt() as usize);
            let jhat = |nbins: usize| -> f64 {
                let hh = ptp / nbins as f64;
                let counts = histogram_counts(&s.x, range.0, range.1, nbins);
                let dot: f64 = counts.iter().map(|c| *c as f64 / n).map(|p| p * p).sum();
                (2.0 - (n + 1.0) * dot) / hh
            };
            let mut best = (1, jhat(1));
            for k in 2..=upper {
                let j = jhat(k);
                if j < best.1 {
                    best = (k, j);
                }
            }
            ptp / best.0 as f64
        }
        other => {
            return Err(format!(
                "Unknown bin rule '{other}'. Choose auto, fd, doane, scott, stone, rice, sturges or sqrt."
            ));
        }
    })
}

/// `_get_outer_edges`.
fn outer_edges(s: &Sample, range: Option<(f64, f64)>) -> Result<(f64, f64), String> {
    let f = weave_stdlib::py::float_repr;
    let (mut first, mut last) = match range {
        Some((lo, hi)) => {
            if lo > hi {
                return Err("Range maximum must be greater than range minimum.".into());
            }
            if !(lo.is_finite() && hi.is_finite()) {
                return Err(format!(
                    "Range [{}, {}] contains non-finite values. Use finite bounds.",
                    f(lo),
                    f(hi)
                ));
            }
            (lo, hi)
        }
        None if s.x.is_empty() => (0.0, 1.0),
        None => {
            let lo = s.x.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = s.x.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            if !(lo.is_finite() && hi.is_finite()) {
                return Err(format!(
                    "Data range [{}, {}] contains infinite values. Filter them out or set a custom range.",
                    f(lo),
                    f(hi)
                ));
            }
            (lo, hi)
        }
    };
    if first == last {
        first -= 0.5;
        last += 0.5;
    }
    Ok((first, last))
}

/// Maximum bins allowed for the `Histogram` node before returning an error.
const MAX_HISTOGRAM_BINS: usize = 1_000_000;

fn fmt_count_usize(n: usize) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

/// The number of equal bins rule *rule* picks (as `f64`, checked finite and >= 1).
fn rule_bins_f64(
    s: &Sample,
    rule: &str,
    range: Option<(f64, f64)>,
    (first, last): (f64, f64),
) -> Result<f64, String> {
    let kept = match range {
        Some(_) => {
            let keep: Vec<bool> = s.x.iter().map(|v| *v >= first && *v <= last).collect();
            (!keep.iter().all(|k| *k)).then(|| s.select(&keep))
        }
        None => None,
    };
    let data = kept.as_ref().unwrap_or(s);
    if data.x.is_empty() {
        return Ok(1.0);
    }
    let mut width = rule_width(rule, data, (first, last))?;
    if width == 0.0 {
        return Ok(1.0);
    }
    if fam(data.nd.dtype) == Fam::Int && width < 1.0 {
        width = 1.0;
    }
    let k = ((last - first) / width).ceil();
    if !k.is_finite() || k < 1.0 {
        return Err(
            "Could not compute a finite bin count. Set a fixed bin count or filter out invalid values."
                .into(),
        );
    }
    Ok(k)
}

/// Counts, strictly increasing edges, and optional original bin count if capped.
pub(crate) type CappedBins = (Vec<i64>, Vec<f64>, Option<usize>);

/// Compute histogram counts and strictly increasing bin edges.
///
/// When `cap_to_max` is `true`, a bin count above `max_bins` is clamped to
/// `max_bins` *before* building edges and the original requested count is
/// returned in the third tuple slot (for status reporting). When `false`, a
/// bin count above `max_bins` returns an error telling the user what to do.
///
/// When `cap_to_max` is `true`, if floating-point precision makes adjacent
/// edges equal (for example very close values around `1e9`), the bin count is
/// reduced until every edge strictly increases.
pub(crate) fn histogram_capped(
    s: &Sample,
    bins: Result<&str, usize>,
    range: Option<(f64, f64)>,
    max_bins: usize,
    cap_to_max: bool,
) -> Result<CappedBins, String> {
    let (mut first, mut last) = outer_edges(s, range)?;
    let (mut n, capped_from) = match bins {
        Err(n) => {
            let n = n.max(1);
            if n > max_bins {
                if cap_to_max {
                    (max_bins, Some(n))
                } else {
                    return Err(format!(
                        "Requested {} bins, above the limit of {}. Use a smaller fixed bin count.",
                        fmt_count_usize(n),
                        fmt_count_usize(max_bins)
                    ));
                }
            } else {
                (n, None)
            }
        }
        Ok(rule) => {
            let k = rule_bins_f64(s, rule, range, (first, last))?;
            if k > max_bins as f64 {
                if cap_to_max {
                    let req = if k > usize::MAX as f64 { usize::MAX } else { k as usize };
                    (max_bins, Some(req))
                } else {
                    let req_text =
                        if k > u128::MAX as f64 { format!("{k:.2e}") } else { fmt_count_usize(k as usize) };
                    return Err(format!(
                        "The '{rule}' rule asked for {req_text} bins (maximum {}). Use a fixed bin count, choose another rule, or remove outliers.",
                        fmt_count_usize(max_bins)
                    ));
                }
            } else {
                ((k as usize).max(1), None)
            }
        }
    };
    let mut edges = linspace_f64(first, last, n as i64 + 1)?;
    if cap_to_max {
        while n > 1 && edges.windows(2).any(|w| w[1] <= w[0]) {
            n /= 2;
            edges = linspace_f64(first, last, n as i64 + 1)?;
        }
        if edges.windows(2).any(|w| w[1] <= w[0]) {
            let step = (first.abs() * f64::EPSILON).max(1e-12);
            first -= step;
            last += step;
            n = 1;
            edges = vec![first, last];
        }
    }
    Ok((bin_counts(&s.x, first, last, n, &edges), edges, capped_from))
}

/// `np.histogram(a, bins, range)`: the counts and the edges (`bins`: a
/// rule name, or a bin count). Errors above 1,000,000 bins.
#[allow(dead_code)]
pub(crate) fn histogram(
    s: &Sample,
    bins: Result<&str, usize>,
    range: Option<(f64, f64)>,
) -> Result<(Vec<i64>, Vec<f64>), String> {
    let (counts, edges, _) = histogram_capped(s, bins, range, MAX_HISTOGRAM_BINS, false)?;
    Ok((counts, edges))
}

/// The histogram's counts and bin edges.
type Bins = (Vec<i64>, Vec<f64>);

/// `Histogram`.
#[derive(Default)]
pub struct Histogram;
impl Histogram {
    fn build(inputs: &ValueMap) -> Result<Option<Option<Bins>>, String> {
        let Some(a) = input(inputs, "A")? else { return Ok(None) };
        let a = a.ravel();
        let keep: Vec<bool> = isnan(&a).into_iter().map(|n| !n).collect();
        let a = select(&a, &keep);
        if a.size() == 0 {
            return Ok(Some(None));
        }
        let s = Sample::new(a);
        let rule = get_str(inputs, "bin_rule", "auto").split(' ').next().unwrap_or("").to_string();
        let bins = if get_str(inputs, "bin_mode", "auto_rule") == "auto_rule" {
            Ok(rule.as_str())
        } else {
            Err(get_i64(inputs, "bin_count", "Count", 10)?.max(1) as usize)
        };
        let range = if get_str(inputs, "use_range", "data_extents") == "custom_range" {
            let lo = get_f64(inputs, "range_min", "Min", 0.0)?;
            let mut hi = get_f64(inputs, "range_max", "Max", 1.0)?;
            if hi <= lo {
                hi = lo + 1e-9;
            }
            Some((lo, hi))
        } else {
            None
        };
        histogram(&s, bins, range).map(|r| Some(Some(r)))
    }
}
impl Kernel for Histogram {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        const OUTS: &[&str] = &["counts", "bin_edges"];
        if ctx.is_cancelled() {
            return cancelled();
        }
        match Self::build(inputs) {
            Ok(None) => waiting(ctx, "Waiting for A", OUTS),
            Ok(Some(None)) => waiting(ctx, "Empty or pure NaN array", OUTS),
            Ok(Some(Some((counts, edges)))) => {
                ctx.display("status", format!("Bins: {}", counts.len()));
                let (nc, ne) = (counts.len(), edges.len());
                out([
                    ("counts", Nd::ints(vec![nc], counts).to_value()),
                    ("bin_edges", Nd::floats(vec![ne], edges).to_value()),
                ])
            }
            Err(e) => Err(KernelError::new(e)),
        }
    }
}

// --- unique -----------------------------------------------------------------

/// NumPy's sort order of elements *i* and *j* of *data* (NaNs last).
fn cmp_elem(data: &Data, unsigned: bool, i: usize, j: usize) -> Ordering {
    let f = |a: f64, b: f64| match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        _ => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
    };
    match data {
        Data::Bool(v) => v[i].cmp(&v[j]),
        Data::Int(v) if unsigned => (v[i] as u64).cmp(&(v[j] as u64)),
        Data::Int(v) => v[i].cmp(&v[j]),
        Data::Float(v) => f(v[i], v[j]),
        Data::Complex(v) => f(v[i].re, v[j].re).then_with(|| f(v[i].im, v[j].im)),
    }
}

/// The unique rows of *rows* (`n` rows of *k* elements, flat): the first
/// row of each group in sorted order, the inverse and the counts.
fn unique_rows(rows: &Nd, n: usize, k: usize) -> (Vec<usize>, Vec<i64>, Vec<i64>) {
    let unsigned = nd::is_unsigned(rows.dtype);
    let cmp_row = |a: usize, b: usize| -> Ordering {
        for c in 0..k {
            let o = cmp_elem(&rows.data, unsigned, a * k + c, b * k + c);
            if o != Ordering::Equal {
                return o;
            }
        }
        Ordering::Equal
    };
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|a, b| cmp_row(*a, *b));
    let mut firsts = Vec::new();
    let mut counts: Vec<i64> = Vec::new();
    let mut inverse = vec![0i64; n];
    for (pos, &r) in order.iter().enumerate() {
        if pos == 0 || cmp_row(order[pos - 1], r) != Ordering::Equal {
            firsts.push(r);
            counts.push(0);
        }
        if let Some(c) = counts.last_mut() {
            *c += 1;
        }
        inverse[r] = firsts.len() as i64 - 1;
    }
    (firsts, inverse, counts)
}

/// `a.transpose(perm)` (a copy): axis `k` of the result is axis `perm[k]`.
fn transpose(a: &Nd, perm: &[usize]) -> Nd {
    let shape: Vec<usize> = perm.iter().map(|p| a.shape[*p]).collect();
    let src = nd::strides(&a.shape);
    let st: Vec<usize> = perm.iter().map(|p| src[*p]).collect();
    let total: usize = shape.iter().product();
    let ost = nd::strides(&shape);
    let idx: Vec<usize> = (0..total)
        .map(|i| {
            let mut rest = i;
            let mut off = 0;
            for (k, s) in ost.iter().enumerate() {
                off += (rest / s) * st[k];
                rest %= s;
            }
            off
        })
        .collect();
    a.take(&idx, shape)
}

/// `UniqueValues`.
#[derive(Default)]
pub struct Unique;
impl Unique {
    fn build(a: &Nd, axis: Option<usize>) -> (Nd, Nd, Nd) {
        match axis {
            None => {
                let flat = a.ravel();
                let (firsts, inverse, counts) = unique_rows(&flat, flat.size(), 1);
                let u = firsts.len();
                let values = flat.take(&firsts, vec![u]);
                // NumPy 2: a flattened unique's inverse has the input's shape.
                (values, Nd::ints(a.shape.clone(), inverse), Nd::ints(vec![u], counts))
            }
            Some(ax) => {
                // Axis `ax` first, the other axes flattened into rows.
                let mut perm = vec![ax];
                perm.extend((0..a.ndim()).filter(|k| *k != ax));
                let moved = transpose(a, &perm);
                let n = moved.shape[0];
                let rest = moved.shape[1..].to_vec();
                let k: usize = rest.iter().product();
                let (firsts, inverse, counts) = unique_rows(&moved, n, k);
                let u = firsts.len();
                let idx: Vec<usize> = firsts.iter().flat_map(|r| r * k..(r + 1) * k).collect();
                let mut shape = vec![u];
                shape.extend(rest);
                let values = moved.take(&idx, shape);
                let mut back: Vec<usize> = (1..a.ndim()).collect();
                back.insert(ax, 0);
                (transpose(&values, &back), Nd::ints(vec![n], inverse), Nd::ints(vec![u], counts))
            }
        }
    }
}
impl Kernel for Unique {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        const OUTS: &[&str] = &["values", "counts", "inverse_indices"];
        if ctx.is_cancelled() {
            return cancelled();
        }
        let result = (|| -> Result<Option<(Nd, Nd, Nd)>, String> {
            let Some(a) = input(inputs, "A")? else { return Ok(None) };
            let axis_val = get_i64(inputs, "axis", "Axis", 0)?;
            let axis = if get_str(inputs, "axis_mode", "flattened") == "flattened" {
                None
            } else {
                Some(check_axis(axis_val.min((a.ndim() as i64 - 1).max(0)), a.ndim())?)
            };
            Ok(Some(Self::build(&a, axis)))
        })();
        match result {
            Ok(None) => waiting(ctx, "Waiting for A", OUTS),
            Ok(Some((values, inverse, counts))) => {
                ctx.display("status", format!("Unique entries: {}", counts.size()));
                out([
                    ("values", values.to_value()),
                    ("counts", counts.to_value()),
                    ("inverse_indices", inverse.to_value()),
                ])
            }
            Err(e) => Err(KernelError::new(e)),
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(DynamicHooks("UniqueValues")))
    }
}

// --- outlier filters --------------------------------------------------------

/// `_axis`: `None` for -1, else held to the array's axes.
fn filter_axis(a: &Nd, axis_val: i64) -> Result<Axis, String> {
    if axis_val == -1 {
        return Ok(None);
    }
    check_axis(axis_val.min((a.ndim() as i64 - 1).max(0)), a.ndim()).map(Some)
}

/// `(lower, upper)`: kept-dims bounds in their float dtype.
type Bounds = (Nd, Nd);

/// `lo = p - k * spread`, `hi = q + k * spread` in *like*'s dtype.
fn bounds_of(like: &Nd, p: &[f64], q: &[f64], spread: &[f64], k: f64) -> Bounds {
    let d = like.dtype;
    let r = |x: f64| round_f(d, x);
    let lo = p.iter().zip(spread).map(|(p, s)| r(p - r(k * s))).collect();
    let hi = q.iter().zip(spread).map(|(q, s)| r(q + r(k * s))).collect();
    (Nd::new(d, like.shape.clone(), Data::Float(lo)), Nd::new(d, like.shape.clone(), Data::Float(hi)))
}

fn zscore_bounds(a: &Nd, axis: Axis, threshold: f64) -> Bounds {
    let mean = reduce::nanmean(a, axis, true);
    let std = reduce::nanvar(a, axis, true, true);
    let tiny = round_f(mean.dtype, 1e-10);
    let s: Vec<f64> = std.to_f64().into_iter().map(|v| if v == 0.0 { tiny } else { v }).collect();
    let m = mean.to_f64();
    bounds_of(&mean, &m, &m, &s, threshold)
}

fn iqr_bounds(a: &Nd, axis: Axis, mult: f64) -> Bounds {
    let q25 = reduce::percentile(a, 25.0, axis, true, true);
    let q75 = reduce::percentile(a, 75.0, axis, true, true);
    let r = |x: f64| round_f(q25.dtype, x);
    let (p, q) = (q25.to_f64(), q75.to_f64());
    let iqr: Vec<f64> = p.iter().zip(&q).map(|(p, q)| r(q - p)).collect();
    bounds_of(&q25, &p, &q, &iqr, mult)
}

/// `np.clip(v, lo, hi)`: `minimum(maximum(v, lo), hi)`, NaN propagating.
fn clip(v: f64, lo: f64, hi: f64) -> f64 {
    if v.is_nan() || lo.is_nan() || hi.is_nan() {
        return f64::NAN;
    }
    v.max(lo).min(hi)
}

/// The two outlier filters (`IQR`: the IQR rule, else the Z-score one).
#[derive(Default)]
pub struct OutlierFilter<const IQR: bool>;
impl<const IQR: bool> OutlierFilter<IQR> {
    fn build(inputs: &ValueMap) -> Result<Option<(Nd, Nd, usize)>, String> {
        let Some(a) = input(inputs, "A")? else { return Ok(None) };
        let axis = filter_axis(&a, get_i64(inputs, "axis", "Axis (-1 = flat)", -1)?)?;
        let (lo, hi) = if IQR {
            iqr_bounds(&a, axis, get_f64(inputs, "multiplier", "IQR Multiplier", 1.5)?)
        } else {
            zscore_bounds(&a, axis, get_f64(inputs, "threshold", "Z-Threshold", 3.0)?)
        };
        let shape = nd::broadcast_shapes(&[&a.shape, &lo.shape])?;
        let ia = nd::broadcast_index(&a.shape, &shape);
        let ib = nd::broadcast_index(&lo.shape, &shape);
        let x = a.to_f64();
        let (l, h) = (lo.to_f64(), hi.to_f64());
        let outliers: Vec<bool> = ia.iter().zip(&ib).map(|(i, j)| x[*i] < l[*j] || x[*i] > h[*j]).collect();
        let action = get_str(inputs, "action", "mask");
        let arr = match action.as_str() {
            "clip" => {
                let d = nd::result_type(a.dtype, lo.dtype);
                let v = ia.iter().zip(&ib).map(|(i, j)| clip(x[*i], l[*j], h[*j])).collect();
                Nd::new(d, shape.clone(), Data::Float(v))
            }
            "remove" => {
                let keep: Vec<bool> = outliers.iter().map(|o| !o).collect();
                select(&a, &keep)
            }
            "mask" => {
                let mut f = as_float(&a);
                set_where(&mut f, &outliers, |_| f64::NAN);
                f
            }
            _ => a.clone(),
        };
        let count = outliers.iter().filter(|o| **o).count();
        Ok(Some((arr, Nd::bools(shape, outliers), count)))
    }
}
impl<const IQR: bool> Kernel for OutlierFilter<IQR> {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        const OUTS: &[&str] = &["filtered", "outlier_mask"];
        if ctx.is_cancelled() {
            return cancelled();
        }
        match Self::build(inputs) {
            Ok(None) => waiting(ctx, "Waiting for A", OUTS),
            Ok(Some((arr, mask, count))) => {
                ctx.display("status", format!("Shape: ({})\nOutliers: {count}", arr.shape_str()));
                out([("filtered", arr.to_value()), ("outlier_mask", mask.to_value())])
            }
            Err(e) => Err(KernelError::new(e)),
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(DynamicHooks(if IQR { "IqrFilter" } else { "ZScoreFilter" })))
    }
}

// --- NaN / Inf handler ------------------------------------------------------

/// `CleanNaN`.
#[derive(Default)]
pub struct NaNHandler;
impl NaNHandler {
    fn build(inputs: &ValueMap) -> Result<Option<(Nd, Nd)>, String> {
        let Some(a) = input(inputs, "A")? else { return Ok(None) };
        let target = get_str(inputs, "target", "nan_only");
        let strategy = get_str(inputs, "strategy", "mean");
        let axis = filter_axis(&a, get_i64(inputs, "axis", "Compute Axis (-1 = flat)", -1)?)?;
        let mask: Vec<bool> = match target.as_str() {
            "nan_or_inf" => isnan(&a).into_iter().zip(isinf(&a)).map(|(n, i)| n || i).collect(),
            "inf_only" => isinf(&a),
            _ => isnan(&a),
        };
        let arr = if strategy == "drop" {
            let keep: Vec<bool> = mask.iter().map(|m| !m).collect();
            select(&a, &keep)
        } else {
            let mut arr = as_float(&a);
            if strategy == "fixed_scalar" {
                let fill = get_f64(inputs, "fill_value", "Fill Value", 0.0)?;
                set_where(&mut arr, &mask, |_| fill);
            } else {
                // `np.where(mask, np.nan, A)`, then its NaN-skipping statistic.
                let mut safe = as_float(&a);
                set_where(&mut safe, &mask, |_| f64::NAN);
                let stat = if strategy == "mean" {
                    reduce::nanmean(&safe, axis, true)
                } else {
                    reduce::median(&safe, axis, true, true)
                };
                let idx = nd::broadcast_index(&stat.shape, &a.shape);
                let s = stat.to_f64();
                set_where(&mut arr, &mask, |i| s[idx[i]]);
            }
            arr
        };
        Ok(Some((arr, Nd::bools(a.shape.clone(), mask))))
    }
}
impl Kernel for NaNHandler {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        const OUTS: &[&str] = &["cleaned", "mask"];
        if ctx.is_cancelled() {
            return cancelled();
        }
        match Self::build(inputs) {
            Ok(None) => waiting(ctx, "Waiting for A", OUTS),
            Ok(Some((arr, mask))) => {
                let handled = mask.to_bool().into_iter().filter(|m| *m).count();
                ctx.display("status", format!("Shape: ({})\nHandled: {handled}", arr.shape_str()));
                out([("cleaned", arr.to_value()), ("mask", mask.to_value())])
            }
            Err(e) => Err(KernelError::new(e)),
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(DynamicHooks("CleanNaN")))
    }
}

// --- rolling ----------------------------------------------------------------

/// `_prepare`: the array to roll over, its axis and the clamped window.
fn prepare(a: Nd, axis_val: i64, window: i64) -> Result<(Nd, usize, usize), String> {
    let (a, axis) = if axis_val == -1 {
        (a.ravel(), 0)
    } else {
        if a.ndim() == 0 {
            return Err(
                "Cannot select an axis on a 0-D (scalar) array. Use axis -1 or provide at least a 1-D array."
                    .into(),
            );
        }
        let ax = check_axis(axis_val.min(a.ndim() as i64 - 1), a.ndim())?;
        (a, ax)
    };
    let w = window.min(a.shape[axis] as i64).max(1) as usize;
    Ok((a, axis, w))
}

/// The flat offset in an array of strides *st* of element *i* of an array
/// of strides *ost*, with *shift* added to the coordinate on *axis*.
fn offset(i: usize, ost: &[usize], st: &[usize], axis: usize, shift: usize) -> usize {
    let mut rest = i;
    let mut off = 0;
    for (k, s) in ost.iter().enumerate() {
        let c = rest / s;
        rest %= s;
        off += if k == axis { (c + shift) * st[k] } else { c * st[k] };
    }
    off
}

/// `sliding_window_view(a, w, axis)`: the windows along a new last axis.
fn windows(a: &Nd, axis: usize, w: usize) -> Result<Nd, String> {
    let n = a.shape[axis];
    if w > n {
        return Err(format!("Window size ({w}) is larger than axis length ({n}). Reduce the window size."));
    }
    let mut shape = a.shape.clone();
    shape[axis] = n - w + 1;
    let st = nd::strides(&a.shape);
    let ost = nd::strides(&shape);
    let total: usize = shape.iter().product();
    let mut idx = Vec::with_capacity(total * w);
    for i in 0..total {
        let off = offset(i, &ost, &st, axis, 0);
        idx.extend((0..w).map(|j| off + j * st[axis]));
    }
    shape.push(w);
    Ok(a.take(&idx, shape))
}

/// `arr[..., start:, ...]` along *axis*.
fn slice_from(a: &Nd, axis: usize, start: usize) -> Nd {
    let n = a.shape[axis];
    let start = start.min(n);
    let mut shape = a.shape.clone();
    shape[axis] = n - start;
    let st = nd::strides(&a.shape);
    let ost = nd::strides(&shape);
    let total: usize = shape.iter().product();
    let idx: Vec<usize> = (0..total).map(|i| offset(i, &ost, &st, axis, start)).collect();
    a.take(&idx, shape)
}

/// `_pad_front`: *count* NaN rows before *a* along *axis*.
fn pad_front(a: &Nd, axis: usize, count: usize) -> Nd {
    let a = as_float(a);
    let mut shape = a.shape.clone();
    shape[axis] = count;
    let n: usize = shape.iter().product();
    let pad = Nd::new(a.dtype, shape, Data::Float(vec![f64::NAN; n]));
    nd::concatenate(&[pad, a], axis)
}

/// `scipy.signal.lfilter([alpha], [1, -(1 - alpha)], x, axis)`.
fn ema(a: &Nd, axis: usize, alpha: f64) -> Nd {
    let x = a.to_f64();
    let a1 = -(1.0 - alpha);
    let mut y = vec![0.0; x.len()];
    for lane in nd::lanes(&a.shape, axis) {
        let mut z = 0.0;
        for i in lane {
            let yn = z + alpha * x[i];
            z = x[i] * 0.0 - yn * a1;
            y[i] = yn;
        }
    }
    Nd::floats(a.shape.clone(), y)
}

/// The rolling nodes' inputs: the array, its axis, the window, the padding.
fn rolling_inputs(inputs: &ValueMap) -> Result<Option<(Nd, usize, usize, String)>, String> {
    let Some(a) = input(inputs, "A")? else { return Ok(None) };
    let (a, axis, w) = prepare(
        a,
        get_i64(inputs, "axis", "Axis (-1 = flat)", -1)?,
        get_i64(inputs, "window", "Window Size", 3)?,
    )?;
    Ok(Some((a, axis, w, get_str(inputs, "padding", "valid"))))
}

/// `MovingAverage`.
#[derive(Default)]
pub struct MovingAverage;
impl MovingAverage {
    fn build(inputs: &ValueMap) -> Result<Option<Nd>, String> {
        let Some((a, axis, w, padding)) = rolling_inputs(inputs)? else { return Ok(None) };
        if get_str(inputs, "op", "sma") == "ema" {
            let mut arr = ema(&a, axis, 2.0 / (w as f64 + 1.0));
            if padding == "valid" {
                arr = slice_from(&arr, axis, w - 1);
            } else if padding == "same" {
                let mut mask = vec![false; arr.size()];
                for lane in nd::lanes(&arr.shape, axis) {
                    for i in lane.into_iter().take(w - 1) {
                        mask[i] = true;
                    }
                }
                set_where(&mut arr, &mask, |_| f64::NAN);
            }
            return Ok(Some(arr));
        }
        let swv = windows(&a, axis, w)?;
        let last = swv.ndim() - 1;
        let arr = reduce::mean(&swv, Some(last), false);
        Ok(Some(if padding == "same" { pad_front(&arr, axis, w - 1) } else { arr }))
    }
}
impl Kernel for MovingAverage {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return cancelled();
        }
        match Self::build(inputs) {
            Ok(None) => waiting(ctx, "Waiting for input A", &["result"]),
            Ok(Some(arr)) => {
                ctx.display("status", format!("Output: ({})\nDtype: {}", arr.shape_str(), arr.dtype.name()));
                out([("result", arr.to_value())])
            }
            Err(e) => Err(KernelError::new(e)),
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(DynamicHooks("MovingAverage")))
    }
}

/// `RollingWindow`.
#[derive(Default)]
pub struct RollingAggregation;
impl RollingAggregation {
    fn build(inputs: &ValueMap) -> Result<Option<(Nd, String)>, String> {
        let Some((a, axis, w, padding)) = rolling_inputs(inputs)? else { return Ok(None) };
        let op = get_str(inputs, "op", "sum");
        let reduce_windows = |swv: &Nd| -> Result<Nd, String> {
            let last = Some(swv.ndim() - 1);
            Ok(match op.as_str() {
                "sum" => reduce::sum(swv, last, false, None),
                "min" => reduce::extreme(swv, last, false, false, false)?,
                "max" => reduce::extreme(swv, last, false, true, false)?,
                "median" => reduce::median(swv, last, false, false),
                "variance" => reduce::var(swv, last, false, false),
                "std" => reduce::var(swv, last, false, true),
                other => return Err(format!("Unknown operation {other}")),
            })
        };
        if !matches!(op.as_str(), "sum" | "min" | "max" | "median" | "variance" | "std") {
            return Err(format!("Unknown operation {op}"));
        }
        let arr = reduce_windows(&windows(&a, axis, w)?)?;
        let arr = if padding == "same" { pad_front(&arr, axis, w - 1) } else { arr };
        let label = match op.as_str() {
            "sum" => "Sum",
            "min" => "Min",
            "max" => "Max",
            "median" => "Median",
            "variance" => "Variance",
            "std" => "Standard Deviation",
            _ => op.as_str(),
        };
        Ok(Some((arr, label.to_string())))
    }
}
impl Kernel for RollingAggregation {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return cancelled();
        }
        match Self::build(inputs) {
            Ok(None) => waiting(ctx, "Waiting for A", &["result"]),
            Ok(Some((arr, op))) => {
                ctx.display("status", format!("Output: ({})\nMetric: {op}", arr.shape_str()));
                out([("result", arr.to_value())])
            }
            Err(e) => Err(KernelError::new(e)),
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(DynamicHooks("RollingWindow")))
    }
}

pub fn entries() -> Vec<Entry> {
    vec![
        entry::<BasicStatistics>("BasicStatistics"),
        entry::<AdvancedStatistics>("AxisStatistics"),
        entry::<Histogram>("Histogram"),
        entry::<Unique>("UniqueValues"),
        entry::<OutlierFilter<false>>("ZScoreFilter"),
        entry::<OutlierFilter<true>>("IqrFilter"),
        entry::<NaNHandler>("CleanNaN"),
        entry::<MovingAverage>("MovingAverage"),
        entry::<RollingAggregation>("RollingWindow"),
    ]
}

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The hypothesis-testing nodes (V6 `hypothesis.py`): the 1-sample,
//! independent and paired t-tests (`scipy.stats.ttest_1samp`, `ttest_ind`,
//! `ttest_rel`, NaNs omitted), the Shapiro-Wilk and D'Agostino K-squared
//! normality tests (`shapiro`, `normaltest`), and the one-way ANOVA
//! (`f_oneway`).
//!
//! Shapiro-Wilk follows SciPy 1.18's own algorithm (Royston 1995 in double
//! precision, `scipy.stats._morestats._swilk`), not the older Fortran.

use std::sync::Arc;

use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput};
use weave_core::value::ValueMap;

use crate::math::input;
use crate::nd::{self, Nd};
use crate::stats::{
    cancelled, f_sf, floats, lane_sets, mean, ndtri, norm_sf, omit_nan, shape_str, t_two_sided, var, waiting,
};
use crate::{DynamicHooks, entry, get_f64, get_i64, get_str, out};

const OUTS: &[&str] = &["statistic", "p_value"];

/// `_axis`: `None` for -1, else held to the array's axes (negative ones
/// count from the end, as NumPy does).
fn test_axis(a: &Nd, axis_val: i64) -> Result<Option<usize>, String> {
    if axis_val == -1 {
        return Ok(None);
    }
    let nd = a.ndim() as i64;
    let v = axis_val.min((nd - 1).max(0));
    let ax = if v < 0 { v + nd } else { v };
    if ax < 0 || ax >= nd.max(1) {
        return Err(format!("Axis {v} is out of range for a {nd}-D array."));
    }
    Ok(Some(ax as usize))
}

/// The arrays to test along an axis: flattened along axis 0 for `None`.
fn along(arrays: &[&Nd], axis: Option<usize>) -> (Vec<Nd>, usize) {
    match axis {
        None => (arrays.iter().map(|a| a.ravel()).collect(), 0),
        Some(ax) => (arrays.iter().map(|a| (*a).clone()).collect(), ax),
    }
}

/// A test's statistic and p-value per lane, as output arrays.
type Tested = (Vec<usize>, Vec<f64>, Vec<f64>);

fn per_lane(arrays: &[Nd], axis: usize, test: impl Fn(&[Vec<f64>]) -> (f64, f64)) -> Result<Tested, String> {
    let refs: Vec<&Nd> = arrays.iter().collect();
    let (shape, sets) = lane_sets(&refs, axis)?;
    let (s, p) = sets.iter().map(|lanes| test(lanes)).unzip();
    Ok((shape, s, p))
}

fn report(ctx: &mut Context, status: String, (shape, s, p): Tested) -> Result<KernelOutput, KernelError> {
    ctx.display("status", status);
    out([("statistic", floats(shape.clone(), s)), ("p_value", floats(shape, p))])
}

// --- t-tests ----------------------------------------------------------------

/// `ttest_1samp(x, popmean)` of one lane.
fn ttest_1samp(x: &[f64], popmean: f64) -> (f64, f64) {
    let x = omit_nan(x);
    let n = x.len() as f64;
    if x.is_empty() {
        return (f64::NAN, f64::NAN);
    }
    let t = (mean(&x) - popmean) / (var(&x, 1.0) / n).sqrt();
    (t, t_two_sided(t, n - 1.0))
}

/// `ttest_ind(a, b, equal_var)` of one pair of lanes.
fn ttest_ind(a: &[f64], b: &[f64], equal_var: bool) -> (f64, f64) {
    let (a, b) = (omit_nan(a), omit_nan(b));
    if a.is_empty() || b.is_empty() {
        return (f64::NAN, f64::NAN);
    }
    let (n1, n2) = (a.len() as f64, b.len() as f64);
    let (mut v1, mut v2) = (var(&a, 1.0), var(&b, 1.0));
    let (df, denom) = if equal_var {
        if n1 == 1.0 {
            v1 = 0.0;
        }
        if n2 == 1.0 {
            v2 = 0.0;
        }
        let df = n1 + n2 - 2.0;
        let svar = ((n1 - 1.0) * v1 + (n2 - 1.0) * v2) / df;
        (df, (svar * (1.0 / n1 + 1.0 / n2)).sqrt())
    } else {
        let (vn1, vn2) = (v1 / n1, v2 / n2);
        let df = (vn1 + vn2).powi(2) / (vn1.powi(2) / (n1 - 1.0) + vn2.powi(2) / (n2 - 1.0));
        (if df.is_nan() { 1.0 } else { df }, (vn1 + vn2).sqrt())
    };
    let t = (mean(&a) - mean(&b)) / denom;
    (t, t_two_sided(t, df))
}

/// `a - b`, broadcast (NumPy's error when the shapes do not fit).
fn difference(a: &Nd, b: &Nd) -> Result<Nd, String> {
    let shape = nd::broadcast_shapes(&[&a.shape, &b.shape])?;
    let (ia, ib) = (nd::broadcast_index(&a.shape, &shape), nd::broadcast_index(&b.shape, &shape));
    let (x, y) = (a.to_f64(), b.to_f64());
    Ok(Nd::floats(shape, ia.iter().zip(&ib).map(|(i, j)| x[*i] - y[*j]).collect()))
}

/// `TTest`.
#[derive(Default)]
pub struct TTest;
impl TTest {
    fn build(inputs: &ValueMap) -> Result<Result<Tested, &'static str>, String> {
        let Some(a) = input(inputs, "A")? else { return Ok(Err("Waiting for A")) };
        let axis = test_axis(&a, get_i64(inputs, "axis", "Axis (-1 = flat)", -1)?)?;
        let op = get_str(inputs, "op", "independent_two_sample");
        if op == "one_sample" {
            let popmean = get_f64(inputs, "popmean", "Pop. mean", 0.0)?;
            let (arrays, ax) = along(&[&a], axis);
            return per_lane(&arrays, ax, |l| ttest_1samp(&l[0], popmean)).map(Ok);
        }
        let Some(b) = input(inputs, "B")? else { return Ok(Err("Waiting for B")) };
        let (arrays, ax) = along(&[&a, &b], axis);
        if op == "independent_two_sample" {
            let equal_var = get_str(inputs, "equal_var", "student") == "student";
            return per_lane(&arrays, ax, |l| ttest_ind(&l[0], &l[1], equal_var)).map(Ok);
        }
        let diff = difference(&arrays[0], &arrays[1])?;
        per_lane(&[diff], ax, |l| ttest_1samp(&l[0], 0.0)).map(Ok)
    }
}
impl Kernel for TTest {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return cancelled();
        }
        match Self::build(inputs) {
            Ok(Err(text)) => waiting(ctx, text, OUTS),
            Ok(Ok(t)) => {
                let status = format!("Shape: ({})\nTest Complete", shape_str(&t.0));
                report(ctx, status, t)
            }
            Err(e) => Err(KernelError::new(e)),
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(DynamicHooks("TTest")))
    }
}

// --- normality --------------------------------------------------------------

/// `_swilk_w`: the statistic of sorted *y* with weights *a*.
fn swilk_w(y: &[f64], a: &[f64]) -> f64 {
    let num = a.iter().zip(y).map(|(a, y)| a * y).sum::<f64>().powi(2);
    let m = mean(y);
    let den: f64 = y.iter().map(|v| (v - m) * (v - m)).sum();
    num / den
}

/// `scipy.stats.shapiro(x)`.
fn shapiro(x: &[f64]) -> (f64, f64) {
    let n = x.len();
    if x.iter().any(|v| v.is_nan()) {
        return (f64::NAN, f64::NAN);
    }
    let mut y = x.to_vec();
    crate::reduce::sort_f64(&mut y);
    // Less a middle value of the unsorted sample (gh-15777).
    let shift = x[n / 2];
    for v in y.iter_mut() {
        *v -= shift;
    }
    if n == 3 {
        let c = std::f64::consts::SQRT_2 / 2.0;
        let w = swilk_w(&y, &[-c, 0.0, c]).clamp(0.75, 1.0);
        let p = (1.0 - 6.0 / std::f64::consts::PI * w.sqrt().acos()).clamp(0.0, 1.0);
        return (w, p);
    }
    let nf = n as f64;
    let m: Vec<f64> = (1..=n).map(|i| ndtri((i as f64 - 3.0 / 8.0) / (nf + 1.0 / 4.0))).collect();
    let u = nf.powf(-0.5);
    let mtm: f64 = m.iter().map(|v| v * v).sum();
    let c: Vec<f64> = m.iter().map(|v| mtm.powf(-0.5) * v).collect();
    let (mnm1, mn) = (m[n - 2], m[n - 1]);
    let (cnm1, cn) = (c[n - 2], c[n - 1]);
    let an = cn + 0.221157 * u - 0.147981 * u.powi(2) - 2.071190 * u.powi(3) + 4.434685 * u.powi(4)
        - 2.706056 * u.powi(5);
    let anm1 = cnm1 + 0.042981 * u - 0.293762 * u.powi(2) - 1.752461 * u.powi(3) + 5.682633 * u.powi(4)
        - 3.582633 * u.powi(5);
    let phi = if n <= 5 {
        (mtm - 2.0 * mn * mn) / (1.0 - 2.0 * an * an)
    } else {
        (mtm - 2.0 * mn * mn - 2.0 * mnm1 * mnm1) / (1.0 - 2.0 * an * an - 2.0 * anm1 * anm1)
    };
    let mut a: Vec<f64> = m.iter().map(|v| phi.powf(-0.5) * v).collect();
    if n > 5 {
        a[n - 2] = anm1;
        a[1] = -anm1;
    }
    a[n - 1] = an;
    a[0] = -an;
    let w = swilk_w(&y, &a);
    let (mu, sigma, gw) = if n <= 11 {
        let gamma = -2.273 + 0.459 * nf;
        let mu = 0.5440 - 0.39978 * nf + 0.025054 * nf.powi(2) - 0.0006714 * nf.powi(3);
        let sigma = (1.3822 - 0.77857 * nf + 0.062767 * nf.powi(2) - 0.0020322 * nf.powi(3)).exp();
        (mu, sigma, -(gamma - (1.0 - w).ln()).ln())
    } else {
        let u = nf.ln();
        let mu = -1.5861 - 0.31082 * u - 0.083751 * u.powi(2) + 0.0038915 * u.powi(3);
        let sigma = (-0.4803 - 0.082676 * u + 0.0030302 * u.powi(2)).exp();
        (mu, sigma, (1.0 - w).ln())
    };
    (w, norm_sf((gw - mu) / sigma))
}

/// The biased central moments 2, 3 and 4 of *x* (NaN for a constant one).
fn moments(x: &[f64]) -> (f64, f64, f64, bool) {
    let m = mean(x);
    let d: Vec<f64> = x.iter().map(|v| v - m).collect();
    let pow = |k: i32| mean(&d.iter().map(|v| v.powi(k)).collect::<Vec<_>>());
    let m2 = pow(2);
    let zero = m2 <= (f64::EPSILON * m).powi(2);
    (m2, pow(3), pow(4), zero)
}

/// `skewtest(x)`'s statistic.
fn skew_z(x: &[f64]) -> f64 {
    let n = x.len() as f64;
    let (m2, m3, _, zero) = moments(x);
    if n < 8.0 {
        return f64::NAN;
    }
    let b2 = if zero { f64::NAN } else { m3 / m2.powf(1.5) };
    let mut y = b2 * (((n + 1.0) * (n + 3.0)) / (6.0 * (n - 2.0))).sqrt();
    let beta2 = 3.0 * (n * n + 27.0 * n - 70.0) * (n + 1.0) * (n + 3.0)
        / ((n - 2.0) * (n + 5.0) * (n + 7.0) * (n + 9.0));
    let w2 = -1.0 + (2.0 * (beta2 - 1.0)).sqrt();
    let delta = 1.0 / (0.5 * w2.ln()).sqrt();
    let alpha = (2.0 / (w2 - 1.0)).sqrt();
    if y == 0.0 {
        y = 1.0;
    }
    delta * (y / alpha + ((y / alpha).powi(2) + 1.0).sqrt()).ln()
}

/// `kurtosistest(x)`'s statistic.
fn kurtosis_z(x: &[f64]) -> f64 {
    let n = x.len() as f64;
    let (m2, _, m4, zero) = moments(x);
    if n < 5.0 {
        return f64::NAN;
    }
    let b2 = if zero { f64::NAN } else { m4 / (m2 * m2) };
    let e = 3.0 * (n - 1.0) / (n + 1.0);
    let varb2 = 24.0 * n * (n - 2.0) * (n - 3.0) / ((n + 1.0) * (n + 1.0) * (n + 3.0) * (n + 5.0));
    let x = (b2 - e) / varb2.sqrt();
    let sqrtbeta1 = 6.0 * (n * n - 5.0 * n + 2.0) / ((n + 7.0) * (n + 9.0))
        * ((6.0 * (n + 3.0) * (n + 5.0)) / (n * (n - 2.0) * (n - 3.0))).sqrt();
    let a = 6.0 + 8.0 / sqrtbeta1 * (2.0 / sqrtbeta1 + (1.0 + 4.0 / (sqrtbeta1 * sqrtbeta1)).sqrt());
    let term1 = 1.0 - 2.0 / (9.0 * a);
    let denom = 1.0 + x * (2.0 / (a - 4.0)).sqrt();
    let term2 = if denom == 0.0 {
        f64::NAN
    } else {
        denom.signum() * ((1.0 - 2.0 / a) / denom.abs()).powf(1.0 / 3.0)
    };
    (term1 - term2) / (2.0 / (9.0 * a)).sqrt()
}

/// `normaltest(x)`: D'Agostino and Pearson's K-squared and its chi-squared
/// (2 degrees of freedom) p-value.
fn normaltest(x: &[f64]) -> (f64, f64) {
    let x = omit_nan(x);
    let (s, k) = (skew_z(&x), kurtosis_z(&x));
    let k2 = s * s + k * k;
    (k2, (-k2 / 2.0).exp())
}

/// `NormalityTest`.
#[derive(Default)]
pub struct NormalityTest;
impl NormalityTest {
    fn build(inputs: &ValueMap) -> Result<Result<Tested, String>, String> {
        let Some(a) = input(inputs, "A")? else { return Ok(Err("Waiting for A".into())) };
        if get_str(inputs, "op", "shapiro_wilk") == "shapiro_wilk" {
            let flat = a.ravel().to_f64();
            if flat.len() < 3 {
                return Err(format!("Shapiro-Wilk test requires at least 3 values (got {}).", flat.len()));
            }
            let (w, p) = shapiro(&flat);
            return Ok(Ok((Vec::new(), vec![w], vec![p])));
        }
        let axis = test_axis(&a, get_i64(inputs, "axis", "Axis (-1 = flat)", -1)?)?;
        let obs = match axis {
            None => a.size(),
            Some(ax) => a.shape.get(ax).copied().unwrap_or(1),
        };
        if obs < 8 {
            return Err(format!(
                "D'Agostino test requires at least 8 observations along the tested axis (got {obs})."
            ));
        }
        let (arrays, ax) = along(&[&a], axis);
        per_lane(&arrays, ax, |l| normaltest(&l[0])).map(Ok)
    }
}
impl Kernel for NormalityTest {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return cancelled();
        }
        match Self::build(inputs) {
            Ok(Err(text)) => waiting(ctx, &text, OUTS),
            Ok(Ok(t)) => {
                let p = if t.2.len() == 1 { weave_stdlib::py::float_repr(t.2[0]) } else { "Array".into() };
                report(ctx, format!("P-Value: {p}"), t)
            }
            Err(e) => Err(KernelError::new(e)),
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(DynamicHooks("NormalityTest")))
    }
}

// --- ANOVA ------------------------------------------------------------------

/// `f_oneway(*samples)` of one lane per group.
fn f_oneway(samples: &[Vec<f64>]) -> (f64, f64) {
    let k = samples.len() as f64;
    if samples.iter().any(|s| s.is_empty()) || samples.iter().all(|s| s.len() == 1) {
        return (f64::NAN, f64::NAN);
    }
    let all: Vec<f64> = samples.iter().flatten().copied().collect();
    let bign = all.len() as f64;
    let offset = mean(&all);
    let centred: Vec<f64> = all.iter().map(|v| v - offset).collect();
    let normalized_ss = centred.iter().sum::<f64>().powi(2) / bign;
    let sstot = centred.iter().map(|v| v * v).sum::<f64>() - normalized_ss;
    let ssbn = samples
        .iter()
        .map(|s| s.iter().map(|v| v - offset).sum::<f64>().powi(2) / s.len() as f64)
        .sum::<f64>()
        - normalized_ss;
    let sswn = sstot - ssbn;
    let (dfbn, dfwn) = (k - 1.0, bign - k);
    let mut f = (ssbn / dfbn) / (sswn / dfwn);
    let constant = |s: &[f64]| s.windows(2).all(|w| w[1] == w[0]);
    if samples.iter().all(|s| constant(s)) {
        f = f64::INFINITY;
    }
    if constant(&all) {
        f = f64::NAN;
    }
    (f, f_sf(dfbn, dfwn, f))
}

/// `OneWayAnova`.
#[derive(Default)]
pub struct Anova;
impl Anova {
    fn build(inputs: &ValueMap) -> Result<Result<(Tested, usize), String>, String> {
        let mut arrays = Vec::new();
        for g in ["A", "B", "C", "D"] {
            if let Some(a) = input(inputs, g)? {
                arrays.push(a);
            }
        }
        if arrays.len() < 2 {
            return Ok(Err(format!("Need >=2 groups (Found {})", arrays.len())));
        }
        let axis_val = get_i64(inputs, "axis", "Axis (-1 = flat)", -1)?;
        let refs: Vec<&Nd> = arrays.iter().collect();
        let (arrays, ax) =
            if axis_val == -1 { along(&refs, None) } else { along(&refs, test_axis(&arrays[0], axis_val)?) };
        let k = arrays.len();
        per_lane(&arrays, ax, f_oneway).map(|t| Ok((t, k)))
    }
}
impl Kernel for Anova {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return cancelled();
        }
        match Self::build(inputs) {
            Ok(Err(text)) => waiting(ctx, &text, OUTS),
            Ok(Ok((t, k))) => report(ctx, format!("Analyzed {k} group{}", if k == 1 { "" } else { "s" }), t),
            Err(e) => Err(KernelError::new(e)),
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(DynamicHooks("OneWayAnova")))
    }
}

pub fn entries() -> Vec<Entry> {
    vec![entry::<TTest>("TTest"), entry::<NormalityTest>("NormalityTest"), entry::<Anova>("OneWayAnova")]
}

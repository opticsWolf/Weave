// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The correlation nodes (V6 `correlation.py`): Pearson, Spearman and
//! Kendall's tau with their p-values (`scipy.stats.pearsonr`, `spearmanr`,
//! `kendalltau`), the correlation and covariance matrices (`np.corrcoef`,
//! `np.cov`) and the cross-correlation of two sequences
//! (`scipy.signal.correlate`, `correlation_lags`).
//!
//! The distributions are SciPy's, through the regularised incomplete beta
//! function and `erfc` of `statrs` rather than Cephes, so the p-values
//! agree with SciPy to about 1e-9. This module also holds the helpers the
//! hypothesis tests share (`tests_nodes`).

use num_complex::Complex64 as C;
use statrs::function::beta::beta_reg;
use statrs::function::erf::{erfc, erfc_inv};
use weave_array::DType;
use weave_core::kernels::Entry;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

use crate::math::{empty, input};
use crate::nd::{self, fam, Fam, Nd};
use crate::{entry, get_str, out};

// --- distributions ----------------------------------------------------------

/// The two-sided p-value of Student's *t* with *df* degrees of freedom
/// (`2 * t.sf(|t|)`).
pub(crate) fn t_two_sided(t: f64, df: f64) -> f64 {
    if t.is_nan() || df.is_nan() || df <= 0.0 {
        return f64::NAN;
    }
    if t.is_infinite() {
        return 0.0;
    }
    beta_reg(df / 2.0, 0.5, df / (df + t * t))
}

/// `special.fdtrc(dfn, dfd, f)`: the F distribution's survival function.
pub(crate) fn f_sf(dfn: f64, dfd: f64, f: f64) -> f64 {
    if f.is_nan() || dfn <= 0.0 || dfd <= 0.0 {
        return f64::NAN;
    }
    if f.is_infinite() {
        return 0.0;
    }
    if f <= 0.0 {
        return 1.0;
    }
    beta_reg(dfd / 2.0, dfn / 2.0, dfd / (dfd + dfn * f))
}

/// `special.ndtr(-z)`: the standard normal's survival function.
pub(crate) fn norm_sf(z: f64) -> f64 {
    0.5 * erfc(z / std::f64::consts::SQRT_2)
}

/// `special.ndtri(p)`: the standard normal's quantile function.
pub(crate) fn ndtri(p: f64) -> f64 {
    -std::f64::consts::SQRT_2 * erfc_inv(2.0 * p)
}

// --- lanes ------------------------------------------------------------------

/// The result shape, and for each result element the lane of every array.
pub(crate) type LaneSets = (Vec<usize>, Vec<Vec<Vec<f64>>>);

/// The lanes of *arrays* along *axis*, their other axes broadcast together
/// (SciPy's `_broadcast_array_shapes_remove_axis`): the result shape, and
/// for each result element the lane of every array.
pub(crate) fn lane_sets(arrays: &[&Nd], axis: usize) -> Result<LaneSets, String> {
    let mut moved = Vec::new();
    for a in arrays {
        let a = if a.ndim() == 0 { a.ravel() } else { (*a).clone() };
        if axis >= a.ndim() {
            return Err(format!("axis {axis} is out of bounds for array of dimension {}", a.ndim()));
        }
        moved.push(nd::move_axis_last(&a, axis));
    }
    let rests: Vec<Vec<usize>> = moved.iter().map(|m| m.shape[..m.ndim() - 1].to_vec()).collect();
    let refs: Vec<&[usize]> = rests.iter().map(|r| r.as_slice()).collect();
    let shape = nd::broadcast_shapes(&refs)?;
    let total: usize = shape.iter().product();
    let maps: Vec<Vec<usize>> = rests.iter().map(|r| nd::broadcast_index(r, &shape)).collect();
    let values: Vec<Vec<f64>> = moved.iter().map(|m| m.to_f64()).collect();
    let sets = (0..total)
        .map(|r| {
            moved
                .iter()
                .enumerate()
                .map(|(k, m)| {
                    let len = m.shape[m.ndim() - 1];
                    let start = maps[k][r] * len;
                    values[k][start..start + len].to_vec()
                })
                .collect()
        })
        .collect();
    Ok((shape, sets))
}

/// *x* without its NaNs (`nan_policy="omit"`).
pub(crate) fn omit_nan(x: &[f64]) -> Vec<f64> {
    x.iter().copied().filter(|v| !v.is_nan()).collect()
}

/// The mean of *x* (NumPy's pairwise sum).
pub(crate) fn mean(x: &[f64]) -> f64 {
    crate::reduce::lane_sum(x, |v| v) / x.len() as f64
}

/// The variance of *x* with *ddof*.
pub(crate) fn var(x: &[f64], ddof: f64) -> f64 {
    let m = mean(x);
    let d: Vec<f64> = x.iter().map(|v| (v - m) * (v - m)).collect();
    crate::reduce::lane_sum(&d, |v| v) / (x.len() as f64 - ddof)
}

/// Floats of *shape* as an output value.
pub(crate) fn floats(shape: Vec<usize>, v: Vec<f64>) -> Value {
    Nd::floats(shape, v).to_value()
}

pub(crate) fn empties(outputs: &[&str]) -> Result<KernelOutput, KernelError> {
    Ok(KernelOutput::Map(outputs.iter().map(|k| (k.to_string(), empty(DType::F64))).collect::<ValueMap>()))
}

pub(crate) fn waiting(ctx: &mut Context, text: &str, outputs: &[&str]) -> Result<KernelOutput, KernelError> {
    ctx.display("status", text);
    empties(outputs)
}

/// The `×`-joined dimensions of *shape* (`scalar` for none).
pub(crate) fn shape_str(shape: &[usize]) -> String {
    if shape.is_empty() {
        "scalar".into()
    } else {
        shape.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("×")
    }
}

// --- covariance and correlation matrices ------------------------------------

/// A variables × observations matrix (`np.array(m, ndmin=2)`, transposed
/// when the columns are the variables).
struct Rows {
    rows: Vec<Vec<C>>,
    complex: bool,
}

fn rows_of(m: &Nd, rowvar: bool) -> Result<Rows, String> {
    if m.ndim() > 2 {
        return Err("m has more than 2 dimensions".into());
    }
    let (r, c) = match m.ndim() {
        0 => (1, 1),
        1 => (1, m.shape[0]),
        _ => (m.shape[0], m.shape[1]),
    };
    let v = m.to_c();
    let mut rows: Vec<Vec<C>> = (0..r).map(|i| v[i * c..(i + 1) * c].to_vec()).collect();
    if !rowvar && r != 1 {
        rows = (0..c).map(|j| (0..r).map(|i| rows[i][j]).collect()).collect();
    }
    Ok(Rows { rows, complex: m.fam() == Fam::Complex })
}

fn concat_error(a: usize, b: usize) -> String {
    format!(
        "all the input array dimensions except for the concatenation axis must match exactly, but along dimension 1, the array at index 0 has size {a} and the array at index 1 has size {b}"
    )
}

/// `np.cov(m, y, rowvar, bias)`: the matrix, squeezed (one variable: 0-d).
fn cov(m: &Nd, y: Option<&Nd>, rowvar: bool, bias: bool) -> Result<Nd, String> {
    let mut x = rows_of(m, rowvar)?;
    if let Some(y) = y {
        let y = rows_of(y, rowvar)?;
        let (a, b) = (x.rows.first().map_or(0, Vec::len), y.rows.first().map_or(0, Vec::len));
        if a != b {
            return Err(concat_error(a, b));
        }
        x.rows.extend(y.rows);
        x.complex |= y.complex;
    }
    let k = x.rows.len();
    let n = x.rows.first().map_or(0, Vec::len);
    let fact = (n as f64 - if bias { 0.0 } else { 1.0 }).max(0.0);
    let centred: Vec<Vec<C>> = x
        .rows
        .iter()
        .map(|row| {
            let re: Vec<f64> = row.iter().map(|z| z.re).collect();
            let im: Vec<f64> = row.iter().map(|z| z.im).collect();
            let avg = C::new(
                crate::reduce::lane_sum(&re, |v| v) / n as f64,
                crate::reduce::lane_sum(&im, |v| v) / n as f64,
            );
            row.iter().map(|z| z - avg).collect()
        })
        .collect();
    let scale = 1.0 / fact;
    let mut c = Vec::with_capacity(k * k);
    for i in 0..k {
        for j in 0..k {
            let mut s = C::new(0.0, 0.0);
            for t in 0..n {
                s += centred[i][t] * centred[j][t].conj();
            }
            c.push(s * scale);
        }
    }
    let shape = if k == 1 { Vec::new() } else { vec![k, k] };
    Ok(if x.complex {
        Nd::complex(shape, c)
    } else {
        Nd::floats(shape, c.into_iter().map(|z| z.re).collect())
    })
}

/// `np.corrcoef(x, y)`.
fn corrcoef(m: &Nd, y: Option<&Nd>, rowvar: bool) -> Result<Nd, String> {
    let c = cov(m, y, rowvar, false)?;
    let complex = c.fam() == Fam::Complex;
    let pack = |shape: Vec<usize>, v: Vec<C>| {
        if complex {
            Nd::complex(shape, v)
        } else {
            Nd::floats(shape, v.into_iter().map(|z| z.re).collect())
        }
    };
    let mut v = c.to_c();
    if c.ndim() == 0 {
        // `np.diag` of a 0-d array fails: NumPy returns `c / c` — 1.0 away
        // from zero and NaN on it — so dividing a value by itself is the
        // behaviour being copied, not a mistake `clippy::eq_op` should fix.
        #[allow(clippy::eq_op)]
        let z = if complex { v[0] / v[0] } else { C::new(v[0].re / v[0].re, 0.0) };
        return Ok(pack(Vec::new(), vec![z]));
    }
    let k = c.shape[0];
    let sd: Vec<f64> = (0..k).map(|i| v[i * k + i].re.sqrt()).collect();
    let clip = |x: f64| if x.is_nan() { x } else { x.clamp(-1.0, 1.0) };
    for i in 0..k {
        for j in 0..k {
            let z = v[i * k + j];
            let z = C::new(z.re / sd[i] / sd[j], z.im / sd[i] / sd[j]);
            v[i * k + j] = C::new(clip(z.re), clip(z.im));
        }
    }
    Ok(pack(c.shape.clone(), v))
}

// --- correlation tests ------------------------------------------------------

/// `scipy.stats.rankdata(x)` (the average of tied ranks).
fn rankdata(x: &[f64]) -> Vec<f64> {
    let mut order: Vec<usize> = (0..x.len()).collect();
    order.sort_by(|a, b| x[*a].partial_cmp(&x[*b]).unwrap_or(std::cmp::Ordering::Equal));
    let mut ranks = vec![0.0; x.len()];
    let mut i = 0;
    while i < order.len() {
        let mut j = i;
        while j + 1 < order.len() && x[order[j + 1]] == x[order[i]] {
            j += 1;
        }
        let r = (i + j + 2) as f64 / 2.0;
        for k in i..=j {
            ranks[order[k]] = r;
        }
        i = j + 1;
    }
    ranks
}

/// `pearsonr(x, y)`.
fn pearson(x: &[f64], y: &[f64]) -> Result<(f64, f64), String> {
    let n = x.len();
    if n < 2 {
        return Err("`x` and `y` must have length at least 2.".into());
    }
    if x.iter().chain(y).any(|v| v.is_nan()) {
        return Ok((f64::NAN, f64::NAN));
    }
    let (mx, my) = (mean(x), mean(y));
    let xm: Vec<f64> = x.iter().map(|v| v - mx).collect();
    let ym: Vec<f64> = y.iter().map(|v| v - my).collect();
    let nx = xm.iter().map(|v| v * v).sum::<f64>().sqrt();
    let ny = ym.iter().map(|v| v * v).sum::<f64>().sqrt();
    if nx == 0.0 || ny == 0.0 {
        return Ok((f64::NAN, f64::NAN));
    }
    let r = xm.iter().zip(&ym).map(|(a, b)| (a / nx) * (b / ny)).sum::<f64>().clamp(-1.0, 1.0);
    if n == 2 {
        return Ok((r.signum(), 1.0));
    }
    let df = (n - 2) as f64;
    let p = if r.abs() == 1.0 { 0.0 } else { t_two_sided(r * (df / ((1.0 - r) * (1.0 + r))).sqrt(), df) };
    Ok((r, p))
}

/// Spearman's p-value of *rs* over *n* observations.
fn spearman_p(rs: f64, n: usize) -> f64 {
    let dof = n as f64 - 2.0;
    let t = rs * (dof / ((rs + 1.0) * (1.0 - rs))).max(0.0).sqrt();
    t_two_sided(t, dof)
}

/// `spearmanr(a, b, axis=1)` of the variables *rows*: the matrix, or the
/// pair's coefficient when there are two.
fn spearman_rows(rows: Vec<Vec<f64>>) -> Result<(Nd, Nd), String> {
    let n_vars = rows.len();
    let n_obs = rows.first().map_or(0, Vec::len);
    let nan = || Nd::floats(Vec::new(), vec![f64::NAN]);
    if n_obs <= 1 {
        return Ok((nan(), nan()));
    }
    let has_nan: Vec<bool> = rows.iter().map(|r| r.iter().any(|v| v.is_nan())).collect();
    if has_nan.iter().any(|h| *h) && n_vars <= 2 {
        return Ok((nan(), nan()));
    }
    let ranked: Vec<f64> = rows.iter().flat_map(|r| rankdata(r)).collect();
    let rs = corrcoef(&Nd::floats(vec![n_vars, n_obs], ranked), None, true)?;
    let mut r = rs.to_f64();
    let p: Vec<f64> = r.iter().map(|v| spearman_p(*v, n_obs)).collect();
    if n_vars == 2 {
        return Ok((Nd::floats(Vec::new(), vec![r[2]]), Nd::floats(Vec::new(), vec![p[2]])));
    }
    for i in 0..n_vars {
        for j in 0..n_vars {
            if has_nan[i] || has_nan[j] {
                r[i * n_vars + j] = f64::NAN;
            }
        }
    }
    Ok((Nd::floats(vec![n_vars, n_vars], r), Nd::floats(vec![n_vars, n_vars], p)))
}

/// `_kendall_p_exact(n, c)` (two-sided).
fn kendall_p_exact(n: usize, c: usize) -> f64 {
    let tot = n * (n - 1) / 2;
    let c = c.min(tot - c);
    let fact = |k: usize| (1..=k).fold(1.0f64, |a, i| a * i as f64);
    let prob = if n <= 2 {
        1.0
    } else if c == 0 {
        if n < 171 {
            2.0 / fact(n)
        } else {
            0.0
        }
    } else if c == 1 {
        if n < 172 {
            2.0 / fact(n - 1)
        } else {
            0.0
        }
    } else if 4 * c == n * (n - 1) {
        1.0
    } else {
        let mut new = vec![0.0; c + 1];
        new[0] = 1.0;
        new[1] = 1.0;
        let big = n >= 171;
        for j in 3..=n {
            let mut acc = 0.0;
            for v in new.iter_mut() {
                acc += *v;
                *v = if big { acc / j as f64 } else { acc };
            }
            if j <= c {
                let old = new.clone();
                for k in j..=c {
                    new[k] -= old[k - j];
                }
            }
        }
        let s: f64 = new.iter().sum();
        if big {
            s
        } else {
            2.0 * s / fact(n)
        }
    };
    prob.clamp(0.0, 1.0)
}

/// The tie groups of *v*: `(Σ t(t-1)/2, Σ t(t-1)(t-2), Σ t(t-1)(2t+5))`.
fn ties(v: &[f64]) -> (f64, f64, f64) {
    let mut s = v.to_vec();
    crate::reduce::sort_f64(&mut s);
    let (mut a, mut b, mut c) = (0.0, 0.0, 0.0);
    let mut i = 0;
    while i < s.len() {
        let mut j = i;
        while j + 1 < s.len() && s[j + 1] == s[i] {
            j += 1;
        }
        let t = (j - i + 1) as f64;
        if t > 1.0 {
            a += t * (t - 1.0) / 2.0;
            b += t * (t - 1.0) * (t - 2.0);
            c += t * (t - 1.0) * (2.0 * t + 5.0);
        }
        i = j + 1;
    }
    (a, b, c)
}

/// `kendalltau(x, y)` (tau-b; the exact p-value without ties for up to 33
/// observations, else the normal approximation).
fn kendall(x: &[f64], y: &[f64]) -> (f64, f64) {
    let size = x.len();
    if size == 0 || x.iter().chain(y).any(|v| v.is_nan()) {
        return (f64::NAN, f64::NAN);
    }
    let (mut con_minus_dis, mut dis) = (0i64, 0usize);
    let (mut xtie, mut ytie) = (0usize, 0usize);
    for i in 0..size {
        for j in i + 1..size {
            let (dx, dy) = (x[i] - x[j], y[i] - y[j]);
            if dx == 0.0 {
                xtie += 1;
            }
            if dy == 0.0 {
                ytie += 1;
            }
            let s = dx * dy;
            if s > 0.0 {
                con_minus_dis += 1;
            } else if s < 0.0 {
                con_minus_dis -= 1;
                dis += 1;
            }
        }
    }
    let tot = size * (size - 1) / 2;
    if xtie == tot || ytie == tot {
        return (f64::NAN, f64::NAN);
    }
    let cmd = con_minus_dis as f64;
    let tau = (cmd / ((tot - xtie) as f64).sqrt() / ((tot - ytie) as f64).sqrt()).clamp(-1.0, 1.0);
    let exact = xtie == 0 && ytie == 0 && (size <= 33 || dis.min(tot - dis) <= 1);
    let p = if exact {
        kendall_p_exact(size, tot - dis)
    } else {
        let (xt, x0, x1) = ties(x);
        let (yt, y0, y1) = ties(y);
        let n = size as f64;
        let m = n * (n - 1.0);
        let var =
            (m * (2.0 * n + 5.0) - x1 - y1) / 18.0 + (2.0 * xt * yt) / m + x0 * y0 / (9.0 * m * (n - 2.0));
        2.0 * norm_sf((cmd / var.sqrt()).abs())
    };
    (tau, p)
}

// --- the correlation node ---------------------------------------------------

/// The rows of a 1-D or 2-D array.
fn rows_f64(m: &Nd) -> Vec<Vec<f64>> {
    let v = m.to_f64();
    if m.ndim() < 2 {
        vec![v]
    } else {
        let c = m.shape[1];
        (0..m.shape[0]).map(|i| v[i * c..(i + 1) * c].to_vec()).collect()
    }
}

/// `NumpyCorrelationNode`.
#[derive(Default)]
pub struct Correlation;
impl Correlation {
    /// The statistic and p-value, or a status to show instead (`Err` inside).
    fn build(inputs: &ValueMap) -> Result<Result<(Nd, Nd), String>, String> {
        let Some(a) = input(inputs, "A")? else { return Ok(Err("Waiting for A".into())) };
        let b = input(inputs, "B")?;
        let op = get_str(inputs, "op", "Pearson (1D Pairwise)");
        let scalar = |v: f64| Nd::floats(Vec::new(), vec![v]);
        if op.contains("Pairwise") {
            let Some(b) = b else { return Ok(Err("Pairwise requires A & B".into())) };
            let (x, y) = (a.ravel().to_f64(), b.ravel().to_f64());
            if x.len() != y.len() {
                return Ok(Err(format!("Mismatch: {} vs {}", x.len(), y.len())));
            }
            let (s, p) = if op.contains("Pearson") {
                pearson(&x, &y)?
            } else if op.contains("Spearman") {
                let (s, p) = spearman_rows(vec![x, y])?;
                (s.to_f64()[0], p.to_f64()[0])
            } else {
                kendall(&x, &y)
            };
            return Ok(Ok((scalar(s), scalar(p))));
        }
        if op.contains("Pearson") {
            let stat = corrcoef(&a, b.as_ref(), true)?;
            let p = Nd::floats(stat.shape.clone(), vec![f64::NAN; stat.size()]).astype(stat.dtype);
            return Ok(Ok((stat, p)));
        }
        if op.contains("Spearman") {
            if a.ndim() > 2 || b.as_ref().is_some_and(|b| b.ndim() > 2) {
                return Err("spearmanr only handles 1-D or 2-D arrays".into());
            }
            let mut rows = rows_f64(&a);
            match &b {
                Some(b) => {
                    let more = rows_f64(b);
                    let (p, q) = (rows[0].len(), more[0].len());
                    if p != q {
                        return Err(concat_error(p, q));
                    }
                    rows.extend(more);
                }
                None if a.ndim() < 2 => {
                    return Err("`spearmanr` needs at least 2 variables to compare".into())
                }
                None => {}
            }
            return spearman_rows(rows).map(Ok);
        }
        Ok(Ok((Nd::empty(DType::F64), Nd::empty(DType::F64))))
    }
}
impl Kernel for Correlation {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        const OUTS: &[&str] = &["statistic", "p_value"];
        if ctx.is_cancelled() {
            return empties(OUTS);
        }
        match Self::build(inputs) {
            Ok(Err(text)) => waiting(ctx, &text, OUTS),
            Ok(Ok((s, p))) => {
                ctx.display("status", format!("Shape: ({})\nTest Complete", shape_str(&s.shape)));
                out([("statistic", s.to_value()), ("p_value", p.to_value())])
            }
            Err(e) => waiting(ctx, &format!("Error: {e}"), OUTS),
        }
    }
}

/// `NumpyCovarianceNode`.
#[derive(Default)]
pub struct Covariance;
impl Kernel for Covariance {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        const OUTS: &[&str] = &["covariance"];
        if ctx.is_cancelled() {
            return empties(OUTS);
        }
        let result = (|| -> Result<Option<Nd>, String> {
            let Some(a) = input(inputs, "A")? else { return Ok(None) };
            let b = input(inputs, "B")?;
            let rowvar = get_str(inputs, "rowvar", "True").contains("True");
            let bias = get_str(inputs, "bias", "Sample").contains("Population");
            cov(&a, b.as_ref(), rowvar, bias).map(Some)
        })();
        match result {
            Ok(None) => waiting(ctx, "Waiting for A", OUTS),
            Ok(Some(c)) => {
                ctx.display("status", format!("Shape: ({})", shape_str(&c.shape)));
                out([("covariance", c.to_value())])
            }
            Err(e) => waiting(ctx, &format!("Error: {e}"), OUTS),
        }
    }
}

// --- cross-correlation ------------------------------------------------------

/// `correlation_lags(n1, n2, mode)`.
fn correlation_lags(n1: usize, n2: usize, mode: &str) -> Vec<i64> {
    let (n1i, n2i) = (n1 as i64, n2 as i64);
    let full: Vec<i64> = (-n2i + 1..n1i).collect();
    match mode {
        "same" => {
            let len = full.len() as i64;
            let mid = len / 2;
            let bound = n1i / 2;
            let (lo, hi) =
                if n1 % 2 == 0 { (mid - bound, mid + bound) } else { (mid - bound, mid + bound + 1) };
            let (lo, hi) = (lo.clamp(0, len) as usize, hi.clamp(0, len) as usize);
            full[lo..hi.max(lo)].to_vec()
        }
        "valid" => {
            let bound = n1i - n2i;
            if bound >= 0 {
                (0..=bound).collect()
            } else {
                (bound..1).collect()
            }
        }
        _ => full,
    }
}

/// `scipy.signal.correlate(a, b, mode, method)` of 1-D arrays, and its lags
/// (every method computed directly: `fft` only rounds differently).
fn correlate(a: &Nd, b: &Nd, mode: &str, method: &str) -> Result<(Nd, Vec<i64>), String> {
    if !matches!(method, "auto" | "fft" | "direct") {
        return Err("Acceptable method flags are 'auto', 'direct', or 'fft'.".into());
    }
    if !matches!(mode, "full" | "same" | "valid") {
        return Err("acceptable mode flags are 'valid', 'same', or 'full'".into());
    }
    let (n1, n2) = (a.size(), b.size());
    let d = nd::result_type(a.dtype, b.dtype);
    if n1 == 0 || n2 == 0 {
        return Ok((Nd::empty(d), Vec::new()));
    }
    let lags = correlation_lags(n1, n2, mode);
    // The lags the values are at: "same" takes the middle n1 of the full
    // result (`_centered`), which `correlation_lags` can miss by one.
    let at_lags: Vec<i64> = if mode == "same" {
        let start = (n1 + n2 - 1 - n1) / 2;
        (0..n1).map(|k| (start + k) as i64 - (n2 as i64 - 1)).collect()
    } else {
        lags.clone()
    };
    // The i with 0 <= i < n2 and 0 <= i + lag < n1.
    let at = |lag: i64| -> std::ops::Range<usize> {
        let lo = (-lag).max(0) as usize;
        let hi = (n1 as i64 - lag).min(n2 as i64).max(0) as usize;
        lo..hi.max(lo)
    };
    let idx = |i: usize, l: i64| (i as i64 + l) as usize;
    let n = at_lags.len();
    let out = match fam(d) {
        Fam::Complex => {
            let (x, y) = (a.to_c(), b.to_c());
            let v = at_lags
                .iter()
                .map(|l| at(*l).fold(C::new(0.0, 0.0), |s, i| s + x[idx(i, *l)] * y[i].conj()))
                .collect();
            Nd::complex(vec![n], v).astype(d)
        }
        Fam::Float => {
            let (x, y) = (a.to_f64(), b.to_f64());
            let v = at_lags.iter().map(|l| at(*l).fold(0.0, |s, i| s + x[idx(i, *l)] * y[i])).collect();
            Nd::floats(vec![n], v).astype(d)
        }
        _ => {
            let (x, y) = (a.to_i64(), b.to_i64());
            let v = at_lags
                .iter()
                .map(|l| at(*l).fold(0i64, |s, i| s.wrapping_add(x[idx(i, *l)].wrapping_mul(y[i]))))
                .collect();
            Nd::ints(vec![n], v).astype(d)
        }
    };
    Ok((out, lags))
}

/// `NumpyCrossCorrelationNode`.
#[derive(Default)]
pub struct CrossCorrelation;
impl Kernel for CrossCorrelation {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        const OUTS: &[&str] = &["correlation", "lags"];
        if ctx.is_cancelled() {
            return empties(OUTS);
        }
        let result = (|| -> Result<Option<(Nd, Vec<i64>)>, String> {
            let (Some(a), Some(b)) = (input(inputs, "A")?, input(inputs, "B")?) else { return Ok(None) };
            correlate(
                &a.ravel(),
                &b.ravel(),
                &get_str(inputs, "mode", "full"),
                &get_str(inputs, "method", "auto"),
            )
            .map(Some)
        })();
        match result {
            Ok(None) => waiting(ctx, "Waiting for A and B", OUTS),
            Ok(Some((c, lags))) => {
                ctx.display("status", format!("Len: {}\nLags evaluated", c.size()));
                let n = lags.len();
                out([("correlation", c.to_value()), ("lags", Nd::ints(vec![n], lags).to_value())])
            }
            Err(e) => waiting(ctx, &format!("Error: {e}"), OUTS),
        }
    }
}

pub fn entries() -> Vec<Entry> {
    vec![
        entry::<Correlation>("NumpyCorrelationNode"),
        entry::<Covariance>("NumpyCovarianceNode"),
        entry::<CrossCorrelation>("NumpyCrossCorrelationNode"),
    ]
}

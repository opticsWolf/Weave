// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `Interpolate`: nearest-neighbour, linear, natural cubic spline, and
//! shape-preserving PCHIP interpolation. `x` need not be sorted; duplicate
//! `x` values are rejected with an error naming the repeated value.

use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::ValueMap;

use crate::out;

use super::{
    CANCEL_STRIDE, bad_choice, check_cancelled, check_same_len, finish, float_array_out, float_out_dtype,
    fmt_num, get_choice, read_real_1d, waiting,
};

#[derive(Default)]
pub struct Interpolate;

impl Kernel for Interpolate {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return super::cancelled();
        }
        let res = run_interpolate(inputs, ctx);
        finish(res, ctx)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outside {
    Error,
    Hold,
    Extrapolate,
}

fn run_interpolate(inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, String> {
    let x_opt = read_real_1d(inputs, "x", "x", "Interpolate", ctx)?;
    let y_opt = read_real_1d(inputs, "y", "y", "Interpolate", ctx)?;
    let new_x_opt = read_real_1d(inputs, "new_x", "new_x", "Interpolate", ctx)?;

    let mut missing = Vec::new();
    if x_opt.is_none() {
        missing.push("x");
    }
    if y_opt.is_none() {
        missing.push("y");
    }
    if new_x_opt.is_none() {
        missing.push("new_x");
    }
    if !missing.is_empty() {
        return waiting(ctx, &format!("Waiting for {}", missing.join(", ")), &["new_y"])
            .map_err(|e| e.message);
    }

    let (x_raw, x_dtype) = x_opt.unwrap();
    let (y_raw, y_dtype) = y_opt.unwrap();
    let (new_x, nx_dtype) = new_x_opt.unwrap();
    check_same_len(x_raw.len(), y_raw.len(), "x", "y")?;
    if x_raw.is_empty() {
        return Err("Inputs x and y are empty. Provide at least one known point.".into());
    }
    let out_dtype = float_out_dtype(&[x_dtype, y_dtype, nx_dtype]);

    let method = get_choice(inputs, "method", "linear");
    let outside = match get_choice(inputs, "outside", "error").as_str() {
        "error" => Outside::Error,
        "hold" => Outside::Hold,
        "extrapolate" => Outside::Extrapolate,
        other => return Err(bad_choice("Outside Range", other, "error, hold or extrapolate")),
    };

    // Sort by x ascending so unsorted or descending inputs work.
    let mut order: Vec<usize> = (0..x_raw.len()).collect();
    order.sort_by(|&a, &b| x_raw[a].partial_cmp(&x_raw[b]).unwrap_or(std::cmp::Ordering::Equal));
    let mut xs = Vec::with_capacity(x_raw.len());
    let mut ys = Vec::with_capacity(y_raw.len());
    for (k, &idx) in order.iter().enumerate() {
        if k % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        xs.push(x_raw[idx]);
        ys.push(y_raw[idx]);
    }
    for i in 1..xs.len() {
        if i % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        if xs[i] == xs[i - 1] {
            return Err(format!(
                "Input x contains the duplicate value {}. Every x value must be unique.",
                fmt_num(xs[i])
            ));
        }
    }

    let n = xs.len();
    let min_x = xs[0];
    let max_x = xs[n - 1];

    let new_y = match method.as_str() {
        "nearest" => eval_nearest(&xs, &ys, &new_x, outside, min_x, max_x, ctx)?,
        "linear" => {
            if n < 2 {
                return Err("Linear interpolation needs at least 2 points (got 1).".into());
            }
            eval_linear(&xs, &ys, &new_x, outside, min_x, max_x, ctx)?
        }
        "cubic" => {
            if n < 2 {
                return Err("Cubic spline interpolation needs at least 2 points (got 1).".into());
            }
            let coeffs = natural_cubic_coeffs(&xs, &ys, ctx)?;
            eval_cubic_pieces(&xs, &coeffs, &new_x, outside, min_x, max_x, ctx)?
        }
        "pchip" => {
            if n < 2 {
                return Err("PCHIP interpolation needs at least 2 points (got 1).".into());
            }
            let coeffs = pchip_coeffs(&xs, &ys, ctx)?;
            eval_cubic_pieces(&xs, &coeffs, &new_x, outside, min_x, max_x, ctx)?
        }
        other => return Err(bad_choice("Method", other, "nearest, linear, cubic or pchip")),
    };

    ctx.display("status", format!("{} points ({method})", new_y.len()));
    out([("new_y", float_array_out(new_y, out_dtype))]).map_err(|e| e.message)
}

fn check_bounds(t: f64, min_x: f64, max_x: f64, outside: Outside) -> Result<(), String> {
    if outside == Outside::Error && (t < min_x || t > max_x) {
        return Err(format!(
            "Query point {} is outside the known x range [{}, {}]. Change Outside Range to hold or extrapolate if needed.",
            fmt_num(t),
            fmt_num(min_x),
            fmt_num(max_x)
        ));
    }
    Ok(())
}

/// Find interval index `i` in `0..xs.len()-1` containing `t` (clamped to ends).
fn interval_index(xs: &[f64], t: f64) -> usize {
    let n = xs.len();
    let pos = xs.partition_point(|&v| v <= t);
    if pos == 0 {
        0
    } else if pos >= n {
        n - 2
    } else {
        pos - 1
    }
}

fn eval_nearest(
    xs: &[f64],
    ys: &[f64],
    new_x: &[f64],
    outside: Outside,
    min_x: f64,
    max_x: f64,
    ctx: &Context,
) -> Result<Vec<f64>, String> {
    let n = xs.len();
    let mut out = Vec::with_capacity(new_x.len());
    for (k, &t) in new_x.iter().enumerate() {
        if k % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        check_bounds(t, min_x, max_x, outside)?;
        if n == 1 || t <= min_x {
            out.push(ys[0]);
        } else if t >= max_x {
            out.push(ys[n - 1]);
        } else {
            let i = interval_index(xs, t);
            // Match SciPy interp1d(kind='nearest'): midpoint ties go left.
            if t - xs[i] <= xs[i + 1] - t {
                out.push(ys[i]);
            } else {
                out.push(ys[i + 1]);
            }
        }
    }
    Ok(out)
}

fn eval_linear(
    xs: &[f64],
    ys: &[f64],
    new_x: &[f64],
    outside: Outside,
    min_x: f64,
    max_x: f64,
    ctx: &Context,
) -> Result<Vec<f64>, String> {
    let n = xs.len();
    let mut out = Vec::with_capacity(new_x.len());
    for (k, &t) in new_x.iter().enumerate() {
        if k % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        check_bounds(t, min_x, max_x, outside)?;
        if outside == Outside::Hold {
            if t <= min_x {
                out.push(ys[0]);
                continue;
            }
            if t >= max_x {
                out.push(ys[n - 1]);
                continue;
            }
        }
        let i = interval_index(xs, t);
        let frac = (t - xs[i]) / (xs[i + 1] - xs[i]);
        out.push(ys[i] + frac * (ys[i + 1] - ys[i]));
    }
    Ok(out)
}

/// Cubic polynomial on `[xs[i], xs[i+1]]`: `a + b*dx + c*dx^2 + d*dx^3`.
struct CubicPiece {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
}

/// Natural cubic spline (`S''(x_0) = S''(x_{n-1}) = 0`) solved via the
/// tridiagonal Thomas algorithm in O(n) time.
fn natural_cubic_coeffs(xs: &[f64], ys: &[f64], ctx: &Context) -> Result<Vec<CubicPiece>, String> {
    let n = xs.len();
    if n == 2 {
        let slope = (ys[1] - ys[0]) / (xs[1] - xs[0]);
        return Ok(vec![CubicPiece { a: ys[0], b: slope, c: 0.0, d: 0.0 }]);
    }
    let m = n - 1;
    let mut h = Vec::with_capacity(m);
    for i in 0..m {
        if i % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        h.push(xs[i + 1] - xs[i]);
    }
    let mut delta = Vec::with_capacity(m);
    for i in 0..m {
        if i % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        delta.push((ys[i + 1] - ys[i]) / h[i]);
    }

    // Solve for second derivatives M[0..n] with M[0] = M[n-1] = 0.
    // Interior equations (i = 1..n-1):
    //   h[i-1]*M[i-1] + 2*(h[i-1] + h[i])*M[i] + h[i]*M[i+1] = 6*(delta[i] - delta[i-1])
    let k_len = n - 2;
    let mut c_prime = vec![0.0; k_len];
    let mut d_prime = vec![0.0; k_len];
    for idx in 0..k_len {
        if idx % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        let i = idx + 1;
        let sub = if idx == 0 { 0.0 } else { h[i - 1] };
        let diag = 2.0 * (h[i - 1] + h[i]);
        let sup = if idx + 1 == k_len { 0.0 } else { h[i] };
        let rhs = 6.0 * (delta[i] - delta[i - 1]);
        if idx == 0 {
            c_prime[0] = sup / diag;
            d_prime[0] = rhs / diag;
        } else {
            let denom = diag - sub * c_prime[idx - 1];
            c_prime[idx] = sup / denom;
            d_prime[idx] = (rhs - sub * d_prime[idx - 1]) / denom;
        }
    }

    let mut second = vec![0.0; n];
    for idx in (0..k_len).rev() {
        let val = if idx + 1 == k_len { d_prime[idx] } else { d_prime[idx] - c_prime[idx] * second[idx + 2] };
        second[idx + 1] = val;
    }

    let mut pieces = Vec::with_capacity(m);
    for i in 0..m {
        if i % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        let a = ys[i];
        let c = 0.5 * second[i];
        let d = (second[i + 1] - second[i]) / (6.0 * h[i]);
        let b = delta[i] - h[i] * (2.0 * second[i] + second[i + 1]) / 6.0;
        pieces.push(CubicPiece { a, b, c, d });
    }
    Ok(pieces)
}

/// SciPy-compatible PCHIP edge slope (non-centered three-point shape-preserving formula).
fn pchip_edge_slope(h0: f64, h1: f64, m0: f64, m1: f64) -> f64 {
    let mut d = ((2.0 * h0 + h1) * m0 - h0 * m1) / (h0 + h1);
    if d.signum() != m0.signum() {
        d = 0.0;
    } else if m0.signum() != m1.signum() && d.abs() > 3.0 * m0.abs() {
        d = 3.0 * m0;
    }
    d
}

/// Fritsch-Carlson / SciPy `PchipInterpolator` piecewise cubic coefficients.
fn pchip_coeffs(xs: &[f64], ys: &[f64], ctx: &Context) -> Result<Vec<CubicPiece>, String> {
    let n = xs.len();
    let m = n - 1;
    if n == 2 {
        let slope = (ys[1] - ys[0]) / (xs[1] - xs[0]);
        return Ok(vec![CubicPiece { a: ys[0], b: slope, c: 0.0, d: 0.0 }]);
    }

    let mut h = Vec::with_capacity(m);
    let mut mk = Vec::with_capacity(m);
    for i in 0..m {
        if i % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        let hi = xs[i + 1] - xs[i];
        h.push(hi);
        mk.push((ys[i + 1] - ys[i]) / hi);
    }

    let mut slopes = vec![0.0; n];
    slopes[0] = pchip_edge_slope(h[0], h[1], mk[0], mk[1]);
    slopes[n - 1] = pchip_edge_slope(h[m - 1], h[m - 2], mk[m - 1], mk[m - 2]);

    for k in 1..m {
        if k % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        let m0 = mk[k - 1];
        let m1 = mk[k];
        if m0 == 0.0 || m1 == 0.0 || m0.signum() != m1.signum() {
            slopes[k] = 0.0;
        } else {
            let w1 = 2.0 * h[k] + h[k - 1];
            let w2 = h[k] + 2.0 * h[k - 1];
            slopes[k] = (w1 + w2) / (w1 / m0 + w2 / m1);
        }
    }

    let mut pieces = Vec::with_capacity(m);
    for i in 0..m {
        if i % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        let hi = h[i];
        let y0 = ys[i];
        let d0 = slopes[i];
        let d1 = slopes[i + 1];
        let s = mk[i];
        let c = (3.0 * s - 2.0 * d0 - d1) / hi;
        let d = (d0 + d1 - 2.0 * s) / (hi * hi);
        pieces.push(CubicPiece { a: y0, b: d0, c, d });
    }
    Ok(pieces)
}

fn eval_cubic_pieces(
    xs: &[f64],
    pieces: &[CubicPiece],
    new_x: &[f64],
    outside: Outside,
    min_x: f64,
    max_x: f64,
    ctx: &Context,
) -> Result<Vec<f64>, String> {
    let last_x = xs[xs.len() - 1];
    let last_p = &pieces[pieces.len() - 1];
    let last_dx = last_x - xs[xs.len() - 2];
    let last_y = last_p.a + last_dx * (last_p.b + last_dx * (last_p.c + last_dx * last_p.d));

    let mut out = Vec::with_capacity(new_x.len());
    for (k, &t) in new_x.iter().enumerate() {
        if k % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        check_bounds(t, min_x, max_x, outside)?;
        if outside == Outside::Hold {
            if t <= min_x {
                out.push(pieces[0].a);
                continue;
            }
            if t >= max_x {
                out.push(last_y);
                continue;
            }
        }
        let i = interval_index(xs, t);
        let dx = t - xs[i];
        let p = &pieces[i];
        out.push(p.a + dx * (p.b + dx * (p.c + dx * p.d)));
    }
    Ok(out)
}

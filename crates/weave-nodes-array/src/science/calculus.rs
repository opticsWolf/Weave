// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Calculus nodes:
//! - `Integrate`: trapezoid and unequal-interval Simpson cumulative integration.
//! - `Differentiate`: central differences for interior points and second-order
//!   one-sided endpoints, supporting uneven and descending `x`.

use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

use crate::out;

use super::{
    CANCEL_STRIDE, bad_choice, check_cancelled, check_monotonic_x, check_same_len, checked_float_array_out,
    ensure_finite_scalar, finish, float_out_dtype, fmt_num, get_choice, index_grid, read_real_1d, waiting,
};

// --- Integrate --------------------------------------------------------------

#[derive(Default)]
pub struct Integrate;

impl Kernel for Integrate {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return super::cancelled();
        }
        let res = run_integrate(inputs, ctx);
        finish(res, ctx)
    }
}

fn run_integrate(inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, String> {
    let Some((y, y_dtype)) = read_real_1d(inputs, "y", "y", "Integrate", ctx)? else {
        return waiting(ctx, "Waiting for y", &["total", "running"]).map_err(|e| e.message);
    };
    if y.is_empty() {
        return Err("Input y is empty. Provide at least one value to integrate.".into());
    }
    let (x, x_dtype) = match read_real_1d(inputs, "x", "x", "Integrate", ctx)? {
        Some((xv, d)) => {
            check_same_len(xv.len(), y.len(), "x", "y")?;
            (xv, d)
        }
        None => (index_grid(y.len()), y_dtype),
    };
    check_monotonic_x(&x, "x", ctx)?;
    let out_dtype = float_out_dtype(&[y_dtype, x_dtype]);
    let method = get_choice(inputs, "method", "trapezoid");

    let (running, method_label) = match method.as_str() {
        "trapezoid" => (integrate_trapezoid(&x, &y, ctx)?, "Trapezoid"),
        "simpson" => (integrate_simpson(&x, &y, ctx)?, "Simpson"),
        other => return Err(bad_choice("Method", other, "Trapezoid or Simpson")),
    };
    let total = ensure_finite_scalar(running.last().copied().unwrap_or(0.0), "total")?;
    let running_val = checked_float_array_out(running, out_dtype, "running", ctx)?;

    ctx.display("status", format!("Total = {} ({method_label}, {} points)", fmt_num(total), y.len()));
    out([("total", Value::Float(total)), ("running", running_val)]).map_err(|e| e.message)
}

fn integrate_trapezoid(x: &[f64], y: &[f64], ctx: &Context) -> Result<Vec<f64>, String> {
    let n = y.len();
    let mut running = Vec::with_capacity(n);
    running.push(0.0);
    let mut acc = 0.0;
    for i in 1..n {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        let step = 0.5 * (y[i - 1] + y[i]) * (x[i] - x[i - 1]);
        acc += step;
        if !acc.is_finite() {
            return Err(format!(
                "Integral overflowed to infinity at position {i}. Try scaling the input values."
            ));
        }
        running.push(acc);
    }
    Ok(running)
}

/// Forward subinterval integral on `[x0, x1]` from quadratic through `(x0, y0), (x1, y1), (x2, y2)`.
#[inline]
fn simpson_subinterval(h0: f64, h1: f64, y0: f64, y1: f64, y2: f64) -> f64 {
    let hs = h0 + h1;
    let h0_hs = h0 / hs;
    let r = h0_hs * (h0 / h1);
    (h0 / 6.0) * ((3.0 - h0_hs) * y0 + (3.0 + r + h0_hs) * y1 - r * y2)
}

/// Unequal-interval cumulative Simpson rule.
/// `running[0] == 0.0`, length `n`, averaging forward and backward quadratic
/// estimates on interior subintervals for symmetry and higher accuracy.
fn integrate_simpson(x: &[f64], y: &[f64], ctx: &Context) -> Result<Vec<f64>, String> {
    let n = y.len();
    if n == 1 {
        return Ok(vec![0.0]);
    }
    if n == 2 {
        return integrate_trapezoid(x, y, ctx);
    }

    let mut running = Vec::with_capacity(n);
    running.push(0.0);
    let mut acc = 0.0;
    for i in 0..(n - 1) {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        let inc = if i == 0 {
            simpson_subinterval(x[1] - x[0], x[2] - x[1], y[0], y[1], y[2])
        } else if i + 1 == n - 1 {
            simpson_subinterval(x[n - 1] - x[n - 2], x[n - 2] - x[n - 3], y[n - 1], y[n - 2], y[n - 3])
        } else {
            let fwd = simpson_subinterval(x[i + 1] - x[i], x[i + 2] - x[i + 1], y[i], y[i + 1], y[i + 2]);
            let bwd = simpson_subinterval(x[i + 1] - x[i], x[i] - x[i - 1], y[i + 1], y[i], y[i - 1]);
            0.5 * (fwd + bwd)
        };
        acc += inc;
        if !acc.is_finite() {
            return Err(format!(
                "Integral overflowed to infinity at position {}. Try scaling the input values.",
                i + 1
            ));
        }
        running.push(acc);
    }
    Ok(running)
}

// --- Differentiate ----------------------------------------------------------

#[derive(Default)]
pub struct Differentiate;

impl Kernel for Differentiate {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return super::cancelled();
        }
        let res = run_differentiate(inputs, ctx);
        finish(res, ctx)
    }
}

fn run_differentiate(inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, String> {
    let Some((y, y_dtype)) = read_real_1d(inputs, "y", "y", "Differentiate", ctx)? else {
        return waiting(ctx, "Waiting for y", &["slope"]).map_err(|e| e.message);
    };
    if y.is_empty() {
        return Err("Input y is empty. Provide at least 2 points to differentiate.".into());
    }
    let (x, x_dtype) = match read_real_1d(inputs, "x", "x", "Differentiate", ctx)? {
        Some((xv, d)) => {
            check_same_len(xv.len(), y.len(), "x", "y")?;
            (xv, d)
        }
        None => (index_grid(y.len()), y_dtype),
    };
    let n = y.len();
    if n < 2 {
        return Err("Differentiate needs at least 2 points (got 1).".into());
    }
    check_monotonic_x(&x, "x", ctx)?;

    let out_dtype = float_out_dtype(&[y_dtype, x_dtype]);
    let slope = differentiate(&x, &y, ctx)?;
    let slope_val = checked_float_array_out(slope, out_dtype, "slope", ctx)?;
    ctx.display("status", format!("{n} points"));
    out([("slope", slope_val)]).map_err(|e| e.message)
}

/// Central differences for interior points and second-order one-sided differences
/// at endpoints, supporting uneven and descending `x` (matches `np.gradient(y, x, edge_order=2)`).
fn differentiate(x: &[f64], y: &[f64], ctx: &Context) -> Result<Vec<f64>, String> {
    let n = y.len();
    let mut out = Vec::with_capacity(n);
    if n == 2 {
        let s = (y[1] - y[0]) / (x[1] - x[0]);
        out.push(s);
        out.push(s);
        return Ok(out);
    }

    let hs0 = x[1] - x[0];
    let hd0 = x[2] - x[1];
    let a0 = -(2.0 * hs0 + hd0) / (hs0 * (hs0 + hd0));
    let b0 = (hs0 + hd0) / (hs0 * hd0);
    let c0 = -hs0 / (hd0 * (hs0 + hd0));
    out.push(a0 * y[0] + b0 * y[1] + c0 * y[2]);

    for i in 1..(n - 1) {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        let hs = x[i] - x[i - 1];
        let hd = x[i + 1] - x[i];
        let a = -hd / (hs * (hs + hd));
        let b = (hd - hs) / (hs * hd);
        let c = hs / (hd * (hs + hd));
        out.push(a * y[i - 1] + b * y[i] + c * y[i + 1]);
    }

    let hs1 = x[n - 2] - x[n - 3];
    let hd1 = x[n - 1] - x[n - 2];
    let a1 = hd1 / (hs1 * (hs1 + hd1));
    let b1 = -(hs1 + hd1) / (hs1 * hd1);
    let c1 = (2.0 * hd1 + hs1) / (hd1 * (hs1 + hd1));
    out.push(a1 * y[n - 3] + b1 * y[n - 2] + c1 * y[n - 1]);

    Ok(out)
}

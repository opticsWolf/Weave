// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `CurveFit`: linear, polynomial, and logarithmic least squares via
//! Householder QR on scaled `x`, and nonlinear models (exponential, power,
//! Gaussian, logistic) via damped least squares (Levenberg-Marquardt) in
//! normalized coordinates with unit-independent stopping rules.

use std::sync::Arc;

use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;

use crate::out;

use super::{
    CANCEL_STRIDE, bad_choice, check_cancelled, check_same_len, checked_float_array_out,
    ensure_finite_scalar, finish, float_out_dtype, fmt_num, get_choice, read_real_1d, waiting,
};

#[derive(Default)]
pub struct CurveFit;

impl Kernel for CurveFit {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return super::cancelled();
        }
        let res = run_curve_fit(inputs, ctx);
        finish(res, ctx)
    }
}

fn run_curve_fit(inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, String> {
    let Some((y, y_dtype)) = read_real_1d(inputs, "y", "y", "Curve Fit", ctx)? else {
        return waiting(ctx, "Waiting for y", &["fitted", "parameters", "r_squared"]).map_err(|e| e.message);
    };
    if y.is_empty() {
        return Err("Input y is empty. Provide data points to fit.".into());
    }
    let (x, x_dtype) = match read_real_1d(inputs, "x", "x", "Curve Fit", ctx)? {
        Some((xv, d)) => {
            check_same_len(xv.len(), y.len(), "x", "y")?;
            (xv, d)
        }
        None => (super::index_grid(y.len()), y_dtype),
    };
    let out_dtype = float_out_dtype(&[y_dtype, x_dtype]);

    let model = get_choice(inputs, "model", "linear");
    let max_iter = match inputs.get("max_iterations") {
        None | Some(Value::None) => 500i64,
        Some(v) => py::int_for("Max iterations", v)?,
    };
    if !(10..=10_000).contains(&max_iter) {
        return Err("Max iterations must be between 10 and 10000.".into());
    }

    let fit = match model.as_str() {
        "linear" => fit_polynomial(&x, &y, 1, ctx)?,
        "polynomial" => {
            let deg = match inputs.get("degree") {
                None | Some(Value::None) => 2i64,
                Some(v) => py::int_for("Degree", v)?,
            };
            if !(1..=10).contains(&deg) {
                return Err("Degree must be between 1 and 10.".into());
            }
            fit_polynomial(&x, &y, deg as usize, ctx)?
        }
        "exponential" => fit_exponential(&x, &y, max_iter as usize, ctx)?,
        "power" => fit_power(&x, &y, max_iter as usize, ctx)?,
        "logarithmic" => fit_logarithmic(&x, &y, ctx)?,
        "gaussian" => fit_gaussian(&x, &y, max_iter as usize, ctx)?,
        "logistic" => fit_logistic(&x, &y, max_iter as usize, ctx)?,
        other => {
            return Err(bad_choice(
                "Model",
                other,
                "Straight line, Polynomial, Exponential, Power, Logarithmic, Gaussian or Logistic",
            ));
        }
    };

    let r2 = ensure_finite_scalar(r_squared(&y, &fit.fitted, ctx)?, "R-squared")?;
    let mut params_map = ValueMap::new();
    for (k, v) in fit.params {
        ensure_finite_scalar(v, &format!("Parameter {k}"))?;
        params_map.insert(k, Value::Float(v));
    }
    let fitted_val = checked_float_array_out(fit.fitted, out_dtype, "fitted", ctx)?;
    let status = match fit.note {
        Some(note) => format!("{} (R² = {}, {note})", fit.formula, fmt_num(r2)),
        None => format!("{} (R² = {})", fit.formula, fmt_num(r2)),
    };
    ctx.display("status", status);
    out([
        ("fitted", fitted_val),
        ("parameters", Value::Map(Arc::new(params_map))),
        ("r_squared", Value::Float(r2)),
    ])
    .map_err(|e| e.message)
}

struct FitResult {
    fitted: Vec<f64>,
    params: Vec<(String, f64)>,
    formula: String,
    note: Option<String>,
}

fn require_points(n: usize, need: usize, model_label: &str) -> Result<(), String> {
    if n < need {
        return Err(format!(
            "{model_label} fit needs at least {need} data points (got {n}). Add more points or choose a simpler model."
        ));
    }
    Ok(())
}

fn check_positive_x(x: &[f64], model_label: &str, ctx: &Context) -> Result<(), String> {
    for (i, &xv) in x.iter().enumerate() {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        if xv <= 0.0 {
            return Err(format!(
                "{model_label} fit needs all x values to be positive, but x is {} at position {i}.",
                fmt_num(xv)
            ));
        }
    }
    Ok(())
}

fn r_squared(y: &[f64], fitted: &[f64], ctx: &Context) -> Result<f64, String> {
    let n = y.len() as f64;
    let mut sum = 0.0;
    let mut max_abs = 0.0f64;
    for (i, &v) in y.iter().enumerate() {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        sum += v;
        max_abs = max_abs.max(v.abs());
    }
    let mean = sum / n;
    let mut ss_res = 0.0;
    let mut ss_tot = 0.0;
    for i in 0..y.len() {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        let r = y[i] - fitted[i];
        let d = y[i] - mean;
        ss_res += r * r;
        ss_tot += d * d;
    }
    // Scale-invariant rounding check: a constant y fitted to machine precision has R² = 1.
    let round_floor = n * (max_abs.max(mean.abs()) * 1e-12).powi(2);
    if ss_tot <= round_floor {
        Ok(if ss_res <= round_floor { 1.0 } else { 0.0 })
    } else {
        Ok(1.0 - ss_res / ss_tot)
    }
}

/// Householder QR least squares solver for an `m x p` column-major matrix `a`
/// (`m >= p`) and right-hand side `b` of length `m`. Returns `p` coefficients.
fn solve_qr_ls(a: &mut [Vec<f64>], b: &mut [f64], ctx: &Context) -> Result<Vec<f64>, String> {
    let p = a.len();
    let m = b.len();
    debug_assert!(m >= p);

    let mut max_diag = 0.0f64;
    for k in 0..p {
        check_cancelled(ctx)?;
        let col = &a[k][k..m];
        let mut norm_sq = 0.0;
        for &val in col {
            norm_sq += val * val;
        }
        let norm = norm_sq.sqrt();
        if norm == 0.0 {
            return Err(
                "Too few distinct x values to determine all parameters. Add more varied x values or choose a simpler model."
                    .into(),
            );
        }
        let alpha = if a[k][k] >= 0.0 { -norm } else { norm };
        let r = (0.5 * (alpha * alpha - a[k][k] * alpha)).sqrt();
        if r == 0.0 {
            return Err(
                "The equations are nearly singular. Add more distinct x values or choose a simpler model."
                    .into(),
            );
        }
        let inv_2r = 1.0 / (2.0 * r);
        let mut v = vec![0.0; m - k];
        v[0] = (a[k][k] - alpha) * inv_2r;
        for i in 1..(m - k) {
            v[i] = a[k][k + i] * inv_2r;
        }

        a[k][k] = alpha;
        a[k][(k + 1)..m].fill(0.0);
        max_diag = max_diag.max(alpha.abs());

        for col_j in a.iter_mut().skip(k + 1) {
            let mut dot = 0.0;
            for (i, &vi) in v.iter().enumerate() {
                dot += vi * col_j[k + i];
            }
            let two_dot = 2.0 * dot;
            for (i, &vi) in v.iter().enumerate() {
                col_j[k + i] -= two_dot * vi;
            }
        }

        let mut dot = 0.0;
        for (i, &vi) in v.iter().enumerate() {
            dot += vi * b[k + i];
        }
        let two_dot = 2.0 * dot;
        for (i, &vi) in v.iter().enumerate() {
            b[k + i] -= two_dot * vi;
        }
    }

    let tol = max_diag * (m as f64) * 1e-13;
    for (k, col) in a.iter().enumerate() {
        if col[k].abs() <= tol || !col[k].is_finite() {
            return Err(
                "Too few distinct x values to determine all parameters. Add more varied x values or choose a simpler model."
                    .into(),
            );
        }
    }

    let mut x = vec![0.0; p];
    for k in (0..p).rev() {
        let mut sum = b[k];
        for (j, xj) in x.iter().enumerate().skip(k + 1) {
            sum -= a[j][k] * xj;
        }
        x[k] = sum / a[k][k];
    }
    Ok(x)
}

/// Center and scale values to `[-1, 1]`. Returns `(min, max, center, half_span)`.
fn bounds_and_scale(vals: &[f64], label: &str, ctx: &Context) -> Result<(f64, f64, f64, f64), String> {
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for (i, &v) in vals.iter().enumerate() {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        if v < min_v {
            min_v = v;
        }
        if v > max_v {
            max_v = v;
        }
    }
    let center = 0.5 * (min_v + max_v);
    let half_span = 0.5 * (max_v - min_v);
    if half_span == 0.0 || !half_span.is_finite() {
        return Err(format!(
            "All {label} values are identical. Provide at least two distinct values to fit."
        ));
    }
    Ok((min_v, max_v, center, half_span))
}

fn scale_y_unit(y: &[f64], model_label: &str, ctx: &Context) -> Result<(f64, f64, Vec<f64>), String> {
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for (i, &v) in y.iter().enumerate() {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        if v < min_y {
            min_y = v;
        }
        if v > max_y {
            max_y = v;
        }
    }
    let span = max_y - min_y;
    if span == 0.0 || !span.is_finite() {
        return Err(format!("{model_label} fit has nothing to fit because all y values are equal."));
    }
    let u = y.iter().map(|&v| (v - min_y) / span).collect();
    Ok((min_y, span, u))
}

fn scale_y_abs(y: &[f64], model_label: &str, ctx: &Context) -> Result<(f64, Vec<f64>), String> {
    let mut max_abs = 0.0f64;
    for (i, &v) in y.iter().enumerate() {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        max_abs = max_abs.max(v.abs());
    }
    if max_abs == 0.0 || !max_abs.is_finite() {
        return Err(format!("{model_label} fit has nothing to fit because all y values are zero."));
    }
    let u = y.iter().map(|&v| v / max_abs).collect();
    Ok((max_abs, u))
}

/// Convert polynomial coefficients in `t = (x - center) / scale` back to `x`.
fn unscale_poly(scaled_c: &[f64], center: f64, scale: f64) -> Vec<f64> {
    let d = scaled_c.len();
    let inv_s = 1.0 / scale;
    let shift = -center * inv_s;
    let mut acc = vec![0.0; d];
    for &ck in scaled_c.iter().rev() {
        let mut next = vec![0.0; d];
        for (j, &aj) in acc.iter().enumerate() {
            if aj == 0.0 {
                continue;
            }
            next[j] += aj * shift;
            if j + 1 < d {
                next[j + 1] += aj * inv_s;
            }
        }
        next[0] += ck;
        acc = next;
    }
    acc
}

fn eval_poly_scaled(
    x: &[f64],
    center: f64,
    scale: f64,
    coeffs: &[f64],
    ctx: &Context,
) -> Result<Vec<f64>, String> {
    let mut out = Vec::with_capacity(x.len());
    for (i, &xv) in x.iter().enumerate() {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        let t = (xv - center) / scale;
        let mut val = 0.0;
        for &c in coeffs.iter().rev() {
            val = val * t + c;
        }
        out.push(val);
    }
    Ok(out)
}

fn fmt_signed_term(val: f64, suffix: &str) -> String {
    if val < 0.0 {
        format!(" - {}{suffix}", fmt_num(val.abs()))
    } else {
        format!(" + {}{suffix}", fmt_num(val))
    }
}

fn fit_polynomial(x: &[f64], y: &[f64], degree: usize, ctx: &Context) -> Result<FitResult, String> {
    let p = degree + 1;
    let label = if degree == 1 { "Straight line" } else { "Polynomial" };
    require_points(x.len(), p, label)?;
    let (_, _, center, scale) = bounds_and_scale(x, "x", ctx)?;

    let m = x.len();
    let mut cols = vec![vec![0.0; m]; p];
    for i in 0..m {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        let t = (x[i] - center) / scale;
        let mut pow = 1.0;
        for col in &mut cols {
            col[i] = pow;
            pow *= t;
        }
    }
    let mut rhs = y.to_vec();
    let scaled_coeffs = solve_qr_ls(&mut cols, &mut rhs, ctx)?;
    let fitted = eval_poly_scaled(x, center, scale, &scaled_coeffs, ctx)?;
    let coeffs = unscale_poly(&scaled_coeffs, center, scale);

    if degree == 1 {
        let intercept = coeffs[0];
        let slope = coeffs[1];
        let formula = format!("y = {}*x{}", fmt_num(slope), fmt_signed_term(intercept, ""));
        Ok(FitResult {
            fitted,
            params: vec![("slope".into(), slope), ("intercept".into(), intercept)],
            formula,
            note: None,
        })
    } else {
        let mut formula = format!("y = {}", fmt_num(coeffs[0]));
        for (k, &ck) in coeffs.iter().enumerate().skip(1) {
            if k == 1 {
                formula.push_str(&fmt_signed_term(ck, "*x"));
            } else {
                formula.push_str(&fmt_signed_term(ck, &format!("*x^{k}")));
            }
        }
        let params = coeffs.into_iter().enumerate().map(|(k, c)| (format!("c{k}"), c)).collect();
        Ok(FitResult { fitted, params, formula, note: None })
    }
}

fn fit_logarithmic(x: &[f64], y: &[f64], ctx: &Context) -> Result<FitResult, String> {
    require_points(x.len(), 2, "Logarithmic")?;
    check_positive_x(x, "Logarithmic", ctx)?;
    let lx: Vec<f64> = x.iter().map(|v| v.ln()).collect();
    let (_, _, center, scale) = bounds_and_scale(&lx, "x", ctx)?;
    let m = x.len();
    let mut cols = vec![vec![1.0; m], vec![0.0; m]];
    for i in 0..m {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        cols[1][i] = (lx[i] - center) / scale;
    }
    let mut rhs = y.to_vec();
    let sc = solve_qr_ls(&mut cols, &mut rhs, ctx)?;
    let fitted = eval_poly_scaled(&lx, center, scale, &sc, ctx)?;
    let un = unscale_poly(&sc, center, scale);
    let intercept = un[0];
    let slope = un[1];
    let formula = format!("y = {}*ln(x){}", fmt_num(slope), fmt_signed_term(intercept, ""));
    Ok(FitResult {
        fitted,
        params: vec![("slope".into(), slope), ("intercept".into(), intercept)],
        formula,
        note: None,
    })
}

/// Damped least squares (Levenberg-Marquardt) in normalized coordinates
/// (where `t` and `u` are scaled to order 1), solving augmented QR systems.
/// Returns the converged parameters and final residuals `r = f(t; p) - u`.
fn levenberg_marquardt<F>(
    n: usize,
    init: Vec<f64>,
    max_iter: usize,
    ctx: &Context,
    mut eval: F,
) -> Result<(Vec<f64>, Vec<f64>), String>
where
    F: FnMut(&[f64], &mut [f64], &mut [Vec<f64>], &Context) -> Result<(), String>,
{
    let p = init.len();
    let mut params = init;
    let mut r = vec![0.0; n];
    let mut j = vec![vec![0.0; n]; p];
    eval(&params, &mut r, &mut j, ctx)?;

    let cost_of = |res: &[f64]| -> f64 { 0.5 * res.iter().map(|v| v * v).sum::<f64>() };
    let mut cost = cost_of(&r);
    if !cost.is_finite() {
        return Err(
            "Starting values for the fit produced non-finite residuals. Try a different model or check the data."
                .into(),
        );
    }
    let init_r_norm = (2.0 * cost).sqrt().max(f64::MIN_POSITIVE);

    let mut lambda = 1e-3f64;
    let mut trial_params = vec![0.0; p];
    let mut trial_r = vec![0.0; n];
    let mut trial_j = vec![vec![0.0; n]; p];

    for _iter in 0..max_iter {
        check_cancelled(ctx)?;

        let mut grad_max = 0.0f64;
        let mut scale_d = vec![0.0; p];
        for k in 0..p {
            let mut g = 0.0;
            let mut col_sq = 0.0;
            for i in 0..n {
                let jik = j[k][i];
                g += jik * r[i];
                col_sq += jik * jik;
            }
            grad_max = grad_max.max(g.abs());
            scale_d[k] = col_sq.sqrt().max(1e-12);
        }
        let r_norm = (2.0 * cost).sqrt();
        if grad_max <= 1e-12 * r_norm.max(init_r_norm) {
            return Ok((params, r));
        }

        let mut accepted = false;
        for _ in 0..40 {
            check_cancelled(ctx)?;
            let damp = lambda.sqrt();
            let mut aug_cols = vec![vec![0.0; n + p]; p];
            for k in 0..p {
                aug_cols[k][..n].copy_from_slice(&j[k]);
                aug_cols[k][n + k] = damp * scale_d[k];
            }
            let mut aug_rhs = vec![0.0; n + p];
            for i in 0..n {
                aug_rhs[i] = -r[i];
            }
            let step = match solve_qr_ls(&mut aug_cols, &mut aug_rhs, ctx) {
                Ok(s) => s,
                Err(e) if e == super::CANCEL_SENTINEL => return Err(e),
                Err(_) => {
                    lambda *= 10.0;
                    if lambda > 1e16 {
                        break;
                    }
                    continue;
                }
            };

            let mut step_norm_rel = 0.0f64;
            let mut finite = true;
            for k in 0..p {
                let np = params[k] + step[k];
                if !np.is_finite() {
                    finite = false;
                    break;
                }
                trial_params[k] = np;
                let denom = params[k].abs().max(1.0);
                step_norm_rel = step_norm_rel.max((step[k] / denom).abs());
            }
            if !finite {
                lambda *= 10.0;
                if lambda > 1e16 {
                    break;
                }
                continue;
            }

            eval(&trial_params, &mut trial_r, &mut trial_j, ctx)?;
            let trial_cost = cost_of(&trial_r);
            if trial_cost.is_finite() && trial_cost <= cost {
                let cost_change = (cost - trial_cost) / cost.max(1e-30);
                params.copy_from_slice(&trial_params);
                r.copy_from_slice(&trial_r);
                for k in 0..p {
                    j[k].copy_from_slice(&trial_j[k]);
                }
                cost = trial_cost;
                lambda = (lambda * 0.3).max(1e-14);
                accepted = true;
                if (cost_change < 1e-12 && step_norm_rel < 1e-9) || step_norm_rel < 1e-12 {
                    return Ok((params, r));
                }
                break;
            } else {
                lambda *= 10.0;
                if lambda > 1e16 {
                    break;
                }
            }
        }
        if !accepted {
            if r_norm == 0.0 || grad_max <= 1e-8 * r_norm.max(init_r_norm) {
                return Ok((params, r));
            }
            return Err(
                "The curve fit did not settle to a solution. Try a different model, cleaner data, or more data points."
                    .into(),
            );
        }
    }

    Err(format!(
        "The curve fit did not settle within {max_iter} iterations. Try increasing Max iterations, choosing a different model, or checking the data."
    ))
}

fn fit_exponential(x: &[f64], y: &[f64], max_iter: usize, ctx: &Context) -> Result<FitResult, String> {
    require_points(x.len(), 2, "Exponential")?;
    let (_, _, x_center, x_half) = bounds_and_scale(x, "x", ctx)?;
    let (y_scale, u) = scale_y_abs(y, "Exponential", ctx)?;
    let t: Vec<f64> = x.iter().map(|&xv| (xv - x_center) / x_half).collect();

    let (init_a, init_b) = guess_exponential(&t, &u, ctx)?;
    let (params, res) = levenberg_marquardt(t.len(), vec![init_a, init_b], max_iter, ctx, |p, r, j, ctx| {
        let (a, b) = (p[0], p[1]);
        for i in 0..t.len() {
            if i.is_multiple_of(CANCEL_STRIDE) {
                check_cancelled(ctx)?;
            }
            let e = (b * t[i]).clamp(-700.0, 700.0).exp();
            r[i] = a * e - u[i];
            j[0][i] = e;
            j[1][i] = a * t[i] * e;
        }
        Ok(())
    })?;

    let (a_s, b_s) = (params[0], params[1]);
    let b = b_s / x_half;
    let fitted: Vec<f64> = u.iter().zip(&res).map(|(&ui, &ri)| (ui + ri) * y_scale).collect();
    if a_s == 0.0 {
        return Err("The exponential fit collapsed to zero amplitude. Try a different model.".into());
    }
    let log_amp = a_s.abs().ln() + y_scale.ln() - b * x_center;
    if !log_amp.is_finite() || log_amp > 709.0 || log_amp < -709.0 {
        return Err(
            "Exponential amplitude at x = 0 is outside the normal number range because x is offset too far from zero. Subtract a starting value from x (for example x - x[0]) and try again."
                .into(),
        );
    }
    let a = a_s.signum() * log_amp.exp();
    let formula = format!("y = {} * exp({} * x)", fmt_num(a), fmt_num(b));
    Ok(FitResult { fitted, params: vec![("amplitude".into(), a), ("rate".into(), b)], formula, note: None })
}

fn guess_exponential(t: &[f64], u: &[f64], ctx: &Context) -> Result<(f64, f64), String> {
    let mut pos_t = Vec::new();
    let mut pos_lu = Vec::new();
    let mut neg_t = Vec::new();
    let mut neg_lu = Vec::new();
    for (&tv, &uv) in t.iter().zip(u.iter()) {
        if uv > 0.0 {
            pos_t.push(tv);
            pos_lu.push(uv.ln());
        } else if uv < 0.0 {
            neg_t.push(tv);
            neg_lu.push((-uv).ln());
        }
    }
    let (sign, st, slu) =
        if pos_t.len() >= neg_t.len() { (1.0, pos_t, pos_lu) } else { (-1.0, neg_t, neg_lu) };
    let mean_u = u.iter().sum::<f64>() / u.len() as f64;
    let fallback = (if mean_u == 0.0 { 1.0 } else { mean_u }, 0.0);
    if st.len() < 2 {
        return Ok(fallback);
    }
    let (_, _, center, scale) = match bounds_and_scale(&st, "x", ctx) {
        Ok(quad) => quad,
        Err(e) if e == super::CANCEL_SENTINEL => return Err(e),
        Err(_) => return Ok(fallback),
    };
    let mut cols = vec![vec![1.0; st.len()], st.iter().map(|v| (v - center) / scale).collect()];
    let mut rhs = slu;
    let sc = match solve_qr_ls(&mut cols, &mut rhs, ctx) {
        Ok(s) => s,
        Err(e) if e == super::CANCEL_SENTINEL => return Err(e),
        Err(_) => return Ok(fallback),
    };
    let un = unscale_poly(&sc, center, scale);
    let a = sign * un[0].clamp(-700.0, 700.0).exp();
    let b = un[1];
    if a.is_finite() && b.is_finite() { Ok((a, b)) } else { Ok(fallback) }
}

fn fit_power(x: &[f64], y: &[f64], max_iter: usize, ctx: &Context) -> Result<FitResult, String> {
    require_points(x.len(), 2, "Power")?;
    check_positive_x(x, "Power", ctx)?;
    let (y_scale, u) = scale_y_abs(y, "Power", ctx)?;

    // Scale x multiplicatively by its geometric mean so the power law keeps its form.
    let lx_raw: Vec<f64> = x.iter().map(|v| v.ln()).collect();
    let lx_mean = lx_raw.iter().sum::<f64>() / lx_raw.len() as f64;
    let lt: Vec<f64> = lx_raw.iter().map(|&v| v - lx_mean).collect();
    if lt.iter().all(|&v| v == 0.0) {
        return Err("All x values are identical. Provide at least two distinct x values to fit.".into());
    }

    let (init_a, init_b) = guess_exponential(&lt, &u, ctx)?;
    let (params, res) =
        levenberg_marquardt(lt.len(), vec![init_a, init_b], max_iter, ctx, |p, r, j, ctx| {
            let (a, b) = (p[0], p[1]);
            for i in 0..lt.len() {
                if i.is_multiple_of(CANCEL_STRIDE) {
                    check_cancelled(ctx)?;
                }
                let e = (b * lt[i]).clamp(-700.0, 700.0).exp();
                r[i] = a * e - u[i];
                j[0][i] = e;
                j[1][i] = a * lt[i] * e;
            }
            Ok(())
        })?;

    let (a_s, b) = (params[0], params[1]);
    let fitted: Vec<f64> = u.iter().zip(&res).map(|(&ui, &ri)| (ui + ri) * y_scale).collect();
    if a_s == 0.0 {
        return Err("The power fit collapsed to zero scale. Try a different model.".into());
    }
    let log_scale = a_s.abs().ln() + y_scale.ln() - b * lx_mean;
    if !log_scale.is_finite() || log_scale > 709.0 || log_scale < -709.0 {
        return Err(
            "Power scale parameter is outside the normal number range for these x and y values. Try rescaling x or y."
                .into(),
        );
    }
    let a = a_s.signum() * log_scale.exp();
    let formula = format!("y = {} * x^{}", fmt_num(a), fmt_num(b));
    Ok(FitResult { fitted, params: vec![("scale".into(), a), ("exponent".into(), b)], formula, note: None })
}

fn fit_gaussian(x: &[f64], y: &[f64], max_iter: usize, ctx: &Context) -> Result<FitResult, String> {
    require_points(x.len(), 4, "Gaussian")?;
    let (min_x, max_x, x_center, x_half) = bounds_and_scale(x, "x", ctx)?;
    let (y_min, y_span, u) = scale_y_unit(y, "Gaussian", ctx)?;
    let t: Vec<f64> = x.iter().map(|&xv| (xv - x_center) / x_half).collect();

    // Estimate starting values in normalized (t in [-1, 1], u in [0, 1]).
    let mut sorted_u = u.clone();
    sorted_u.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let med_u = sorted_u[sorted_u.len() / 2];

    let upward = (1.0 - med_u) >= med_u;
    let offset0 = if upward { 0.0 } else { 1.0 };
    let (mut peak_idx, mut best_abs) = (0usize, -1.0f64);
    for (i, &uv) in u.iter().enumerate() {
        let d = if upward { uv - offset0 } else { offset0 - uv };
        if d > best_abs {
            best_abs = d;
            peak_idx = i;
        }
    }
    let amp0 = u[peak_idx] - offset0;
    let ctr0 = t[peak_idx];
    let mut w_sum = 0.0;
    let mut w_var = 0.0;
    for (&tv, &uv) in t.iter().zip(u.iter()) {
        let w = if upward { (uv - offset0).max(0.0) } else { (offset0 - uv).max(0.0) };
        w_sum += w;
        let dt = tv - ctr0;
        w_var += w * dt * dt;
    }
    let width0 =
        if w_sum > 0.0 && w_var > 0.0 { (w_var / w_sum).sqrt().max(1.0 / t.len() as f64) } else { 1.0 / 3.0 };

    let init = vec![amp0, ctr0, width0, offset0];
    let (params, res) = levenberg_marquardt(t.len(), init, max_iter, ctx, |p, r, j, ctx| {
        let (a, c, w, o) = (p[0], p[1], p[2], p[3]);
        if w.abs() < 1e-12 {
            return Err("Gaussian width collapsed to zero during fitting.".into());
        }
        let inv_w = 1.0 / w;
        for i in 0..t.len() {
            if i.is_multiple_of(CANCEL_STRIDE) {
                check_cancelled(ctx)?;
            }
            let z = (t[i] - c) * inv_w;
            let z2 = z * z;
            let e = (-0.5 * z2).clamp(-700.0, 0.0).exp();
            r[i] = a * e + o - u[i];
            j[0][i] = e;
            j[1][i] = a * e * z * inv_w;
            j[2][i] = a * e * z2 * inv_w;
            j[3][i] = 1.0;
        }
        Ok(())
    })?;

    let a = params[0] * y_span;
    let c = x_center + params[1] * x_half;
    let w = params[2].abs() * x_half;
    let o = y_min + params[3] * y_span;
    let fitted: Vec<f64> = u.iter().zip(&res).map(|(&ui, &ri)| y_min + (ui + ri) * y_span).collect();
    let formula = format!(
        "y = {} * exp(-0.5 * ((x - {}) / {})^2){}",
        fmt_num(a),
        fmt_num(c),
        fmt_num(w),
        fmt_signed_term(o, "")
    );
    let note = if c < min_x || c > max_x { Some("centre outside data".into()) } else { None };
    Ok(FitResult {
        fitted,
        params: vec![
            ("amplitude".into(), a),
            ("center".into(), c),
            ("width".into(), w),
            ("offset".into(), o),
        ],
        formula,
        note,
    })
}

fn fit_logistic(x: &[f64], y: &[f64], max_iter: usize, ctx: &Context) -> Result<FitResult, String> {
    require_points(x.len(), 4, "Logistic")?;
    let (_, _, x_center, x_half) = bounds_and_scale(x, "x", ctx)?;
    let (y_min, y_span, u) = scale_y_unit(y, "Logistic", ctx)?;
    let t: Vec<f64> = x.iter().map(|&xv| (xv - x_center) / x_half).collect();

    let mut order: Vec<usize> = (0..t.len()).collect();
    order.sort_by(|&a, &b| t[a].partial_cmp(&t[b]).unwrap_or(std::cmp::Ordering::Equal));
    let kq = (t.len() / 4).max(1);
    let u_start = order[..kq].iter().map(|&i| u[i]).sum::<f64>() / kq as f64;
    let u_end = order[order.len() - kq..].iter().map(|&i| u[i]).sum::<f64>() / kq as f64;
    let sign = if u_end >= u_start { 1.0 } else { -1.0 };

    let mut mid_idx = order[order.len() / 2];
    let mut best_dist = f64::INFINITY;
    for &i in &order {
        let d = (u[i] - 0.5).abs();
        if d < best_dist {
            best_dist = d;
            mid_idx = i;
        }
    }
    let init = vec![0.0, 1.0, t[mid_idx], sign * 2.0];
    let (params, res) = levenberg_marquardt(t.len(), init, max_iter, ctx, |p, r, j, ctx| {
        let (lo, hi, mid, k) = (p[0], p[1], p[2], p[3]);
        let amp = hi - lo;
        for i in 0..t.len() {
            if i.is_multiple_of(CANCEL_STRIDE) {
                check_cancelled(ctx)?;
            }
            let arg = (-k * (t[i] - mid)).clamp(-700.0, 700.0);
            let e = arg.exp();
            let s = 1.0 / (1.0 + e);
            let ds = s * (1.0 - s);
            r[i] = lo + amp * s - u[i];
            j[0][i] = 1.0 - s;
            j[1][i] = s;
            j[2][i] = -amp * k * ds;
            j[3][i] = amp * (t[i] - mid) * ds;
        }
        Ok(())
    })?;

    let lo = y_min + params[0] * y_span;
    let hi = y_min + params[1] * y_span;
    let mid = x_center + params[2] * x_half;
    let k = params[3] / x_half;
    let fitted: Vec<f64> = u.iter().zip(&res).map(|(&ui, &ri)| y_min + (ui + ri) * y_span).collect();
    let formula = format!(
        "y = {} + ({} - {}) / (1 + exp(-{} * (x - {})))",
        fmt_num(lo),
        fmt_num(hi),
        fmt_num(lo),
        fmt_num(k),
        fmt_num(mid)
    );
    Ok(FitResult {
        fitted,
        params: vec![
            ("lower".into(), lo),
            ("upper".into(), hi),
            ("midpoint".into(), mid),
            ("steepness".into(), k),
        ],
        formula,
        note: None,
    })
}

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `CurveFit`: linear and polynomial least squares via Householder QR on
//! scaled `x`, and nonlinear models (exponential, power, logarithmic,
//! Gaussian, logistic) via damped least squares (Levenberg-Marquardt) with
//! QR-solved augmented steps and data-driven starting values.

use std::sync::Arc;

use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;

use crate::out;

use super::{
    CANCEL_STRIDE, bad_choice, check_cancelled, check_same_len, finish, float_array_out, float_out_dtype,
    fmt_num, get_choice, read_real_1d, waiting,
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
        Some(v) => py::int_for("Max Iterations", v)?,
    };
    if !(10..=10_000).contains(&max_iter) {
        return Err("Max Iterations must be between 10 and 10000.".into());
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
                "linear, polynomial, exponential, power, logarithmic, gaussian or logistic",
            ));
        }
    };

    let r2 = r_squared(&y, &fit.fitted, ctx)?;
    let mut params_map = ValueMap::new();
    for (k, v) in fit.params {
        if !v.is_finite() {
            return Err(
                "The fit produced a non-finite parameter and did not settle. Try a different model or check the data."
                    .into(),
            );
        }
        params_map.insert(k, Value::Float(v));
    }
    ctx.display("status", format!("{}\nR² = {}", fit.formula, fmt_num(r2)));
    out([
        ("fitted", float_array_out(fit.fitted, out_dtype)),
        ("parameters", Value::Map(Arc::new(params_map))),
        ("r_squared", Value::Float(r2)),
    ])
    .map_err(|e| e.message)
}

struct FitResult {
    fitted: Vec<f64>,
    params: Vec<(String, f64)>,
    formula: String,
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
        if i % CANCEL_STRIDE == 0 {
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
    for (i, &v) in y.iter().enumerate() {
        if i % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        sum += v;
    }
    let mean = sum / n;
    let mut ss_res = 0.0;
    let mut ss_tot = 0.0;
    for i in 0..y.len() {
        if i % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        let r = y[i] - fitted[i];
        let d = y[i] - mean;
        ss_res += r * r;
        ss_tot += d * d;
    }
    if ss_tot == 0.0 { Ok(if ss_res == 0.0 { 1.0 } else { 0.0 }) } else { Ok(1.0 - ss_res / ss_tot) }
}

/// Householder QR least squares solver for an `m x p` column-major matrix `a`
/// (`m >= p`) and right-hand side `b` of length `m`. Returns `p` coefficients.
/// Returns `Err` if the system is rank-deficient.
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
                "Too few distinct x values to determine all parameters. Add more varied x values or lower the model complexity."
                    .into(),
            );
        }
        let alpha = if a[k][k] >= 0.0 { -norm } else { norm };
        let r = (0.5 * (alpha * alpha - a[k][k] * alpha)).sqrt();
        if r == 0.0 {
            return Err(
                "The design matrix is nearly singular. Add more distinct x values or choose a simpler model."
                    .into(),
            );
        }
        let inv_2r = 1.0 / (2.0 * r);
        let mut v = vec![0.0; m - k];
        v[0] = (a[k][k] - alpha) * inv_2r;
        for i in 1..(m - k) {
            v[i] = a[k][k + i] * inv_2r;
        }

        // Update column k directly.
        a[k][k] = alpha;
        a[k][(k + 1)..m].fill(0.0);
        max_diag = max_diag.max(alpha.abs());

        // Apply reflector I - 2*v*v^T to remaining columns.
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

        // Apply reflector to right-hand side b.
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

    // Back-substitution.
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

/// Center and scale `x` to `[-1, 1]` for well-conditioned QR fitting.
fn scale_x(x: &[f64], ctx: &Context) -> Result<(f64, f64), String> {
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    for (i, &v) in x.iter().enumerate() {
        if i % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        if v < min_x {
            min_x = v;
        }
        if v > max_x {
            max_x = v;
        }
    }
    let center = 0.5 * (min_x + max_x);
    let half_span = 0.5 * (max_x - min_x);
    if half_span == 0.0 {
        return Err("All x values are identical. Provide at least two distinct x values to fit.".into());
    }
    Ok((center, half_span))
}

/// Convert polynomial coefficients in `t = (x - center) / scale` back to
/// original variable `x`: `c[0] + c[1]*x + ... + c[d]*x^d`.
fn unscale_poly(scaled_c: &[f64], center: f64, scale: f64) -> Vec<f64> {
    let d = scaled_c.len();
    let inv_s = 1.0 / scale;
    let shift = -center * inv_s;
    // Build via Horner accumulation in polynomial basis:
    // acc(x) = acc(x) * (inv_s * x + shift) + scaled_c[k]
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
        if i % CANCEL_STRIDE == 0 {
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

fn fit_polynomial(x: &[f64], y: &[f64], degree: usize, ctx: &Context) -> Result<FitResult, String> {
    let p = degree + 1;
    let label = if degree == 1 { "Straight line" } else { "Polynomial" };
    require_points(x.len(), p, label)?;
    let (center, scale) = scale_x(x, ctx)?;

    let m = x.len();
    let mut cols = vec![vec![0.0; m]; p];
    for i in 0..m {
        if i % CANCEL_STRIDE == 0 {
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
    // Evaluate in scaled coordinates so large offsets never lose precision.
    let fitted = eval_poly_scaled(x, center, scale, &scaled_coeffs, ctx)?;
    let coeffs = unscale_poly(&scaled_coeffs, center, scale);

    if degree == 1 {
        let intercept = coeffs[0];
        let slope = coeffs[1];
        let sign = if intercept < 0.0 { "-" } else { "+" };
        let formula = format!("y = {}*x {sign} {}", fmt_num(slope), fmt_num(intercept.abs()));
        Ok(FitResult {
            fitted,
            params: vec![("slope".into(), slope), ("intercept".into(), intercept)],
            formula,
        })
    } else {
        let mut terms = Vec::with_capacity(p);
        for (k, &ck) in coeffs.iter().enumerate() {
            if k == 0 {
                terms.push(fmt_num(ck));
            } else if k == 1 {
                terms.push(format!("{}*x", fmt_num(ck)));
            } else {
                terms.push(format!("{}*x^{k}", fmt_num(ck)));
            }
        }
        let formula = format!("y = {}", terms.join(" + "));
        let params = coeffs.into_iter().enumerate().map(|(k, c)| (format!("c{k}"), c)).collect();
        Ok(FitResult { fitted, params, formula })
    }
}

fn fit_logarithmic(x: &[f64], y: &[f64], ctx: &Context) -> Result<FitResult, String> {
    require_points(x.len(), 2, "Logarithmic")?;
    check_positive_x(x, "Logarithmic", ctx)?;
    let lx: Vec<f64> = x.iter().map(|v| v.ln()).collect();
    let (center, scale) = scale_x(&lx, ctx)?;
    let m = x.len();
    let mut cols = vec![vec![1.0; m], vec![0.0; m]];
    for i in 0..m {
        if i % CANCEL_STRIDE == 0 {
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
    let sign = if intercept < 0.0 { "-" } else { "+" };
    let formula = format!("y = {}*ln(x) {sign} {}", fmt_num(slope), fmt_num(intercept.abs()));
    Ok(FitResult { fitted, params: vec![("slope".into(), slope), ("intercept".into(), intercept)], formula })
}

/// Damped least squares (Levenberg-Marquardt) solving augmented QR systems.
/// `eval(params, &mut residuals, &mut jacobian_cols)` computes `r = f(x;p) - y`
/// and column-major Jacobian `J = dr/dp`.
fn levenberg_marquardt<F>(
    x_len: usize,
    init: Vec<f64>,
    max_iter: usize,
    ctx: &Context,
    mut eval: F,
) -> Result<Vec<f64>, String>
where
    F: FnMut(&[f64], &mut [f64], &mut [Vec<f64>], &Context) -> Result<(), String>,
{
    let p = init.len();
    let mut params = init;
    let mut r = vec![0.0; x_len];
    let mut j = vec![vec![0.0; x_len]; p];
    eval(&params, &mut r, &mut j, ctx)?;

    let cost_of = |res: &[f64]| -> f64 { 0.5 * res.iter().map(|v| v * v).sum::<f64>() };
    let mut cost = cost_of(&r);
    if !cost.is_finite() {
        return Err(
            "Starting values for the fit produced non-finite residuals. Try a different model or check the data scale."
                .into(),
        );
    }

    let mut lambda = 1e-3f64;
    let mut trial_params = vec![0.0; p];
    let mut trial_r = vec![0.0; x_len];
    let mut trial_j = vec![vec![0.0; x_len]; p];

    for _iter in 0..max_iter {
        check_cancelled(ctx)?;

        // Check gradient norm for early convergence.
        let mut grad_max = 0.0f64;
        let mut scale_d = vec![0.0; p];
        for k in 0..p {
            let mut g = 0.0;
            let mut col_sq = 0.0;
            for i in 0..x_len {
                let jik = j[k][i];
                g += jik * r[i];
                col_sq += jik * jik;
            }
            grad_max = grad_max.max(g.abs());
            scale_d[k] = col_sq.sqrt().max(1e-6);
        }
        let r_norm = (2.0 * cost).sqrt();
        if grad_max <= 1e-12 * r_norm.max(1.0) {
            return Ok(params);
        }

        // Build augmented matrix [J; sqrt(lambda) * diag(scale_d)] and [-r; 0].
        let mut accepted = false;
        for _ in 0..40 {
            check_cancelled(ctx)?;
            let damp = lambda.sqrt();
            let mut aug_cols = vec![vec![0.0; x_len + p]; p];
            for k in 0..p {
                aug_cols[k][..x_len].copy_from_slice(&j[k]);
                aug_cols[k][x_len + k] = damp * scale_d[k];
            }
            let mut aug_rhs = vec![0.0; x_len + p];
            for i in 0..x_len {
                aug_rhs[i] = -r[i];
            }
            let step = match solve_qr_ls(&mut aug_cols, &mut aug_rhs, ctx) {
                Ok(s) => s,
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
                let cost_change = (cost - trial_cost) / cost.max(1e-16);
                params.copy_from_slice(&trial_params);
                r.copy_from_slice(&trial_r);
                for k in 0..p {
                    j[k].copy_from_slice(&trial_j[k]);
                }
                cost = trial_cost;
                lambda = (lambda * 0.3).max(1e-14);
                accepted = true;
                if cost_change < 1e-12 && step_norm_rel < 1e-9 {
                    return Ok(params);
                }
                if step_norm_rel < 1e-12 {
                    return Ok(params);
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
            // If step became vanishingly small near a minimum, treat as settled.
            if r_norm == 0.0 || grad_max <= 1e-8 * r_norm.max(1.0) {
                return Ok(params);
            }
            return Err(
                "The curve fit did not settle to a solution. Try a different model, cleaner data, or more data points."
                    .into(),
            );
        }
    }

    Err(format!(
        "The curve fit did not converge within {max_iter} iterations. Try increasing Max Iterations, choosing a different model, or checking the data."
    ))
}

fn fit_exponential(x: &[f64], y: &[f64], max_iter: usize, ctx: &Context) -> Result<FitResult, String> {
    require_points(x.len(), 2, "Exponential")?;
    let (init_a, init_b) = guess_exponential(x, y, ctx)?;
    let params = levenberg_marquardt(x.len(), vec![init_a, init_b], max_iter, ctx, |p, r, j, ctx| {
        let (a, b) = (p[0], p[1]);
        for i in 0..x.len() {
            if i % CANCEL_STRIDE == 0 {
                check_cancelled(ctx)?;
            }
            let e = (b * x[i]).clamp(-700.0, 700.0).exp();
            r[i] = a * e - y[i];
            j[0][i] = e;
            j[1][i] = a * x[i] * e;
        }
        Ok(())
    })?;
    let (a, b) = (params[0], params[1]);
    let fitted: Vec<f64> = x.iter().map(|&xv| a * (b * xv).exp()).collect();
    if fitted.iter().any(|v| !v.is_finite()) {
        return Err(
            "The exponential fit overflowed during evaluation. Try scaling x or choosing a different model."
                .into(),
        );
    }
    let formula = format!("y = {} * exp({} * x)", fmt_num(a), fmt_num(b));
    Ok(FitResult { fitted, params: vec![("amplitude".into(), a), ("rate".into(), b)], formula })
}

fn guess_exponential(x: &[f64], y: &[f64], ctx: &Context) -> Result<(f64, f64), String> {
    let mut pos_x = Vec::new();
    let mut pos_ly = Vec::new();
    let mut neg_x = Vec::new();
    let mut neg_ly = Vec::new();
    for (&xv, &yv) in x.iter().zip(y.iter()) {
        if yv > 0.0 {
            pos_x.push(xv);
            pos_ly.push(yv.ln());
        } else if yv < 0.0 {
            neg_x.push(xv);
            neg_ly.push((-yv).ln());
        }
    }
    let (sign, sx, sly) =
        if pos_x.len() >= neg_x.len() { (1.0, pos_x, pos_ly) } else { (-1.0, neg_x, neg_ly) };
    let mean_y = y.iter().sum::<f64>() / y.len() as f64;
    let fallback = (if mean_y == 0.0 { 1.0 } else { mean_y }, 0.0);
    if sx.len() < 2 {
        return Ok(fallback);
    }
    let (center, scale) = match scale_x(&sx, ctx) {
        Ok(pair) => pair,
        Err(e) if e == super::CANCEL_SENTINEL => return Err(e),
        Err(_) => return Ok(fallback),
    };
    let mut cols = vec![vec![1.0; sx.len()], sx.iter().map(|v| (v - center) / scale).collect()];
    let mut rhs = sly;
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
    let lx: Vec<f64> = x.iter().map(|v| v.ln()).collect();
    let (init_a, init_b) = guess_exponential(&lx, y, ctx)?;
    let params = levenberg_marquardt(x.len(), vec![init_a, init_b], max_iter, ctx, |p, r, j, ctx| {
        let (a, b) = (p[0], p[1]);
        for i in 0..x.len() {
            if i % CANCEL_STRIDE == 0 {
                check_cancelled(ctx)?;
            }
            let e = (b * lx[i]).clamp(-700.0, 700.0).exp();
            r[i] = a * e - y[i];
            j[0][i] = e;
            j[1][i] = a * lx[i] * e;
        }
        Ok(())
    })?;
    let (a, b) = (params[0], params[1]);
    let fitted: Vec<f64> = x.iter().map(|&xv| a * xv.powf(b)).collect();
    if fitted.iter().any(|v| !v.is_finite()) {
        return Err("The power fit overflowed during evaluation. Try a different model.".into());
    }
    let formula = format!("y = {} * x^{}", fmt_num(a), fmt_num(b));
    Ok(FitResult { fitted, params: vec![("scale".into(), a), ("exponent".into(), b)], formula })
}

fn fit_gaussian(x: &[f64], y: &[f64], max_iter: usize, ctx: &Context) -> Result<FitResult, String> {
    require_points(x.len(), 4, "Gaussian")?;
    let (_, span_x) = scale_x(x, ctx)?;
    let full_span = 2.0 * span_x;

    // Estimate baseline offset, amplitude direction, peak center, and width.
    let mut sorted_y = y.to_vec();
    sorted_y.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let min_y = sorted_y[0];
    let max_y = sorted_y[sorted_y.len() - 1];
    let med_y = sorted_y[sorted_y.len() / 2];

    let upward = (max_y - med_y) >= (med_y - min_y);
    let offset0 = if upward { min_y } else { max_y };
    let (mut peak_idx, mut best_abs) = (0usize, -1.0f64);
    for (i, &yv) in y.iter().enumerate() {
        let d = if upward { yv - offset0 } else { offset0 - yv };
        if d > best_abs {
            best_abs = d;
            peak_idx = i;
        }
    }
    let amp0 = y[peak_idx] - offset0;
    let ctr0 = x[peak_idx];
    let mut w_sum = 0.0;
    let mut w_var = 0.0;
    for (&xv, &yv) in x.iter().zip(y.iter()) {
        let w = if upward { (yv - offset0).max(0.0) } else { (offset0 - yv).max(0.0) };
        w_sum += w;
        let dx = xv - ctr0;
        w_var += w * dx * dx;
    }
    let width0 = if w_sum > 0.0 && w_var > 0.0 {
        (w_var / w_sum).sqrt().max(full_span / (x.len() as f64 * 2.0))
    } else {
        (full_span / 6.0).max(1e-3)
    };

    let init = vec![amp0, ctr0, width0, offset0];
    let params = levenberg_marquardt(x.len(), init, max_iter, ctx, |p, r, j, ctx| {
        let (a, c, w, o) = (p[0], p[1], p[2], p[3]);
        if w.abs() < 1e-12 {
            return Err("Gaussian width collapsed to zero during fitting.".into());
        }
        let inv_w = 1.0 / w;
        for i in 0..x.len() {
            if i % CANCEL_STRIDE == 0 {
                check_cancelled(ctx)?;
            }
            let z = (x[i] - c) * inv_w;
            let z2 = z * z;
            let e = (-0.5 * z2).clamp(-700.0, 0.0).exp();
            r[i] = a * e + o - y[i];
            j[0][i] = e;
            j[1][i] = a * e * z * inv_w;
            j[2][i] = a * e * z2 * inv_w;
            j[3][i] = 1.0;
        }
        Ok(())
    })?;

    let a = params[0];
    let c = params[1];
    let w = params[2].abs();
    let o = params[3];
    let fitted: Vec<f64> = x
        .iter()
        .map(|&xv| {
            let z = (xv - c) / w;
            a * (-0.5 * z * z).exp() + o
        })
        .collect();
    let sign_o = if o < 0.0 { "-" } else { "+" };
    let formula = format!(
        "y = {} * exp(-0.5 * ((x - {}) / {})^2) {sign_o} {}",
        fmt_num(a),
        fmt_num(c),
        fmt_num(w),
        fmt_num(o.abs())
    );
    Ok(FitResult {
        fitted,
        params: vec![
            ("amplitude".into(), a),
            ("center".into(), c),
            ("width".into(), w),
            ("offset".into(), o),
        ],
        formula,
    })
}

fn fit_logistic(x: &[f64], y: &[f64], max_iter: usize, ctx: &Context) -> Result<FitResult, String> {
    require_points(x.len(), 4, "Logistic")?;
    let (_, span_x) = scale_x(x, ctx)?;
    let full_span = 2.0 * span_x;

    let min_y = y.iter().copied().fold(f64::INFINITY, f64::min);
    let max_y = y.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let mid_y = 0.5 * (min_y + max_y);

    // Determine increasing vs decreasing trend by comparing first and last quarters.
    let mut order: Vec<usize> = (0..x.len()).collect();
    order.sort_by(|&a, &b| x[a].partial_cmp(&x[b]).unwrap_or(std::cmp::Ordering::Equal));
    let kq = (x.len() / 4).max(1);
    let y_start = order[..kq].iter().map(|&i| y[i]).sum::<f64>() / kq as f64;
    let y_end = order[order.len() - kq..].iter().map(|&i| y[i]).sum::<f64>() / kq as f64;
    let sign = if y_end >= y_start { 1.0 } else { -1.0 };

    let mut mid_idx = order[order.len() / 2];
    let mut best_dist = f64::INFINITY;
    for &i in &order {
        let d = (y[i] - mid_y).abs();
        if d < best_dist {
            best_dist = d;
            mid_idx = i;
        }
    }
    let init = vec![min_y, max_y, x[mid_idx], sign * 4.0 / full_span];
    let params = levenberg_marquardt(x.len(), init, max_iter, ctx, |p, r, j, ctx| {
        let (lo, hi, mid, k) = (p[0], p[1], p[2], p[3]);
        let amp = hi - lo;
        for i in 0..x.len() {
            if i % CANCEL_STRIDE == 0 {
                check_cancelled(ctx)?;
            }
            let u = (-k * (x[i] - mid)).clamp(-700.0, 700.0);
            let e = u.exp();
            let s = 1.0 / (1.0 + e);
            let ds = s * (1.0 - s);
            r[i] = lo + amp * s - y[i];
            j[0][i] = 1.0 - s;
            j[1][i] = s;
            j[2][i] = -amp * k * ds;
            j[3][i] = amp * (x[i] - mid) * ds;
        }
        Ok(())
    })?;

    let (lo, hi, mid, k) = (params[0], params[1], params[2], params[3]);
    let fitted: Vec<f64> =
        x.iter().map(|&xv| lo + (hi - lo) / (1.0 + (-k * (xv - mid)).clamp(-700.0, 700.0).exp())).collect();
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
    })
}

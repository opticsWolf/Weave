// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Signal processing nodes:
//! - `FourierTransform`: real half-spectrum and complex full-spectrum FFT via
//!   `realfft`, periodic windows (none, Hann, Hamming, Blackman), single-sine
//!   amplitude scaling.
//! - `FilterSignal`: Butterworth order 1..8 (low-pass, high-pass, band-pass,
//!   band-stop) as second-order sections with exact odd-extended zero-phase
//!   filtering (`sosfiltfilt`).
//! - `FindPeaks`: O(n) local maxima with flat-top midpoints, O(n) monotonic-
//!   stack prominence, and O(P log P) distance filtering using a `BTreeSet`.

use std::collections::BTreeSet;
use std::f64::consts::PI;

use num_complex::Complex64 as C;
use realfft::RealFftPlanner;
use weave_array::DType;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;

use crate::nd::Nd;
use crate::out;

use super::{
    CANCEL_STRIDE, RealOrComplex1d, bad_choice, check_cancelled, check_same_len, checked_complex_array_out,
    checked_float_array_out, finish, float_out_dtype, fmt_num, get_bool, get_choice, get_finite_f64,
    read_real_1d, read_signal_1d, waiting,
};

// --- FourierTransform -------------------------------------------------------

#[derive(Default)]
pub struct FourierTransform;

impl Kernel for FourierTransform {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return super::cancelled();
        }
        let res = run_fourier(inputs, ctx);
        finish(res, ctx)
    }
}

fn build_window(name: &str, n: usize, ctx: &Context) -> Result<(Vec<f64>, f64), String> {
    if name == "none" {
        return Ok((Vec::new(), n as f64));
    }
    if n == 1 {
        return Ok((vec![1.0], 1.0));
    }
    let two_pi_over_n = 2.0 * PI / n as f64;
    let mut w = Vec::with_capacity(n);
    let mut sum = 0.0;
    match name {
        "hann" => {
            for k in 0..n {
                if k % CANCEL_STRIDE == 0 {
                    check_cancelled(ctx)?;
                }
                let val = 0.5 - 0.5 * (two_pi_over_n * k as f64).cos();
                w.push(val);
                sum += val;
            }
        }
        "hamming" => {
            for k in 0..n {
                if k % CANCEL_STRIDE == 0 {
                    check_cancelled(ctx)?;
                }
                let val = 0.54 - 0.46 * (two_pi_over_n * k as f64).cos();
                w.push(val);
                sum += val;
            }
        }
        "blackman" => {
            for k in 0..n {
                if k % CANCEL_STRIDE == 0 {
                    check_cancelled(ctx)?;
                }
                let phi = two_pi_over_n * k as f64;
                let val = (0.42 - 0.5 * phi.cos() + 0.08 * (2.0 * phi).cos()).max(0.0);
                w.push(val);
                sum += val;
            }
        }
        other => return Err(bad_choice("Window", other, "None, Hann, Hamming or Blackman")),
    }
    Ok((w, sum))
}

fn run_fourier(inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, String> {
    let Some(sig) = read_signal_1d(inputs, "signal", "signal", ctx)? else {
        return waiting(ctx, "Waiting for signal", &["frequencies", "amplitude", "phase", "spectrum"])
            .map_err(|e| e.message);
    };
    let sample_rate = get_finite_f64(inputs, "sample_rate", "Sample rate", 1.0)?;
    if sample_rate <= 0.0 {
        return Err("Sample rate must be positive.".into());
    }
    let window_name = get_choice(inputs, "window", "none");

    match sig {
        RealOrComplex1d::Real(mut x, dtype) => {
            let n = x.len();
            if n == 0 {
                return Err("Input signal is empty. Provide at least one sample.".into());
            }
            let (win, cg) = build_window(&window_name, n, ctx)?;
            if !win.is_empty() {
                for (i, xi) in x.iter_mut().enumerate() {
                    if i.is_multiple_of(CANCEL_STRIDE) {
                        check_cancelled(ctx)?;
                    }
                    *xi *= win[i];
                }
            }
            check_cancelled(ctx)?;

            let out_len = n / 2 + 1;
            let spec = if n == 1 {
                vec![C::new(x[0], 0.0)]
            } else {
                let mut planner = RealFftPlanner::<f64>::new();
                let r2c = planner.plan_fft_forward(n);
                let mut out_buf = r2c.make_output_vec();
                let mut scratch = r2c.make_scratch_vec();
                r2c.process_with_scratch(&mut x, &mut out_buf, &mut scratch)
                    .map_err(|e| format!("Fourier transform failed: {e}"))?;
                out_buf
            };
            check_cancelled(ctx)?;

            let inv_cg = if cg > 0.0 { 1.0 / cg } else { 0.0 };
            let df = sample_rate / n as f64;
            let even = n % 2 == 0;
            let last = out_len - 1;
            let mut freqs = Vec::with_capacity(out_len);
            let mut amps = Vec::with_capacity(out_len);
            let mut phases = Vec::with_capacity(out_len);
            for (k, &z) in spec.iter().enumerate() {
                if k % CANCEL_STRIDE == 0 {
                    check_cancelled(ctx)?;
                }
                freqs.push(k as f64 * df);
                let scale = if k == 0 || (even && k == last) { inv_cg } else { 2.0 * inv_cg };
                amps.push(z.norm() * scale);
                phases.push(z.im.atan2(z.re));
            }

            let fd = float_out_dtype(&[dtype]);
            let cd = if fd == DType::F32 { DType::C64 } else { DType::C128 };
            let win_label = match window_name.as_str() {
                "none" => "None",
                "hann" => "Hann",
                "hamming" => "Hamming",
                "blackman" => "Blackman",
                _ => &window_name,
            };
            let freqs_val = checked_float_array_out(freqs, fd, "frequencies", ctx)?;
            let amps_val = checked_float_array_out(amps, fd, "amplitude", ctx)?;
            let phases_val = checked_float_array_out(phases, fd, "phase", ctx)?;
            let spec_val = checked_complex_array_out(spec, cd, "spectrum", ctx)?;
            ctx.display("status", format!("{out_len} bins (half spectrum, window: {win_label})"));
            out([
                ("frequencies", freqs_val),
                ("amplitude", amps_val),
                ("phase", phases_val),
                ("spectrum", spec_val),
            ])
            .map_err(|e| e.message)
        }
        RealOrComplex1d::Complex(z, dtype) => {
            let n = z.len();
            if n == 0 {
                return Err("Input signal is empty. Provide at least one sample.".into());
            }
            let (win, cg) = build_window(&window_name, n, ctx)?;
            let mut re: Vec<f64> = Vec::with_capacity(n);
            let mut im: Vec<f64> = Vec::with_capacity(n);
            for (i, &zi) in z.iter().enumerate() {
                if i.is_multiple_of(CANCEL_STRIDE) {
                    check_cancelled(ctx)?;
                }
                let wi = if win.is_empty() { 1.0 } else { win[i] };
                re.push(zi.re * wi);
                im.push(zi.im * wi);
            }
            check_cancelled(ctx)?;

            // Use realfft linearity: FFT(a + i*b) = FFT(a) + i*FFT(b), with
            // conjugate mirror for the second half of each real spectrum.
            let spec = if n == 1 {
                vec![C::new(re[0], im[0])]
            } else {
                let mut planner = RealFftPlanner::<f64>::new();
                let r2c = planner.plan_fft_forward(n);
                let mut a = r2c.make_output_vec();
                let mut b = r2c.make_output_vec();
                let mut scratch = r2c.make_scratch_vec();
                r2c.process_with_scratch(&mut re, &mut a, &mut scratch)
                    .map_err(|e| format!("Fourier transform failed: {e}"))?;
                check_cancelled(ctx)?;
                r2c.process_with_scratch(&mut im, &mut b, &mut scratch)
                    .map_err(|e| format!("Fourier transform failed: {e}"))?;
                let mut full = Vec::with_capacity(n);
                let half = n / 2 + 1;
                for k in 0..half {
                    let i_b = C::new(-b[k].im, b[k].re);
                    full.push(a[k] + i_b);
                }
                for k in half..n {
                    let mirror = n - k;
                    let am = a[mirror].conj();
                    let bm = b[mirror].conj();
                    let i_bm = C::new(-bm.im, bm.re);
                    full.push(am + i_bm);
                }
                full
            };
            check_cancelled(ctx)?;

            let inv_cg = if cg > 0.0 { 1.0 / cg } else { 0.0 };
            let df = sample_rate / n as f64;
            let pos_limit = (n - 1) / 2;
            let mut freqs = Vec::with_capacity(n);
            let mut amps = Vec::with_capacity(n);
            let mut phases = Vec::with_capacity(n);
            for (k, &s) in spec.iter().enumerate() {
                if k % CANCEL_STRIDE == 0 {
                    check_cancelled(ctx)?;
                }
                let bin = if k <= pos_limit { k as f64 } else { k as f64 - n as f64 };
                freqs.push(bin * df);
                amps.push(s.norm() * inv_cg);
                phases.push(s.im.atan2(s.re));
            }

            let fd = float_out_dtype(&[dtype]);
            let cd = if fd == DType::F32 { DType::C64 } else { DType::C128 };
            let win_label = match window_name.as_str() {
                "none" => "None",
                "hann" => "Hann",
                "hamming" => "Hamming",
                "blackman" => "Blackman",
                _ => &window_name,
            };
            let freqs_val = checked_float_array_out(freqs, fd, "frequencies", ctx)?;
            let amps_val = checked_float_array_out(amps, fd, "amplitude", ctx)?;
            let phases_val = checked_float_array_out(phases, fd, "phase", ctx)?;
            let spec_val = checked_complex_array_out(spec, cd, "spectrum", ctx)?;
            ctx.display("status", format!("{n} bins (full spectrum, window: {win_label})"));
            out([
                ("frequencies", freqs_val),
                ("amplitude", amps_val),
                ("phase", phases_val),
                ("spectrum", spec_val),
            ])
            .map_err(|e| e.message)
        }
    }
}

// --- FilterSignal (Butterworth SOS + sosfiltfilt) ---------------------------

#[derive(Default)]
pub struct FilterSignal;

impl Kernel for FilterSignal {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return super::cancelled();
        }
        let res = run_filter(inputs, ctx);
        finish(res, ctx)
    }
}

/// One second-order section `[b0, b1, b2, a0, a1, a2]` (with `a0 == 1.0`).
type Sos = [f64; 6];

fn run_filter(inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, String> {
    let Some((x, dtype)) = read_real_1d(inputs, "signal", "signal", "Filter Signal", ctx)? else {
        return waiting(ctx, "Waiting for signal", &["filtered"]).map_err(|e| e.message);
    };
    if x.is_empty() {
        return Err("Input signal is empty. Provide samples to filter.".into());
    }
    let sample_rate = get_finite_f64(inputs, "sample_rate", "Sample rate", 1.0)?;
    if sample_rate <= 0.0 {
        return Err("Sample rate must be positive.".into());
    }
    let nyq = 0.5 * sample_rate;

    let filter_type = get_choice(inputs, "filter_type", "lowpass");
    let order = match inputs.get("order") {
        None | Some(Value::None) => 4i64,
        Some(v) => py::int_for("Order", v)?,
    };
    if !(1..=8).contains(&order) {
        return Err("Order must be between 1 and 8.".into());
    }
    let zero_phase = get_bool(inputs, "zero_phase", "No delay", true)?;

    let (sos, desc) = match filter_type.as_str() {
        "lowpass" | "highpass" => {
            let cutoff = get_finite_f64(inputs, "cutoff", "Cut-off frequency", 0.1 * sample_rate)?;
            if cutoff <= 0.0 || cutoff >= nyq {
                return Err(format!(
                    "Cut-off frequency ({}) must be strictly between 0 and {} (half the sample rate).",
                    fmt_num(cutoff),
                    fmt_num(nyq)
                ));
            }
            let type_label = if filter_type == "lowpass" { "Low-pass" } else { "High-pass" };
            let sos = butter_sos(order as usize, &filter_type, cutoff / nyq, 0.0)?;
            (sos, format!("{type_label}, order {order}, cut-off {}", fmt_num(cutoff)))
        }
        "bandpass" | "bandstop" => {
            let lo = get_finite_f64(inputs, "low_cutoff", "Low cut-off", 0.1 * sample_rate)?;
            let hi = get_finite_f64(inputs, "high_cutoff", "High cut-off", 0.3 * sample_rate)?;
            if lo <= 0.0 || lo >= nyq {
                return Err(format!(
                    "Low cut-off ({}) must be strictly between 0 and {} (half the sample rate).",
                    fmt_num(lo),
                    fmt_num(nyq)
                ));
            }
            if hi <= 0.0 || hi >= nyq {
                return Err(format!(
                    "High cut-off ({}) must be strictly between 0 and {} (half the sample rate).",
                    fmt_num(hi),
                    fmt_num(nyq)
                ));
            }
            if lo >= hi {
                return Err(format!(
                    "Low cut-off ({}) must be smaller than High cut-off ({}).",
                    fmt_num(lo),
                    fmt_num(hi)
                ));
            }
            let type_label = if filter_type == "bandpass" { "Band-pass" } else { "Band-stop" };
            let sos = butter_sos(order as usize, &filter_type, lo / nyq, hi / nyq)?;
            (sos, format!("{type_label}, order {order}, band {}-{}", fmt_num(lo), fmt_num(hi)))
        }
        other => {
            return Err(bad_choice("Filter type", other, "Low-pass, High-pass, Band-pass or Band-stop"));
        }
    };

    let filtered = if zero_phase {
        sosfiltfilt(&sos, &x, ctx)?
    } else {
        let mut y = x;
        for sec in &sos {
            let mut z = [0.0; 2];
            sos_pass_in_place(sec, &mut y, &mut z, ctx)?;
        }
        y
    };

    let filtered_len = filtered.len();
    let filtered_val = checked_float_array_out(filtered, float_out_dtype(&[dtype]), "filtered", ctx)?;
    let mode = if zero_phase { "no delay" } else { "single pass" };
    ctx.display("status", format!("{filtered_len} samples ({desc}, {mode})"));
    out([("filtered", filtered_val)]).map_err(|e| e.message)
}

/// Design a digital Butterworth filter as real second-order sections (`sos`).
/// `wn1` and `wn2` are normalized to Nyquist (`0 < wn < 1`), matching SciPy.
fn butter_sos(order: usize, btype: &str, wn1: f64, wn2: f64) -> Result<Vec<Sos>, String> {
    // Analog lowpass prototype poles: exp(i * pi * (2*k + n + 1) / (2*n))
    let mut p_proto = Vec::with_capacity(order);
    for k in 0..order {
        let num = 2 * k + order + 1;
        let angle = PI * num as f64 / (2 * order) as f64;
        if num == 2 * order {
            p_proto.push(C::new(-1.0, 0.0));
        } else {
            p_proto.push(C::new(angle.cos(), angle.sin()));
        }
    }
    let k_a = 1.0;
    let z_proto: Vec<C> = Vec::new();

    // Pre-warp digital frequencies for bilinear transform at fs = 2.0.
    let fs_a = 2.0;
    let warped1 = 2.0 * fs_a * (PI * wn1 / fs_a).tan();
    let warped2 = 2.0 * fs_a * (PI * wn2 / fs_a).tan();

    let (z_a, p_a, k_a) = match btype {
        "lowpass" => lp2lp(&z_proto, &p_proto, k_a, warped1),
        "highpass" => lp2hp(&z_proto, &p_proto, k_a, warped1),
        "bandpass" => {
            let bw = warped2 - warped1;
            let wo = (warped1 * warped2).sqrt();
            lp2bp(&z_proto, &p_proto, k_a, wo, bw)
        }
        "bandstop" => {
            let bw = warped2 - warped1;
            let wo = (warped1 * warped2).sqrt();
            lp2bs(&z_proto, &p_proto, k_a, wo, bw)
        }
        _ => return Err("Unsupported filter type.".into()),
    };

    // Bilinear transform: s -> 2*fs*(z - 1)/(z + 1).
    let fs2 = 2.0 * fs_a;
    let degree = p_a.len() - z_a.len();
    let mut num_prod = C::new(1.0, 0.0);
    let mut den_prod = C::new(1.0, 0.0);
    for &z in &z_a {
        num_prod *= C::new(fs2, 0.0) - z;
    }
    for &p in &p_a {
        den_prod *= C::new(fs2, 0.0) - p;
    }
    let k_d = k_a * (num_prod / den_prod).re;
    let mut z_d: Vec<C> = z_a.iter().map(|&z| (fs2 + z) / (fs2 - z)).collect();
    z_d.extend(std::iter::repeat_n(C::new(-1.0, 0.0), degree));
    let p_d: Vec<C> = p_a.iter().map(|&p| (fs2 + p) / (fs2 - p)).collect();

    Ok(zpk2sos(&z_d, &p_d, k_d))
}

fn lp2lp(z: &[C], p: &[C], k: f64, wo: f64) -> (Vec<C>, Vec<C>, f64) {
    let degree = p.len() - z.len();
    (z.iter().map(|&v| v * wo).collect(), p.iter().map(|&v| v * wo).collect(), k * wo.powi(degree as i32))
}

fn lp2hp(z: &[C], p: &[C], k: f64, wo: f64) -> (Vec<C>, Vec<C>, f64) {
    let degree = p.len() - z.len();
    let mut num = C::new(1.0, 0.0);
    let mut den = C::new(1.0, 0.0);
    for &v in z {
        num *= -v;
    }
    for &v in p {
        den *= -v;
    }
    let mut z_hp: Vec<C> = z.iter().map(|&v| wo / v).collect();
    z_hp.extend(std::iter::repeat_n(C::new(0.0, 0.0), degree));
    let p_hp: Vec<C> = p.iter().map(|&v| wo / v).collect();
    (z_hp, p_hp, k * (num / den).re)
}

fn lp2bp(z: &[C], p: &[C], k: f64, wo: f64, bw: f64) -> (Vec<C>, Vec<C>, f64) {
    let degree = p.len() - z.len();
    let mut z_bp = Vec::with_capacity(2 * z.len() + degree);
    for &v in z {
        let half = v * (0.5 * bw);
        let root = (half * half - wo * wo).sqrt();
        z_bp.push(half + root);
        z_bp.push(half - root);
    }
    z_bp.extend(std::iter::repeat_n(C::new(0.0, 0.0), degree));
    let mut p_bp = Vec::with_capacity(2 * p.len());
    for &v in p {
        let half = v * (0.5 * bw);
        let root = (half * half - wo * wo).sqrt();
        p_bp.push(half + root);
        p_bp.push(half - root);
    }
    (z_bp, p_bp, k * bw.powi(degree as i32))
}

fn lp2bs(z: &[C], p: &[C], k: f64, wo: f64, bw: f64) -> (Vec<C>, Vec<C>, f64) {
    let degree = p.len() - z.len();
    let mut z_bs = Vec::with_capacity(2 * z.len() + 2 * degree);
    for &v in z {
        let half = (0.5 * bw) / v;
        let root = (half * half - wo * wo).sqrt();
        z_bs.push(half + root);
        z_bs.push(half - root);
    }
    for _ in 0..degree {
        z_bs.push(C::new(0.0, wo));
        z_bs.push(C::new(0.0, -wo));
    }
    let mut p_bs = Vec::with_capacity(2 * p.len());
    for &v in p {
        let half = (0.5 * bw) / v;
        let root = (half * half - wo * wo).sqrt();
        p_bs.push(half + root);
        p_bs.push(half - root);
    }
    let mut num = C::new(1.0, 0.0);
    let mut den = C::new(1.0, 0.0);
    for &v in z {
        num *= -v;
    }
    for &v in p {
        den *= -v;
    }
    (z_bs, p_bs, k * (num / den).re)
}

/// Pair poles and zeros into real second-order sections (`sos`), keeping the
/// pole pairs closest to the unit circle last for better dynamic range.
fn zpk2sos(z: &[C], p: &[C], gain: f64) -> Vec<Sos> {
    let mut poles: Vec<C> = p.to_vec();
    let mut zeros: Vec<C> = z.to_vec();

    // Sort poles/zeros so conjugate pairs stay adjacent (positive imag first).
    let (mut c_poles, mut r_poles): (Vec<C>, Vec<f64>) = (Vec::new(), Vec::new());
    for &v in &poles {
        if v.im.abs() < 1e-12 {
            r_poles.push(v.re);
        } else if v.im > 0.0 {
            c_poles.push(v);
        }
    }
    c_poles.sort_by(|a, b| (1.0 - b.norm()).abs().total_cmp(&(1.0 - a.norm()).abs()));
    r_poles.sort_by(|a, b| (1.0 - b.abs()).abs().total_cmp(&(1.0 - a.abs()).abs()));

    poles.clear();
    let mut sections: Vec<([C; 2], [C; 2])> = Vec::new();
    let pop_nearest_zero = |target: C, zs: &mut Vec<C>| -> Option<C> {
        if zs.is_empty() {
            return None;
        }
        let mut best_i = 0;
        let mut best_d = f64::INFINITY;
        for (i, &zv) in zs.iter().enumerate() {
            let d = (zv - target).norm();
            if d < best_d {
                best_d = d;
                best_i = i;
            }
        }
        Some(zs.remove(best_i))
    };

    // Split zeros into complex (upper half) and real.
    let (mut c_zeros, mut r_zeros): (Vec<C>, Vec<f64>) = (Vec::new(), Vec::new());
    for &v in &zeros {
        if v.im.abs() < 1e-12 {
            r_zeros.push(v.re);
        } else if v.im > 0.0 {
            c_zeros.push(v);
        }
    }

    // Real poles first (paired), then complex conjugate pairs closest to unit circle last.
    // Put singleton real pole first if odd.
    if r_poles.len() % 2 == 1 {
        let single = r_poles.pop().unwrap();
        let z0 = r_zeros.pop().map(|r| C::new(r, 0.0)).unwrap_or(C::new(0.0, 0.0));
        sections.push(([z0, C::new(0.0, 0.0)], [C::new(single, 0.0), C::new(0.0, 0.0)]));
    }
    let mut r_pole_iter = r_poles.into_iter();
    while let (Some(p0), Some(p1)) = (r_pole_iter.next(), r_pole_iter.next()) {
        let mut z_pair = [C::new(0.0, 0.0); 2];
        for zp in &mut z_pair {
            if let Some(rz) = r_zeros.pop() {
                *zp = C::new(rz, 0.0);
            } else if let Some(cz) = c_zeros.pop() {
                z_pair = [cz, cz.conj()];
                break;
            }
        }
        sections.push((z_pair, [C::new(p0, 0.0), C::new(p1, 0.0)]));
    }

    for pc in c_poles {
        let p_pair = [pc, pc.conj()];
        let z_pair = if let Some(cz) = pop_nearest_zero(pc, &mut c_zeros) {
            [cz, cz.conj()]
        } else if r_zeros.len() >= 2 {
            let mut rz_c: Vec<C> = r_zeros.iter().map(|&r| C::new(r, 0.0)).collect();
            let z0 = pop_nearest_zero(pc, &mut rz_c).unwrap();
            let z1 = pop_nearest_zero(pc, &mut rz_c).unwrap();
            r_zeros = rz_c.into_iter().map(|c| c.re).collect();
            [z0, z1]
        } else {
            [C::new(0.0, 0.0), C::new(0.0, 0.0)]
        };
        sections.push((z_pair, p_pair));
    }

    // Reorder so gain applies on the first section and poles closest to unit circle are last.
    zeros.clear();
    let mut out = Vec::with_capacity(sections.len());
    for (idx, (zp, pp)) in sections.into_iter().enumerate() {
        let is_first_order =
            pp[1].re == 0.0 && pp[1].im == 0.0 && pp[0].im == 0.0 && zp[1].re == 0.0 && zp[1].im == 0.0;
        let (b0, b1, b2, a1, a2) = if is_first_order && idx == 0 && (p.len() % 2 == 1) {
            (1.0, -zp[0].re, 0.0, -pp[0].re, 0.0)
        } else {
            (1.0, -(zp[0] + zp[1]).re, (zp[0] * zp[1]).re, -(pp[0] + pp[1]).re, (pp[0] * pp[1]).re)
        };
        out.push([b0, b1, b2, 1.0, a1, a2]);
    }
    if let Some(first) = out.first_mut() {
        first[0] *= gain;
        first[1] *= gain;
        first[2] *= gain;
    }
    out
}

/// Steady-state initial conditions for one second-order section
/// (exact solution of `(I - A) * zi = b_hat - a_hat * b[0]`, matching `scipy.signal.sosfilt_zi`).
fn section_zi(sec: &Sos) -> [f64; 2] {
    let [b0, b1, b2, _a0, a1, a2] = *sec;
    let r0 = b1 - a1 * b0;
    let r1 = b2 - a2 * b0;
    // System:
    //   (1 + a1) * z0 - z1 = r0
    //   a2 * z0 + z1       = r1
    let det = 1.0 + a1 + a2;
    if det.abs() < 1e-15 {
        return [0.0, 0.0];
    }
    let z0 = (r0 + r1) / det;
    let z1 = r1 - a2 * z0;
    [z0, z1]
}

fn sos_pass_in_place(sec: &Sos, x: &mut [f64], z: &mut [f64; 2], ctx: &Context) -> Result<(), String> {
    let [b0, b1, b2, _a0, a1, a2] = *sec;
    let mut z0 = z[0];
    let mut z1 = z[1];
    for (i, xi) in x.iter_mut().enumerate() {
        if i % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        let xn = *xi;
        let yn = b0 * xn + z0;
        z0 = b1 * xn - a1 * yn + z1;
        z1 = b2 * xn - a2 * yn;
        *xi = yn;
    }
    z[0] = z0;
    z[1] = z1;
    Ok(())
}

fn sosfiltfilt(sos: &[Sos], x: &[f64], ctx: &Context) -> Result<Vec<f64>, String> {
    let n = x.len();
    let mut ntaps = 2 * sos.len() + 1;
    let b2_zeros = sos.iter().filter(|s| s[2] == 0.0).count();
    let a2_zeros = sos.iter().filter(|s| s[5] == 0.0).count();
    ntaps -= b2_zeros.min(a2_zeros);
    let padlen = 3 * ntaps;
    if n <= padlen {
        return Err(format!(
            "Signal is too short for No delay filtering: need at least {} samples (got {n}). Turn off No delay or provide a longer signal.",
            padlen + 1
        ));
    }

    let zis: Vec<[f64; 2]> = sos.iter().map(section_zi).collect();
    let mut buf = Vec::with_capacity(n + 2 * padlen);
    let x0 = x[0];
    for k in (1..=padlen).rev() {
        buf.push(2.0 * x0 - x[k]);
    }
    buf.extend_from_slice(x);
    let xn = x[n - 1];
    for k in 1..=padlen {
        buf.push(2.0 * xn - x[n - 1 - k]);
    }

    // Forward pass.
    for (sec, zi) in sos.iter().zip(&zis) {
        let scale = buf[0];
        let mut z = [zi[0] * scale, zi[1] * scale];
        sos_pass_in_place(sec, &mut buf, &mut z, ctx)?;
    }

    buf.reverse();

    // Backward pass.
    for (sec, zi) in sos.iter().zip(&zis) {
        let scale = buf[0];
        let mut z = [zi[0] * scale, zi[1] * scale];
        sos_pass_in_place(sec, &mut buf, &mut z, ctx)?;
    }

    buf.reverse();
    Ok(buf[padlen..padlen + n].to_vec())
}

// --- FindPeaks --------------------------------------------------------------

#[derive(Default)]
pub struct FindPeaks;

impl Kernel for FindPeaks {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return super::cancelled();
        }
        let res = run_find_peaks(inputs, ctx);
        finish(res, ctx)
    }
}

fn run_find_peaks(inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, String> {
    let Some((sig, sig_dtype)) = read_real_1d(inputs, "signal", "signal", "Find Peaks", ctx)? else {
        return waiting(ctx, "Waiting for signal", &["positions", "heights", "count"]).map_err(|e| e.message);
    };
    let x_opt = read_real_1d(inputs, "x", "x", "Find Peaks", ctx)?;
    if let Some((ref xv, _)) = x_opt {
        check_same_len(xv.len(), sig.len(), "x", "signal")?;
    }

    let use_min_height = get_bool(inputs, "use_min_height", "Limit height", false)?;
    let min_height =
        if use_min_height { Some(get_finite_f64(inputs, "min_height", "Height limit", 0.0)?) } else { None };
    let min_distance = match inputs.get("min_distance") {
        None | Some(Value::None) => 1i64,
        Some(v) => py::int_for("Smallest distance", v)?,
    };
    if min_distance < 1 {
        return Err("Smallest distance must be at least 1.".into());
    }
    let min_prominence = get_finite_f64(inputs, "min_prominence", "Smallest prominence", 0.0)?;
    if min_prominence < 0.0 {
        return Err("Smallest prominence cannot be negative.".into());
    }
    let find_valleys = get_bool(inputs, "find_valleys", "Find valleys instead", false)?;

    let n = sig.len();
    let y: Vec<f64> = if find_valleys { sig.iter().map(|&v| -v).collect() } else { sig.clone() };

    // 1. O(n) local maxima with flat-top midpoint (matches SciPy _local_maxima_1d).
    let mut peaks = Vec::new();
    if n >= 3 {
        let mut i = 1usize;
        let i_max = n - 1;
        while i < i_max {
            if i.is_multiple_of(CANCEL_STRIDE) {
                check_cancelled(ctx)?;
            }
            if y[i - 1] < y[i] {
                let mut i_ahead = i + 1;
                while i_ahead < i_max && y[i_ahead] == y[i] {
                    i_ahead += 1;
                }
                if y[i_ahead] < y[i] {
                    let left_edge = i;
                    let right_edge = i_ahead - 1;
                    peaks.push((left_edge + right_edge) / 2);
                    i = i_ahead;
                    continue;
                }
                i = i_ahead;
            } else {
                i += 1;
            }
        }
    }

    // 2. Height limit filter in original signal units:
    //    peaks must be >= limit, valleys must be <= limit.
    if let Some(h) = min_height {
        if find_valleys {
            peaks.retain(|&p| sig[p] <= h);
        } else {
            peaks.retain(|&p| sig[p] >= h);
        }
    }

    // 3. Distance filter: O(P log P) using BTreeSet (matches SciPy: height -> distance -> prominence).
    if min_distance > 1 && peaks.len() > 1 {
        let d = min_distance as usize;
        // Sort indices by priority descending; later index wins ties (matches mergesort).
        let mut order: Vec<usize> = (0..peaks.len()).collect();
        order.sort_by(|&a, &b| {
            y[peaks[b]]
                .partial_cmp(&y[peaks[a]])
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| peaks[b].cmp(&peaks[a]))
        });
        let mut kept: BTreeSet<usize> = BTreeSet::new();
        for (k, &oi) in order.iter().enumerate() {
            if k % CANCEL_STRIDE == 0 {
                check_cancelled(ctx)?;
            }
            let p = peaks[oi];
            let too_close_left = kept.range(..=p).next_back().is_some_and(|&prev| p - prev < d);
            if too_close_left {
                continue;
            }
            let too_close_right = kept.range(p..).next().is_some_and(|&next| next - p < d);
            if too_close_right {
                continue;
            }
            kept.insert(p);
        }
        peaks = kept.into_iter().collect();
    }

    // 4. O(n) monotonic-stack prominence filter (only when min_prominence > 0).
    if min_prominence > 0.0 && !peaks.is_empty() {
        let prominences = compute_prominences(&y, &peaks, ctx)?;
        peaks = peaks
            .into_iter()
            .zip(prominences)
            .filter(|&(_, prom)| prom >= min_prominence)
            .map(|(p, _)| p)
            .collect();
    }

    let count = peaks.len();
    let heights: Vec<f64> = peaks.iter().map(|&p| sig[p]).collect();
    let positions_val = match x_opt {
        Some((xv, xd)) => {
            let pos: Vec<f64> = peaks.iter().map(|&p| xv[p]).collect();
            checked_float_array_out(pos, float_out_dtype(&[xd]), "positions", ctx)?
        }
        None => Nd::ints(vec![count], peaks.iter().map(|&p| p as i64).collect()).to_value(),
    };
    let heights_val = checked_float_array_out(heights, float_out_dtype(&[sig_dtype]), "heights", ctx)?;

    let kind_word = if find_valleys { "valley" } else { "peak" };
    let plural = if count == 1 { "" } else { "s" };
    ctx.display("status", format!("Found {count} {kind_word}{plural}"));
    out([("positions", positions_val), ("heights", heights_val), ("count", Value::Int(count as i64))])
        .map_err(|e| e.message)
}

/// Exact O(n) prominence computation for `peaks` using two monotonic decreasing
/// stack passes (left-to-right and right-to-left). Stops each side at the
/// first strictly higher value (matching `scipy.signal.peak_prominences`).
fn compute_prominences(y: &[f64], peaks: &[usize], ctx: &Context) -> Result<Vec<f64>, String> {
    let n = y.len();
    let p_len = peaks.len();
    let mut left_min = vec![0.0; p_len];
    let mut right_min = vec![0.0; p_len];

    // Left-to-right pass.
    let mut stack: Vec<(f64, f64)> = Vec::new();
    let mut pi = 0usize;
    for (i, &v) in y.iter().enumerate() {
        if i % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        let mut cur_min = v;
        while let Some(&(sv, smin)) = stack.last() {
            if sv <= v {
                cur_min = cur_min.min(smin);
                stack.pop();
            } else {
                break;
            }
        }
        stack.push((v, cur_min));
        if pi < p_len && peaks[pi] == i {
            left_min[pi] = cur_min;
            pi += 1;
        }
    }

    // Right-to-left pass.
    stack.clear();
    let mut pi_rev = p_len;
    for i in (0..n).rev() {
        if i % CANCEL_STRIDE == 0 {
            check_cancelled(ctx)?;
        }
        let v = y[i];
        let mut cur_min = v;
        while let Some(&(sv, smin)) = stack.last() {
            if sv <= v {
                cur_min = cur_min.min(smin);
                stack.pop();
            } else {
                break;
            }
        }
        stack.push((v, cur_min));
        if pi_rev > 0 && peaks[pi_rev - 1] == i {
            pi_rev -= 1;
            right_min[pi_rev] = cur_min;
        }
    }

    let mut out = Vec::with_capacity(p_len);
    for (k, &p) in peaks.iter().enumerate() {
        let base = left_min[k].max(right_min[k]);
        out.push(y[p] - base);
    }
    Ok(out)
}

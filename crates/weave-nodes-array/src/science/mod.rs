// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Science and signal nodes: curve fitting, interpolation, Fourier transform,
//! Butterworth filtering, peak finding, numerical integration and
//! differentiation.
//!
//! All seven nodes operate on 1-D arrays. Computation runs in `f64`;
//! float output arrays preserve `float32` when all float inputs are
//! `float32`. Every numeric output is checked to be finite before leaving
//! the node.

mod calculus;
mod fit;
mod interp;
mod signal;

use num_complex::Complex64 as C;
use weave_array::DType;
use weave_core::kernels::Entry;
use weave_core::node::{Context, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;

use crate::nd::{Data, Fam, Nd};
use crate::{entry, get, get_or};

pub use calculus::{Differentiate, Integrate};
pub use fit::CurveFit;
pub use interp::Interpolate;
pub use signal::{FilterSignal, FindPeaks, FourierTransform};

/// How often long loops poll `ctx.is_cancelled()`.
pub(crate) const CANCEL_STRIDE: usize = 8192;

/// Catalog entries for all science nodes.
pub fn entries() -> Vec<Entry> {
    vec![
        entry::<CurveFit>("CurveFit"),
        entry::<Interpolate>("Interpolate"),
        entry::<FourierTransform>("FourierTransform"),
        entry::<FilterSignal>("FilterSignal"),
        entry::<FindPeaks>("FindPeaks"),
        entry::<Integrate>("Integrate"),
        entry::<Differentiate>("Differentiate"),
    ]
}

pub(crate) fn cancelled() -> Result<KernelOutput, KernelError> {
    Ok(KernelOutput::Map(ValueMap::new()))
}

pub(crate) fn waiting(ctx: &mut Context, text: &str, outputs: &[&str]) -> Result<KernelOutput, KernelError> {
    ctx.display("status", text);
    Ok(KernelOutput::Map(outputs.iter().map(|k| (k.to_string(), Value::None)).collect::<ValueMap>()))
}

pub(crate) fn check_cancelled(ctx: &Context) -> Result<(), String> {
    if ctx.is_cancelled() { Err(CANCEL_SENTINEL.into()) } else { Ok(()) }
}

pub(crate) const CANCEL_SENTINEL: &str = "\0cancelled";

pub(crate) fn finish(res: Result<KernelOutput, String>, ctx: &Context) -> Result<KernelOutput, KernelError> {
    match res {
        Ok(out) => Ok(out),
        Err(e) if e == CANCEL_SENTINEL && ctx.is_cancelled() => cancelled(),
        Err(e) => Err(KernelError::new(e)),
    }
}

/// Ensure a scalar output value is finite before leaving a node.
pub(crate) fn ensure_finite_scalar(val: f64, label: &str) -> Result<f64, String> {
    if val.is_nan() {
        return Err(format!("{label} produced NaN (not a number). Check the input values."));
    }
    if val.is_infinite() {
        return Err(format!("{label} overflowed to infinity. Try scaling the input values."));
    }
    Ok(val)
}

/// Convert a float slice into an `Nd` of `dtype` (`F32` or `F64`), refusing
/// NaN or infinity in both `f64` and narrowed `f32` results.
pub(crate) fn checked_float_array_out(
    data: Vec<f64>,
    dtype: DType,
    label: &str,
    ctx: &Context,
) -> Result<Value, String> {
    let narrow = dtype == DType::F32;
    for (i, &v) in data.iter().enumerate() {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        if v.is_nan() {
            return Err(format!("{label} produced NaN at position {i}. Check the input values."));
        }
        if v.is_infinite() {
            return Err(format!(
                "{label} overflowed to infinity at position {i}. Try scaling the input values."
            ));
        }
        if narrow && !(v as f32).is_finite() {
            return Err(format!(
                "{label} overflowed float32 range at position {i}. Convert the input to float64 or scale the values."
            ));
        }
    }
    let nd = match dtype {
        DType::F32 => Nd::new(DType::F32, vec![data.len()], Data::Float(data)),
        _ => Nd::floats(vec![data.len()], data),
    };
    Ok(nd.to_value())
}

/// Convert a complex slice into an `Nd` of `dtype` (`C64` or `C128`), refusing
/// NaN or infinity in both `f64` and narrowed `f32` components.
pub(crate) fn checked_complex_array_out(
    data: Vec<C>,
    dtype: DType,
    label: &str,
    ctx: &Context,
) -> Result<Value, String> {
    let narrow = dtype == DType::C64;
    for (i, &z) in data.iter().enumerate() {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        if z.re.is_nan() || z.im.is_nan() {
            return Err(format!("{label} produced NaN at position {i}. Check the input values."));
        }
        if z.re.is_infinite() || z.im.is_infinite() {
            return Err(format!(
                "{label} overflowed to infinity at position {i}. Try scaling the input values."
            ));
        }
        if narrow && (!(z.re as f32).is_finite() || !(z.im as f32).is_finite()) {
            return Err(format!(
                "{label} overflowed complex64 range at position {i}. Convert the input to complex128 or scale the values."
            ));
        }
    }
    let nd = match dtype {
        DType::C64 => Nd::new(DType::C64, vec![data.len()], Data::Complex(data)),
        _ => Nd::complex(vec![data.len()], data),
    };
    Ok(nd.to_value())
}

/// Keep `float32` only when every input dtype is `float32` or `complex64`.
pub(crate) fn float_out_dtype(dtypes: &[DType]) -> DType {
    let mut saw_f32 = false;
    for &d in dtypes {
        match d {
            DType::F32 | DType::C64 => saw_f32 = true,
            _ => return DType::F64,
        }
    }
    if saw_f32 { DType::F32 } else { DType::F64 }
}

/// Check that a 1-D array contains only finite numbers; report the exact
/// 0-based position of the first NaN or infinity.
pub(crate) fn ensure_finite_real(vals: &[f64], label: &str, ctx: &Context) -> Result<(), String> {
    for (i, &v) in vals.iter().enumerate() {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        if v.is_nan() {
            return Err(format!("{label} contains NaN at position {i}. Remove non-finite values first."));
        }
        if v.is_infinite() {
            return Err(format!(
                "{label} contains infinity at position {i}. Remove non-finite values first."
            ));
        }
    }
    Ok(())
}

/// Check that a 1-D complex array contains only finite numbers.
pub(crate) fn ensure_finite_complex(vals: &[C], label: &str, ctx: &Context) -> Result<(), String> {
    for (i, &z) in vals.iter().enumerate() {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        if z.re.is_nan() || z.im.is_nan() {
            return Err(format!("{label} contains NaN at position {i}. Remove non-finite values first."));
        }
        if z.re.is_infinite() || z.im.is_infinite() {
            return Err(format!(
                "{label} contains infinity at position {i}. Remove non-finite values first."
            ));
        }
    }
    Ok(())
}

/// Read a required or optional 1-D real array input.
/// Returns `Ok(None)` when missing or `Value::None`.
/// Rejects 0-D scalars, 2-D+ arrays, complex numbers, and non-finite values.
pub(crate) fn read_real_1d(
    inputs: &ValueMap,
    name: &str,
    label: &str,
    node_name: &str,
    ctx: &Context,
) -> Result<Option<(Vec<f64>, DType)>, String> {
    let raw = get(inputs, name);
    if raw.is_none() {
        return Ok(None);
    }
    let nd = Nd::from_value(raw).map_err(|e| format!("{label}: {e}"))?;
    if nd.ndim() == 0 {
        return Err(format!("{label} must be a 1-D array, got a scalar (0-D)."));
    }
    if nd.ndim() > 1 {
        return Err(format!("{label} must be a 1-D array, got shape {} ({}-D).", nd.shape_repr(), nd.ndim()));
    }
    if nd.fam() == Fam::Complex {
        return Err(format!(
            "{label} contains complex numbers, which {node_name} does not support. Use real numbers instead."
        ));
    }
    let vals = nd.to_f64();
    ensure_finite_real(&vals, label, ctx)?;
    Ok(Some((vals, nd.dtype)))
}

/// Read a 1-D real or complex array input (used by `FourierTransform`).
pub(crate) enum RealOrComplex1d {
    Real(Vec<f64>, DType),
    Complex(Vec<C>, DType),
}

pub(crate) fn read_signal_1d(
    inputs: &ValueMap,
    name: &str,
    label: &str,
    ctx: &Context,
) -> Result<Option<RealOrComplex1d>, String> {
    let raw = get(inputs, name);
    if raw.is_none() {
        return Ok(None);
    }
    let nd = Nd::from_value(raw).map_err(|e| format!("{label}: {e}"))?;
    if nd.ndim() == 0 {
        return Err(format!("{label} must be a 1-D array, got a scalar (0-D)."));
    }
    if nd.ndim() > 1 {
        return Err(format!("{label} must be a 1-D array, got shape {} ({}-D).", nd.shape_repr(), nd.ndim()));
    }
    if nd.fam() == Fam::Complex {
        let vals = nd.to_c();
        ensure_finite_complex(&vals, label, ctx)?;
        Ok(Some(RealOrComplex1d::Complex(vals, nd.dtype)))
    } else {
        let vals = nd.to_f64();
        ensure_finite_real(&vals, label, ctx)?;
        Ok(Some(RealOrComplex1d::Real(vals, nd.dtype)))
    }
}

/// Read a finite float setting with a visible label in any error message.
pub(crate) fn get_finite_f64(
    inputs: &ValueMap,
    name: &str,
    label: &str,
    default: f64,
) -> Result<f64, String> {
    let v = get_or(inputs, name, Value::Float(default));
    let x = if v.is_none() { default } else { py::float_for(label, &v)? };
    if !x.is_finite() {
        return Err(format!("{label} must be a finite number."));
    }
    Ok(x)
}

/// Read a boolean setting from a `bool` or `"true"` / `"false"` text.
pub(crate) fn get_bool(inputs: &ValueMap, name: &str, label: &str, default: bool) -> Result<bool, String> {
    match inputs.get(name) {
        None | Some(Value::None) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(Value::Str(s)) if s.trim().eq_ignore_ascii_case("true") => Ok(true),
        Some(Value::Str(s)) if s.trim().eq_ignore_ascii_case("false") => Ok(false),
        Some(other) => Err(format!("{label} must be true or false, got {}.", py::type_with_article(other))),
    }
}

/// Read a choice setting as lowercase trimmed text, using `default` when unset.
pub(crate) fn get_choice(inputs: &ValueMap, name: &str, default: &str) -> String {
    match inputs.get(name) {
        None | Some(Value::None) => default.to_string(),
        Some(v) => py::str(v).trim().to_ascii_lowercase(),
    }
}

/// Format a number concisely for status lines (never prints `-0`).
pub(crate) fn fmt_num(x: f64) -> String {
    if x == 0.0 {
        return "0".into();
    }
    let ax = x.abs();
    if (1e-3..1e5).contains(&ax) {
        let s = format!("{x:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        format!("{x:.4e}")
    }
}

/// Shorten an unknown choice token for error messages, naming visible labels.
pub(crate) fn bad_choice(label: &str, got: &str, options: &str) -> String {
    format!("Unknown {label} '{}'. Choose {options}.", py::shorten_text(got, py::MAX_QUOTED_CHARS))
}

/// Build an index grid `0.0, 1.0, ..., n - 1`.
pub(crate) fn index_grid(n: usize) -> Vec<f64> {
    (0..n).map(|i| i as f64).collect()
}

/// Verify `x` and `y` have the same length.
pub(crate) fn check_same_len(x_len: usize, y_len: usize, x_label: &str, y_label: &str) -> Result<(), String> {
    if x_len != y_len {
        return Err(format!("{x_label} and {y_label} must have the same length (got {x_len} and {y_len})."));
    }
    Ok(())
}

/// Check that `x` strictly rises or strictly falls all the way, naming the
/// first repeated value or direction change.
pub(crate) fn check_monotonic_x(x: &[f64], label: &str, ctx: &Context) -> Result<(), String> {
    if x.len() < 2 {
        return Ok(());
    }
    let d0 = x[1] - x[0];
    if d0 == 0.0 {
        return Err(format!(
            "{label} has repeated value {} at positions 0 and 1. {label} values must strictly increase or decrease.",
            fmt_num(x[1])
        ));
    }
    let rising = d0 > 0.0;
    for i in 2..x.len() {
        if i.is_multiple_of(CANCEL_STRIDE) {
            check_cancelled(ctx)?;
        }
        let d = x[i] - x[i - 1];
        if d == 0.0 {
            return Err(format!(
                "{label} has repeated value {} at positions {} and {}. {label} values must strictly increase or decrease.",
                fmt_num(x[i]),
                i - 1,
                i
            ));
        }
        if (d > 0.0) != rising {
            let dir = if rising { "rising" } else { "falling" };
            return Err(format!(
                "{label} must keep {dir} all the way, but it turns at position {i} (from {} to {}).",
                fmt_num(x[i - 1]),
                fmt_num(x[i])
            ));
        }
    }
    Ok(())
}

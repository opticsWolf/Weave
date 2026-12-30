// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The nodes that make arrays: the array generator, the math and
//! scientific constants, the 1-D, 2-D and N-D ranges, list to array, the
//! complex combiner and the 1-D and 2-D signal generators (V6 `array.py`,
//! `constant.py`, `range.py`, `range_nd.py`, `list_to_array.py`,
//! `complex_combiner.py`, `signal_generator.py`).
//!
//! `np.arange` and `np.linspace` are NumPy's: an arange takes its length
//! from the float arguments, then fills from its first two elements cast to
//! the dtype (so `arange(0, 5, 1.5, int64)` is `0, 1, 2, 3`). Unlike NumPy's it
//! refuses a step that the dtype rounds to nothing. A linspace
//! is `i * step + start` with the last element set to `stop`. Random fills
//! and noise draw from Rust's generator, not NumPy's.

use std::f64::consts::PI;
use std::sync::Arc;

use num_complex::Complex64 as C;
use rand::Rng;
use rand_distr::{Distribution, StandardNormal};
use weave_array::DType;
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

use crate::math::{empty, shape_status};
use crate::nd::{self, Data, Fam, Nd, fam};
use crate::ufunc::divmod;
use crate::views::clamp_dims;
use crate::{DynamicHooks, entry, get, get_f64, get_i64, get_str, out};

fn dtype_of(name: &str) -> Result<DType, String> {
    DType::from_name(name).ok_or_else(|| format!("Unknown data type '{name}'."))
}

/// An array of *dtype* from float elements (`astype`, NumPy's casts).
fn floats_as(dtype: DType, shape: Vec<usize>, v: Vec<f64>) -> Nd {
    Nd::new(dtype, shape, Data::Float(v))
}

/// The most elements a node here makes, as the list ranges allow. A failed
/// allocation ends the whole program, so a size is checked before it is asked
/// for.
const MAX_ELEMENTS: usize = 100_000_000;

/// *n* itself, or an error when an array of that many elements is too large.
pub(crate) fn check_elements(n: usize) -> Result<usize, String> {
    if n <= MAX_ELEMENTS {
        return Ok(n);
    }
    Err("The array would have more than 100,000,000 elements. Make it smaller.".into())
}

/// How many elements an array of *shape* has, up to [`MAX_ELEMENTS`].
fn elements(shape: &[usize]) -> Result<usize, String> {
    if shape.contains(&0) {
        return Ok(0);
    }
    check_elements(shape.iter().fold(1usize, |n, d| n.saturating_mul(*d)))
}

fn random_uniform(n: usize, low: f64, high: f64) -> Vec<f64> {
    let mut rng = rand::rng();
    (0..n).map(|_| low + (high - low) * rng.random::<f64>()).collect()
}

fn random_normal(n: usize) -> Vec<f64> {
    let mut rng = rand::rng();
    (0..n).map(|_| StandardNormal.sample(&mut rng)).collect()
}

// --- array ------------------------------------------------------------------

/// `build_array`: an array of *shape* filled by *mode*.
fn build_array(shape: &[usize], mode: &str, dtype: DType, fill: f64) -> Nd {
    let n: usize = shape.iter().product();
    let v = match mode {
        "ones" => vec![1.0; n],
        "full" => vec![fill; n],
        "random_uniform" => random_uniform(n, 0.0, 1.0),
        "random_normal" => random_normal(n),
        "eye" if shape.len() == 1 => vec![1.0; n],
        "eye" => {
            let inner: usize = shape[2..].iter().product();
            let mut v = vec![0.0; n];
            for i in 0..shape[0].min(shape[1]) {
                v[(i * shape[1] + i) * inner] = 1.0;
            }
            v
        }
        _ => vec![0.0; n],
    };
    floats_as(dtype, shape.to_vec(), v)
}

/// `ArrayCreate`.
#[derive(Default)]
pub struct ArrayNode;
impl ArrayNode {
    fn build(inputs: &ValueMap) -> Result<Nd, String> {
        let mut shape = Vec::new();
        for d in 0..clamp_dims(get(inputs, "dims")) {
            let size = match get(inputs, &format!("dim_{d}")) {
                Value::None => 3,
                v => weave_stdlib::py::int_for(&format!("Dim {d}"), v)?,
            };
            shape.push(size.max(1) as usize);
        }
        let dtype = dtype_of(&get_str(inputs, "dtype", "float64"))?;
        let fill = get_f64(inputs, "fill_value", "Value", 0.0)?;
        elements(&shape)?;
        Ok(build_array(&shape, &get_str(inputs, "fill_type", "zeros"), dtype, fill))
    }
}
impl Kernel for ArrayNode {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        match Self::build(inputs) {
            Ok(a) => {
                ctx.display("status", shape_status(&a, false));
                out([("array", a.to_value())])
            }
            Err(e) => Err(KernelError::new(e)),
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(DynamicHooks("ArrayCreate")))
    }
}

// --- constants --------------------------------------------------------------

// NumPy's math constants are deliberate literals (several match std constants
// the approx_constant lint wants named).
#[allow(clippy::approx_constant)]
const MATH: &[(&str, f64, &str)] = &[
    ("pi", PI, "Pi  ≈ 3.14159265…"),
    ("tau", 2.0 * PI, "Tau = 2π  ≈ 6.28318530…"),
    ("e", std::f64::consts::E, "Euler's number  ≈ 2.71828182…"),
    ("phi", 1.618_033_988_749_895, "Golden ratio  ≈ 1.61803398…"),
    ("sqrt2", std::f64::consts::SQRT_2, "Square root of 2  ≈ 1.41421356…"),
    ("sqrt3", 1.732_050_807_568_877_2, "Square root of 3  ≈ 1.73205080…"),
    ("sqrt5", 2.236_067_977_499_79, "Square root of 5  ≈ 2.23606797…"),
    ("ln2", std::f64::consts::LN_2, "Natural log of 2  ≈ 0.69314718…"),
    ("ln10", std::f64::consts::LN_10, "Natural log of 10  ≈ 2.30258509…"),
    ("log2e", std::f64::consts::LOG2_E, "Log base-2 of e  ≈ 1.44269504…"),
    ("log10e", std::f64::consts::LOG10_E, "Log base-10 of e  ≈ 0.43429448…"),
    ("euler_gamma", 0.577_215_664_901_532_9, "Euler–Mascheroni  ≈ 0.57721566…"),
    ("zeta2", PI * PI / 6.0, "Basel problem  ≈ 1.64493406…"),
    ("zeta3", 1.202_056_903_159_594, "Apéry's constant  ≈ 1.20205690…"),
    ("catalan", 0.915_965_594_177_219, "Catalan's constant  ≈ 0.91596559…"),
];

const SCIENCE: &[(&str, f64, &str)] = &[
    ("c", 2.99792458e8, "2.99792458×10⁸ m/s"),
    ("e_charge", 1.602176634e-19, "1.602176634×10⁻¹⁹ C"),
    ("eps0", 8.8541878188e-12, "8.8541878188×10⁻¹² F/m"),
    ("mu0", 1.25663706127e-6, "1.25663706127×10⁻⁶ N/A²"),
    ("alpha", 7.2973525643e-3, "7.2973525643×10⁻³"),
    ("h", 6.62607015e-34, "6.62607015×10⁻³⁴ J·s"),
    ("hbar", 1.05457181764e-34, "1.05457181764×10⁻³⁴ J·s"),
    ("m_e", 9.1093837139e-31, "9.1093837139×10⁻³¹ kg"),
    ("m_p", 1.67262192595e-27, "1.67262192595×10⁻²⁷ kg"),
    ("m_n", 1.67492750056e-27, "1.67492750056×10⁻²⁷ kg"),
    ("a0", 5.29177210544e-11, "5.29177210544×10⁻¹¹ m"),
    ("rydberg", 1.0973731568157e7, "1.0973731568157×10⁷ m⁻¹"),
    ("k_b", 1.380649e-23, "1.380649×10⁻²³ J/K"),
    ("n_avogadro", 6.02214076e+23, "6.02214076e+23 mol⁻¹"),
    ("r_gas", 8.314462618, "8.314462618 J/(mol·K)"),
    ("faraday", 96485.33212, "96485.33212 C/mol"),
    ("sigma_sb", 5.670374419e-8, "5.670374419×10⁻⁸ W/(m²·K⁴)"),
    ("g_gravitational", 6.67430e-11, "6.67430×10⁻¹¹ m³/(kg·s²)"),
    ("g_std", 9.80665, "9.80665 m/s²"),
    ("amu", 1.66053906660e-27, "1.66053906660×10⁻²⁷ kg"),
    ("atm", 101325.0, "101325.0 Pa"),
];

/// The constant nodes: the chosen constant and, in `status`, its value
/// (`%.15g`) and description.
#[derive(Default)]
pub struct Constant<const SCI: bool>;
impl<const SCI: bool> Kernel for Constant<SCI> {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let table = if SCI { SCIENCE } else { MATH };
        let key = get_str(inputs, "constant", table[0].0);
        match table.iter().find(|(k, _, _)| *k == key) {
            Some((_, value, desc)) => {
                ctx.display("status", format!("{}\n{desc}", weave_array::text::g(*value, 15)));
                out([("value", Value::Float(*value))])
            }
            None => Err(KernelError::new(format!("Unknown constant '{key}'."))),
        }
    }
}

// --- ranges -----------------------------------------------------------------

/// How many elements `np.arange(start, stop, step)` has.
fn arange_len(start: f64, stop: f64, step: f64) -> Result<usize, String> {
    if step == 0.0 {
        return Err("Step cannot be zero.".into());
    }
    let len = ((stop - start) / step).ceil();
    if len.is_nan() {
        return Err("Cannot compute range length from start, stop and step.".into());
    }
    if len > MAX_ELEMENTS as f64 {
        return Err(format!(
            "A step of {step} from {start} to {stop} makes more than 100,000,000 elements. \
             Use a larger step or a shorter range."
        ));
    }
    Ok(if len <= 0.0 { 0 } else { len as usize })
}

/// `np.arange(start, stop, step, dtype=dtype)`, but an error where every
/// element would be the same.
pub fn arange(start: f64, stop: f64, step: f64, dtype: DType) -> Result<Nd, String> {
    let n = arange_len(start, stop, step)?;
    let first = Nd::new(dtype, vec![2], Data::Float(vec![start, start + step]));
    let stuck = match &first.data {
        Data::Int(v) => v[0] == v[1],
        Data::Float(v) => v[0] == v[1],
        Data::Complex(v) => v[0] == v[1],
        Data::Bool(_) => false,
    };
    if stuck && n > 1 {
        return Err(format!(
            "A step of {step} is too small for {}: every element would be the same. \
             Use a larger step or another dtype.",
            dtype.name()
        ));
    }
    let data = match &first.data {
        Data::Int(v) => {
            let (s, delta) = (v[0], v[1].wrapping_sub(v[0]));
            Data::Int((0..n as i64).map(|i| nd::wrap(dtype, s.wrapping_add(i.wrapping_mul(delta)))).collect())
        }
        Data::Float(v) => {
            let r = |x: f64| nd::round_f(dtype, x);
            let (s, delta) = (v[0], r(v[1] - v[0]));
            Data::Float((0..n).map(|i| if i < 2 { v[i] } else { r(s + r(r(i as f64) * delta)) }).collect())
        }
        Data::Complex(v) => {
            let (s, delta) = (v[0], v[1] - v[0]);
            Data::Complex(
                (0..n)
                    .map(|i| {
                        if i < 2 {
                            v[i]
                        } else {
                            C::new(s.re + i as f64 * delta.re, s.im + i as f64 * delta.im)
                        }
                    })
                    .collect(),
            )
        }
        Data::Bool(v) => Data::Bool((0..n).map(|i| v[i.min(1)]).collect()),
    };
    Ok(Nd::new(dtype, vec![n], data))
}

/// `np.linspace(start, stop, num)` in `float64`.
pub fn linspace_f64(start: f64, stop: f64, num: i64) -> Result<Vec<f64>, String> {
    if num < 0 {
        return Err(format!("Number of samples must be zero or greater (got {num})."));
    }
    let num = elements(&[num as usize])?;
    let div = num.saturating_sub(1) as f64;
    let delta = stop - start;
    let mut y: Vec<f64> = if num > 1 {
        let step = delta / div;
        if step == 0.0 {
            (0..num).map(|i| (i as f64 / div) * delta + start).collect()
        } else {
            (0..num).map(|i| i as f64 * step + start).collect()
        }
    } else {
        (0..num).map(|i| i as f64 * delta + start).collect()
    };
    if num > 1 {
        y[num - 1] = stop;
    }
    Ok(y)
}

/// `np.linspace(start, stop, num, dtype=dtype)` (integers floored).
pub fn linspace(start: f64, stop: f64, num: i64, dtype: DType) -> Result<Nd, String> {
    let mut y = linspace_f64(start, stop, num)?;
    if fam(dtype) == Fam::Int {
        y = y.into_iter().map(f64::floor).collect();
    }
    let n = y.len();
    Ok(floats_as(dtype, vec![n], y))
}

/// `_build_1d`.
fn build_1d(start: f64, stop: f64, step: f64, num: i64, mode: &str, dtype: DType) -> Result<Nd, String> {
    if mode == "arange" { arange(start, stop, step, dtype) } else { linspace(start, stop, num.max(2), dtype) }
}

/// `np.meshgrid(*arrays, indexing="ij")`, one array per range.
fn meshgrid(arrays: &[Nd]) -> Vec<Nd> {
    let shape: Vec<usize> = arrays.iter().map(Nd::size).collect();
    let total: usize = shape.iter().product();
    let st = nd::strides(&shape);
    arrays
        .iter()
        .enumerate()
        .map(|(k, a)| {
            let idx: Vec<usize> = (0..total).map(|i| (i / st[k]) % shape[k]).collect();
            a.take(&idx, shape.clone())
        })
        .collect()
}

/// `np.stack(parts)` along a new first axis.
fn stack(parts: &[Nd]) -> Nd {
    let mut shape = vec![parts.len()];
    shape.extend(parts[0].shape.iter().copied());
    let flat: Vec<Nd> = parts.iter().map(Nd::ravel).collect();
    nd::concatenate(&flat, 0).reshaped(shape)
}

/// `np.column_stack(parts)` of equal-length 1-D arrays.
fn column_stack(parts: &[Nd]) -> Nd {
    let n = parts[0].size();
    let k = parts.len();
    let s = stack(parts);
    let idx: Vec<usize> = (0..n * k).map(|i| (i % k) * n + i / k).collect();
    s.take(&idx, vec![n, k])
}

/// `np.multiply.outer(a, b)`.
fn outer(a: &Nd, b: &Nd) -> Result<Nd, String> {
    let mut sa = a.shape.clone();
    sa.extend(std::iter::repeat_n(1, b.ndim()));
    let x = a.clone().reshaped(sa);
    crate::ufunc::binary(crate::ufunc::Bin::Mul, &x, b)
}

/// The first *n* elements of 1-D *a*.
fn head(a: &Nd, n: usize) -> Nd {
    a.take(&(0..n).collect::<Vec<_>>(), vec![n])
}

/// The ranges' status: `Shape: (2×3)\nDtype: float64` (no "scalar").
fn range_status(a: &Nd) -> String {
    let s: Vec<String> = a.shape.iter().map(|d| d.to_string()).collect();
    format!("Shape: ({})\nDtype: {}", s.join("×"), a.dtype.name())
}

fn range_inputs(inputs: &ValueMap, ax: &str) -> Result<(f64, f64, f64, i64), String> {
    let suffix = match ax.strip_prefix('_') {
        Some(d) => format!(" {d}"),
        None => String::new(),
    };
    Ok((
        get_f64(inputs, &format!("start{ax}"), &format!("Start{suffix}"), 0.0)?,
        get_f64(inputs, &format!("stop{ax}"), &format!("Stop{suffix}"), 10.0)?,
        get_f64(inputs, &format!("step{ax}"), &format!("Step{suffix}"), 1.0)?,
        get_i64(inputs, &format!("num{ax}"), &format!("Num{suffix}"), 50)?,
    ))
}

/// `ArrayRange1D` (V6 lets its errors through to the engine).
#[derive(Default)]
pub struct Range1D;
impl Kernel for Range1D {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let (start, stop, step, num) = range_inputs(inputs, "").map_err(KernelError::new)?;
        let dtype = dtype_of(&get_str(inputs, "dtype", "float64")).map_err(KernelError::new)?;
        let mode = get_str(inputs, "mode", "arange");
        let a = build_1d(start, stop, step, num, &mode, dtype).map_err(KernelError::new)?;
        ctx.display("status", range_status(&a));
        out([("array", a.to_value())])
    }
}

/// `ArrayRange2D`.
#[derive(Default)]
pub struct Range2D;
impl Range2D {
    fn build(inputs: &ValueMap) -> Result<Nd, String> {
        let dtype = dtype_of(&get_str(inputs, "dtype", "float64"))?;
        let mode = get_str(inputs, "mode", "arange");
        let result_mode = get_str(inputs, "result_mode", "meshgrid_x");
        let mut axes = Vec::new();
        for ax in ["_0", "_1"] {
            let (start, stop, step, num) = range_inputs(inputs, ax)?;
            axes.push(build_1d(start, stop, step, num, &mode, dtype)?);
        }
        let (n0, n1) = (axes[0].size(), axes[1].size());
        elements(&match result_mode.as_str() {
            "meshgrid_stack" => vec![2, n0, n1],
            "column_stack" => vec![2, n0.min(n1)],
            _ => vec![n0, n1],
        })?;
        Ok(match result_mode.as_str() {
            "meshgrid_x" => meshgrid(&axes).swap_remove(0),
            "meshgrid_y" => meshgrid(&axes).swap_remove(1),
            "meshgrid_stack" => stack(&meshgrid(&axes)),
            "column_stack" => {
                let n = axes[0].size().min(axes[1].size());
                column_stack(&[head(&axes[0], n), head(&axes[1], n)])
            }
            _ => outer(&axes[0], &axes[1])?,
        })
    }
}
impl Kernel for Range2D {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let a = Self::build(inputs).map_err(KernelError::new)?;
        ctx.display("status", range_status(&a));
        out([("array", a.to_value())])
    }
}

/// `ArrayRangeND`.
#[derive(Default)]
pub struct RangeND;
impl RangeND {
    fn build(inputs: &ValueMap) -> Result<Nd, String> {
        let dims = clamp_dims(get(inputs, "dims"));
        let gen_mode = get_str(inputs, "gen_mode", "arange").to_lowercase().trim().to_string();
        let result_mode = get_str(inputs, "result_mode", "shape_fill").to_lowercase().trim().to_string();
        let fill_type =
            get_str(inputs, "fill_type", "zeros").to_lowercase().replace(' ', "_").trim().to_string();
        let dtype = dtype_of(&get_str(inputs, "dtype", "float64"))?;
        let fills = result_mode == "shape_fill";
        let mut arrays = Vec::new();
        let mut sizes = Vec::new();
        for d in 0..dims {
            let start = get_f64(inputs, &format!("Start {d}"), &format!("Start {d}"), 0.0)?;
            let stop = get_f64(inputs, &format!("Stop {d}"), &format!("Stop {d}"), 10.0)?;
            if gen_mode == "arange" {
                let step = get_f64(inputs, &format!("Step {d}"), &format!("Step {d}"), 1.0)?;
                let on_axis = |e: String| format!("Dimension {d}: {e}");
                sizes.push(arange_len(start, stop, step).map_err(on_axis)?.max(1));
                if !fills {
                    arrays.push(arange(start, stop, step, dtype).map_err(on_axis)?);
                }
            } else {
                let num = get_i64(inputs, &format!("Num {d}"), &format!("Num {d}"), 10)?.max(2);
                sizes.push(num as usize);
                if !fills {
                    arrays.push(linspace(start, stop, num, dtype)?);
                }
            }
        }
        let n = elements(&match result_mode.as_str() {
            "column_stack" => vec![dims, sizes.iter().copied().min().unwrap_or(0)],
            "meshgrid_stack" => [&[dims], &sizes[..]].concat(),
            _ => sizes.clone(),
        })?;
        if !fills {
            if arrays.len() == 1 {
                return Ok(arrays.remove(0));
            }
            match result_mode.as_str() {
                "meshgrid_stack" => return Ok(stack(&meshgrid(&arrays))),
                "outer" => {
                    let mut acc = arrays[0].clone();
                    for a in &arrays[1..] {
                        acc = outer(&acc, a)?;
                    }
                    return Ok(acc);
                }
                "column_stack" => {
                    let n = arrays.iter().map(Nd::size).min().unwrap_or(0);
                    let parts: Vec<Nd> = arrays.iter().map(|a| head(a, n)).collect();
                    return Ok(column_stack(&parts));
                }
                _ => {}
            }
        }
        let fill = get_f64(inputs, "fill_value", "Value", 0.0)?;
        let v = match fill_type.as_str() {
            "ones" => vec![1.0; n],
            "full" => vec![fill; n],
            "random_uniform" if fam(dtype) == Fam::Int => {
                let mut rng = rand::rng();
                (0..n).map(|_| rng.random_range(0..100) as f64).collect()
            }
            "random_uniform" => random_uniform(n, 0.0, 1.0),
            _ => vec![0.0; n],
        };
        Ok(floats_as(dtype, sizes, v))
    }
}
impl Kernel for RangeND {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        match Self::build(inputs) {
            Ok(a) => {
                ctx.display("status", range_status(&a));
                out([("array", a.to_value())])
            }
            Err(e) => Err(KernelError::new(e)),
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(DynamicHooks("ArrayRangeND")))
    }
}

// --- list to array ----------------------------------------------------------

/// `ListNormalizer._walk_shape`: the shortest length at each depth.
fn walk_shape(node: &Value, shape: &mut Vec<usize>, depth: usize) {
    let Value::List(items) = node else { return };
    let n = items.len();
    if n == 0 {
        if shape.len() <= depth {
            shape.push(0);
        } else {
            shape[depth] = 0;
        }
        return;
    }
    if shape.len() <= depth {
        shape.push(n);
    } else if n < shape[depth] {
        shape[depth] = n;
    }
    let safe = shape[depth];
    for child in items.iter().take(safe).filter(|c| matches!(c, Value::List(_))) {
        walk_shape(child, shape, depth + 1);
    }
}

/// `ListNormalizer._detect_dtype`: found complex, float, int, bool.
fn detect_dtype(node: &Value, shape: &[usize], depth: usize, found: &mut [bool; 4]) {
    match node {
        Value::List(items) => {
            if depth < shape.len() {
                for item in items.iter().take(shape[depth]) {
                    detect_dtype(item, shape, depth + 1, found);
                }
            }
        }
        Value::Bool(_) => found[3] = true,
        Value::Float(_) => found[1] = true,
        Value::Int(_) => found[2] = true,
        _ => {}
    }
}

/// `ListNormalizer.trim`.
fn trim(node: &Value, shape: &[usize], depth: usize) -> Value {
    match node {
        Value::List(items) if depth < shape.len() => {
            Value::list(items.iter().take(shape[depth]).map(|c| trim(c, shape, depth + 1)).collect())
        }
        other => other.clone(),
    }
}

/// `ListNormalizer.convert`: the array, or `None` when the list is empty.
fn convert(raw: &Value, over: &str) -> Result<Option<Nd>, String> {
    let Value::List(items) = raw else {
        return Err(format!("Expected a list or array, got {}.", nd::value_type_name(raw)));
    };
    if items.is_empty() {
        return Ok(None);
    }
    let mut shape = Vec::new();
    walk_shape(raw, &mut shape, 0);
    if shape.is_empty() {
        return Ok(None);
    }
    let mut found = [false; 4];
    detect_dtype(raw, &shape, 0, &mut found);
    let detected = ["complex128", "float64", "int64", "bool"]
        .iter()
        .zip(found)
        .find(|(_, f)| *f)
        .map(|(d, _)| *d)
        .unwrap_or("float64");
    let dtype = dtype_of(if over.is_empty() || over == "auto" { detected } else { over })?;
    Nd::from_value(&trim(raw, &shape, 0)).map(|a| Some(a.astype(dtype)))
}

/// `ListToArray`.
#[derive(Default)]
pub struct ListToArray;
impl ListToArray {
    fn build(inputs: &ValueMap) -> Result<(Value, String), String> {
        let over = get_str(inputs, "dtype", "auto");
        let raw = get(inputs, "list");
        if matches!(raw, Value::None) {
            return Ok((Value::None, "Waiting for input".into()));
        }
        if !matches!(raw, Value::List(_)) && raw.as_array().is_some() {
            let a = Nd::from_value(raw)?;
            let a = if over == "auto" { a } else { a.astype(dtype_of(&over)?) };
            let status = format!("Cast: {}\n{}", a.shape_repr(), a.dtype.name());
            return Ok((a.to_value(), status));
        }
        match convert(raw, &over)? {
            Some(a) => {
                let status = format!("Shape: {}\nDtype: {}", a.shape_repr(), a.dtype.name());
                Ok((a.to_value(), status))
            }
            // A connected empty list `[]` is a real value, not a missing input.
            None => Ok((empty(DType::F64), "Empty list".into())),
        }
    }
}
impl Kernel for ListToArray {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let (a, status) = Self::build(inputs).map_err(KernelError::new)?;
        ctx.display("status", status);
        out([("array", a)])
    }
}

// --- complex combiner -------------------------------------------------------

/// `to_float64(value, component)`.
fn to_float64(v: &Value, imag: bool) -> Result<Nd, String> {
    match v {
        Value::None => Ok(Nd::floats(vec![1], vec![0.0])),
        Value::Bool(_) | Value::Int(_) | Value::Float(_) => {
            let label = if imag { "Imag fallback" } else { "Real fallback" };
            Ok(Nd::floats(vec![1], vec![weave_stdlib::py::float_for(label, v)?]))
        }
        Value::List(_) => {
            let a = Nd::from_value(v)?.astype(DType::F64);
            Ok(if a.ndim() == 0 { a.reshaped(vec![1]) } else { a })
        }
        _ if v.as_array().is_some() => {
            let a = Nd::from_value(v)?;
            Ok(match &a.data {
                Data::Complex(z) => {
                    Nd::floats(a.shape.clone(), z.iter().map(|z| if imag { z.im } else { z.re }).collect())
                }
                _ => a.astype(DType::F64),
            })
        }
        _ => Ok(Nd::floats(vec![1], vec![0.0])),
    }
}

/// `reduce_dims`: leading axes merged down to *target* dimensions.
fn reduce_dims(a: Nd, target: usize) -> Nd {
    if a.ndim() <= target {
        return a;
    }
    let leading = a.ndim() - target;
    let cut = (leading + 1).min(a.ndim());
    let merged: usize = a.shape[..cut].iter().product();
    let mut shape = vec![merged];
    shape.extend_from_slice(&a.shape[cut..]);
    a.reshaped(shape)
}

/// The rows *idx* of *a* along axis 0.
fn rows(a: &Nd, idx: &[usize]) -> Nd {
    let inner: usize = a.shape[1..].iter().product();
    let flat: Vec<usize> = idx.iter().flat_map(|r| r * inner..(r + 1) * inner).collect();
    let mut shape = a.shape.clone();
    shape[0] = idx.len();
    a.take(&flat, shape)
}

/// `align_length`.
fn align_length(re: Nd, im: Nd, mode: &str) -> (Nd, Nd) {
    let (lr, li) = (re.shape[0], im.shape[0]);
    if mode == "truncate" {
        let idx: Vec<usize> = (0..lr.min(li)).collect();
        return (rows(&re, &idx), rows(&im, &idx));
    }
    let n = lr.max(li);
    let pad = |a: Nd, l: usize| -> Nd {
        if l >= n {
            return a;
        }
        match mode {
            // An empty array has no last row to repeat.
            "continue" if l == 0 => a,
            "continue" => {
                let idx: Vec<usize> = (0..n).map(|i| i.min(l - 1)).collect();
                rows(&a, &idx)
            }
            "fill" => {
                let mut shape = a.shape.clone();
                shape[0] = n - l;
                let zeros = Nd::floats(shape.clone(), vec![0.0; shape.iter().product()]);
                nd::concatenate(&[a, zeros], 0)
            }
            _ => a,
        }
    };
    (pad(re, lr), pad(im, li))
}

/// `ComplexArray`.
#[derive(Default)]
pub struct ComplexCombiner;
impl ComplexCombiner {
    fn build(inputs: &ValueMap) -> Result<Nd, String> {
        let mode = get_str(inputs, "mismatch_mode", "truncate").to_lowercase();
        let mut re = to_float64(get(inputs, "real"), false)?;
        let mut im = to_float64(get(inputs, "imag"), true)?;
        if re.ndim() != im.ndim() {
            let t = re.ndim().min(im.ndim());
            re = reduce_dims(re, t);
            im = reduce_dims(im, t);
        }
        if re.ndim() == 0 || im.ndim() == 0 {
            return Err("Cannot combine 0-D (scalar) inputs as complex arrays.".into());
        }
        if re.shape[0] != im.shape[0] {
            (re, im) = align_length(re, im, &mode);
        }
        let shape = nd::broadcast_shapes(&[&re.shape, &im.shape])?;
        let ir = nd::broadcast_index(&re.shape, &shape);
        let ii = nd::broadcast_index(&im.shape, &shape);
        let (x, y) = (re.to_f64(), im.to_f64());
        // `re + 1j * im`: `1j * im` is `(0 * im - 0) + (0 + im) j`.
        let v = ir
            .iter()
            .zip(&ii)
            .map(|(i, j)| C::new(x[*i] + (0.0 * y[*j] - 0.0), 0.0 + (0.0 + y[*j])))
            .collect();
        Ok(Nd::complex(shape, v))
    }
}
impl Kernel for ComplexCombiner {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        match Self::build(inputs) {
            Ok(a) => {
                ctx.display("status", format!("Shape: ({})\nDtype: complex128", a.shape_str()));
                out([("array", a.to_value())])
            }
            Err(e) => Err(KernelError::new(e)),
        }
    }
}

// --- signal generators ------------------------------------------------------

/// The parameters of a waveform.
struct Wave {
    kind: String,
    freq: f64,
    duty: f64,
    width: f64,
    f_end: f64,
    amplitude: f64,
    offset: f64,
}

impl Wave {
    fn read(inputs: &ValueMap) -> Result<Wave, String> {
        Ok(Wave {
            kind: get_str(inputs, "signal_type", "sine"),
            freq: get_f64(inputs, "frequency", "Freq (Hz)", 1.0)?,
            duty: get_f64(inputs, "duty_cycle", "Duty cycle", 0.5)?,
            width: get_f64(inputs, "width", "Width (0-1)", 0.1)?,
            f_end: get_f64(inputs, "f_end", "End freq", 100.0)?,
            amplitude: get_f64(inputs, "amplitude", "Amplitude", 1.0)?,
            offset: get_f64(inputs, "offset", "Offset", 0.0)?,
        })
    }

    /// The unit waveform at time *t* with phase *ph* (`_shape`).
    fn unit(&self, t: f64, ph: f64, big_t: f64) -> Result<f64, String> {
        let two_pi = 2.0 * PI;
        let freq = self.freq;
        let tau = self.width.max(1e-12) * big_t;
        let phi = || divmod(freq * t + ph / two_pi, 1.0).1;
        let on = |b: bool| if b { 1.0 } else { 0.0 };
        Ok(match self.kind.as_str() {
            "sine" => (two_pi * freq * t + ph).sin(),
            "cosine" => (two_pi * freq * t + ph).cos(),
            "square" => {
                if phi() < self.duty {
                    1.0
                } else {
                    -1.0
                }
            }
            "sawtooth_rise" => 2.0 * phi() - 1.0,
            "sawtooth_fall" => 1.0 - 2.0 * phi(),
            "triangle" => 2.0 * (2.0 * phi() - 1.0).abs() - 1.0,
            "pulse" => on(phi() < self.duty),
            "step" => on(t >= divmod(ph / two_pi, 1.0).1 * big_t),
            "ramp" => t / big_t,
            "exp_rise" => 1.0 - (-t / tau).exp(),
            "exp_decay" => (-t / tau).exp(),
            "gaussian" | "sinc" => {
                let c = t - big_t / 2.0;
                let x = c / tau;
                let env = if self.kind == "gaussian" {
                    (-0.5 * (x * x)).exp()
                } else {
                    // `np.sinc`: sin(πx)/(πx), with x = 0 taken as 1e-20.
                    let y = PI * if x == 0.0 { 1.0e-20 } else { x };
                    y.sin() / y
                };
                env * (two_pi * freq * c + ph).cos()
            }
            "chirp_linear" => {
                (two_pi * (freq * t + (self.f_end - freq) * (t * t) / (2.0 * big_t)) + ph).sin()
            }
            "chirp_exp" => {
                let k = self.f_end / freq;
                // `np.isclose(k, 1.0)`.
                let cycles = if (k - 1.0).abs() <= 1e-8 + 1e-5 {
                    freq * t
                } else {
                    freq * big_t / k.ln() * (k.powf(t / big_t) - 1.0)
                };
                (two_pi * cycles + ph).sin()
            }
            other => return Err(format!("Unknown signal type '{other}'.")),
        })
    }

    /// The signal over one row per phase (`_waveform`).
    fn signal(&self, t: &[f64], phases: &[f64]) -> Result<Vec<f64>, String> {
        let n = t.len();
        let big_t = if n > 1 && t[n - 1] > 0.0 { t[n - 1] } else { 1.0 };
        let rows = phases.len();
        let unit: Vec<f64> = match self.kind.as_str() {
            "noise_uniform" => random_uniform(rows * n, -1.0, 1.0),
            "noise_normal" => random_normal(rows * n),
            "noise_pink" => pink_noise(rows, n),
            _ => {
                let mut v = Vec::with_capacity(rows * n);
                for ph in phases {
                    for x in t {
                        v.push(self.unit(*x, *ph, big_t)?);
                    }
                }
                v
            }
        };
        Ok(unit.into_iter().map(|u| self.amplitude * u + self.offset).collect())
    }
}

/// Unit-variance ~1/f noise along each row (`_pink_noise`: white noise
/// coloured in its spectrum).
fn pink_noise(rows: usize, n: usize) -> Vec<f64> {
    use realfft::RealFftPlanner;
    let mut out = Vec::with_capacity(rows * n);
    if n == 0 {
        return out;
    }
    let mut planner = RealFftPlanner::<f64>::new();
    let fwd = planner.plan_fft_forward(n);
    let inv = planner.plan_fft_inverse(n);
    for _ in 0..rows {
        let mut x = random_normal(n);
        let mut spec = fwd.make_output_vec();
        fwd.process(&mut x, &mut spec).expect("the FFT sizes match");
        for (k, z) in spec.iter_mut().enumerate() {
            *z = if k == 0 { C::new(0.0, 0.0) } else { *z / (k as f64 / n as f64).sqrt() };
        }
        // The first and (for an even length) the last term are real.
        spec[0].im = 0.0;
        if n.is_multiple_of(2)
            && let Some(last) = spec.last_mut()
        {
            last.im = 0.0;
        }
        let mut y = inv.make_output_vec();
        inv.process(&mut spec, &mut y).expect("the FFT sizes match");
        let y: Vec<f64> = y.into_iter().map(|v| v / n as f64).collect();
        let mean = y.iter().sum::<f64>() / n as f64;
        let std = (y.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / n as f64).sqrt();
        let std = if std == 0.0 { 1.0 } else { std };
        out.extend(y.into_iter().map(|v| v / std));
    }
    out
}

/// The signal generators: 1-D (`TWO_D` false) or one row per signal.
#[derive(Default)]
pub struct SignalGenerator<const TWO_D: bool>;
impl<const TWO_D: bool> SignalGenerator<TWO_D> {
    fn build(inputs: &ValueMap) -> Result<(Nd, Nd, String), String> {
        let wave = Wave::read(inputs)?;
        let rows = if TWO_D { get_i64(inputs, "n_signals", "N signals (rows)", 8)? } else { 1 };
        let n_label = if TWO_D { "N samples (cols)" } else { "N samples" };
        let n = get_i64(inputs, "n_samples", n_label, 1000)?;
        let sr = get_f64(inputs, "sample_rate", "Sample rate", 1000.0)?;
        elements(&[rows.max(0) as usize, n.max(0) as usize])?;
        let t = linspace_f64(0.0, n.saturating_sub(1) as f64 / sr, n)?;
        let phase_label = if TWO_D { "Base phase (rad)" } else { "Phase (rad)" };
        let phase = get_f64(inputs, "phase", phase_label, 0.0)?;
        let phases: Vec<f64> = if TWO_D {
            let shift = get_f64(inputs, "phase_shift_row", "Phase shift/row (rad)", 0.0)?;
            (0..rows.max(0)).map(|r| phase + r as f64 * shift).collect()
        } else {
            vec![phase]
        };
        if rows < 0 {
            return Err(format!("Number of signals must be zero or greater (got {rows})."));
        }
        let sig = wave.signal(&t, &phases)?;
        let shape = if TWO_D { vec![rows as usize, t.len()] } else { vec![t.len()] };
        let sig = floats_as(dtype_of(&get_str(inputs, "dtype", "float64"))?, shape, sig);
        let status = if TWO_D {
            format!("2D Signal Generated\nShape: ({})", sig.shape_str())
        } else {
            format!("Generated: {}\nShape: ({})", wave.kind, sig.shape_str())
        };
        let nt = t.len();
        Ok((Nd::floats(vec![nt], t), sig, status))
    }
}
impl<const TWO_D: bool> Kernel for SignalGenerator<TWO_D> {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        match Self::build(inputs) {
            Ok((t, sig, status)) => {
                ctx.display("status", status);
                out([("signal", sig.to_value()), ("time", t.to_value())])
            }
            Err(e) => Err(KernelError::new(e)),
        }
    }
}

pub fn entries() -> Vec<Entry> {
    vec![
        entry::<ArrayNode>("ArrayCreate"),
        entry::<Constant<false>>("MathConstant"),
        entry::<Constant<true>>("ScientificConstant"),
        entry::<Range1D>("ArrayRange1D"),
        entry::<Range2D>("ArrayRange2D"),
        entry::<RangeND>("ArrayRangeND"),
        entry::<ListToArray>("ListToArray"),
        entry::<ComplexCombiner>("ComplexArray"),
        entry::<SignalGenerator<false>>("SignalGenerator1D"),
        entry::<SignalGenerator<true>>("SignalGenerator2D"),
    ]
}

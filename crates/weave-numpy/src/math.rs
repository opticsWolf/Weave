// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The `NumPy / Math` nodes: arithmetic, unary math, logic and compare,
//! array ops, reductions and linear algebra (V6 `arithmetic.py`,
//! `unary_math.py`, `logic.py`, `array_ops.py`, `reduction.py`,
//! `linalg.py`).
//!
//! Each picks a NumPy function by its `op` label, applies it to `np.asarray`
//! of its inputs, casts to `dtype` unless that is `Auto`, and shows the
//! result's shape and dtype. As in V6, a ufunc on 0-d operands gives a
//! NumPy scalar (here a plain number) and a reduction keeps its dimensions.

use num_complex::Complex64 as C;
use weave_array::DType;
use weave_core::kernels::Entry;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

use crate::nd::{self, Data, Fam, Nd, broadcast_index, broadcast_shapes, lanes, result_type, shape_repr};
use crate::reduce::{self, Axis};
use crate::ufunc::{self, Bin, Un};
use crate::{entry, get, get_str, out};

/// A result: an array, or a NumPy scalar (what a ufunc gives for 0-d
/// operands).
#[derive(Clone, Debug)]
pub struct Res {
    pub nd: Nd,
    pub scalar: bool,
}

impl Res {
    pub fn array(nd: Nd) -> Res {
        Res { nd, scalar: false }
    }

    /// A ufunc's result: a scalar when it is 0-d.
    pub fn ufunc(nd: Nd) -> Res {
        let scalar = nd.ndim() == 0;
        Res { nd, scalar }
    }

    pub fn to_value(&self) -> Value {
        scalar_value(&self.nd, self.scalar)
    }
}

/// *nd* as a Weave value: a NumPy scalar (`scalar`) as a plain number,
/// complex ones and arrays as arrays.
pub fn scalar_value(nd: &Nd, scalar: bool) -> Value {
    if scalar && nd.size() == 1 {
        match &nd.data {
            Data::Bool(v) => return Value::Bool(v[0]),
            Data::Int(v) if nd.dtype != DType::U64 || v[0] >= 0 => return Value::Int(v[0]),
            Data::Float(v) => return Value::Float(v[0]),
            _ => {}
        }
    }
    nd.to_value()
}

/// `np.array([], dtype)`.
pub fn empty(dtype: DType) -> Value {
    Nd::empty(dtype).to_value()
}

/// The `dtype` control: `None` for `Auto`.
pub fn out_dtype(inputs: &ValueMap) -> Result<Option<DType>, String> {
    let name = get_str(inputs, "dtype", "Auto");
    if name == "Auto" || name == "auto" {
        return Ok(None);
    }
    DType::from_name(&name).map(Some).ok_or_else(|| format!("data type '{name}' not understood"))
}

/// The status line V6 shows for a result: `{shape}: (...)\n{dtype}: ...`.
pub fn shape_status(nd: &Nd, lower: bool) -> String {
    let (s, d) = if lower { ("shape", "dtype") } else { ("Shape", "Dtype") };
    format!("{s}: ({})\n{d}: {}", nd.shape_str(), nd.dtype.name())
}

/// The common body of the math nodes: `A` (and `B`) read, *op* applied,
/// the `dtype` cast, the status shown; an error shown as `error:` /
/// `Error:` with an empty result of *empty_dtype*.
fn run(
    inputs: &ValueMap,
    ctx: &mut Context,
    lower: bool,
    empty_dtype: DType,
    waiting: &str,
    op: impl FnOnce(&ValueMap) -> Result<Option<Res>, String>,
) -> Result<KernelOutput, KernelError> {
    if ctx.is_cancelled() {
        return out([("result", empty(empty_dtype))]);
    }
    let result = op(inputs).and_then(|r| match r {
        None => Ok(None),
        Some(mut r) => {
            if let Some(d) = out_dtype(inputs)? {
                r.nd = r.nd.astype(d);
            }
            Ok(Some(r))
        }
    });
    match result {
        Ok(None) => {
            ctx.display("status", waiting);
            out([("result", empty(empty_dtype))])
        }
        Ok(Some(r)) => {
            ctx.display("status", shape_status(&r.nd, lower));
            out([("result", r.to_value())])
        }
        Err(e) => {
            ctx.display("status", format!("{}: {e}", if lower { "error" } else { "Error" }));
            out([("result", empty(empty_dtype))])
        }
    }
}

/// `np.asarray(inputs[name])`, `None` when it is unset.
pub fn input(inputs: &ValueMap, name: &str) -> Result<Option<Nd>, String> {
    match get(inputs, name) {
        Value::None => Ok(None),
        v => Nd::from_value(v).map(Some),
    }
}

fn unknown(op: &str) -> String {
    format!("Unknown operation: {op}")
}

// --- arithmetic -------------------------------------------------------------

/// `NumpyArithmeticNode`.
#[derive(Default)]
pub struct Arithmetic;
impl Kernel for Arithmetic {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        run(inputs, ctx, true, DType::F64, "Waiting for A", |inputs| {
            let Some(a) = input(inputs, "A")? else { return Ok(None) };
            let b = match inputs.get("B") {
                Some(v) => Nd::from_value(v)?,
                None => return Err("'B'".into()),
            };
            let op = get_str(inputs, "op", "Add (A + B)");
            let bin = match op.as_str() {
                "Add (A + B)" => Bin::Add,
                "Subtract (A - B)" => Bin::Sub,
                "Multiply (A * B)" => Bin::Mul,
                "True Divide (A / B)" => Bin::TrueDiv,
                "Floor Divide (A // B)" => Bin::FloorDiv,
                "Modulo (A % B)" => Bin::Mod,
                "Power (A ** B)" => Bin::Pow,
                "Minimum (elem-wise)" => Bin::Min,
                "Maximum (elem-wise)" => Bin::Max,
                "Arctan2 (y=A, x=B)" => Bin::Arctan2,
                "Hypot (√(A²+B²))" => Bin::Hypot,
                "Copysign (|A|·sgn B)" => Bin::Copysign,
                "Fmod (C fmod)" => Bin::Fmod,
                "GCD (integer)" => return Ok(Some(Res::ufunc(ufunc::gcd_lcm(&a, &b, false)?))),
                "LCM (integer)" => return Ok(Some(Res::ufunc(ufunc::gcd_lcm(&a, &b, true)?))),
                other => return Err(unknown(other)),
            };
            Ok(Some(Res::ufunc(ufunc::binary(bin, &a, &b)?)))
        })
    }
}

// --- unary math -------------------------------------------------------------

/// `np.angle(a)`: `arctan2(imag, real)`; a real array runs `arctan2(0, a)`
/// with a weak Python zero.
fn angle(a: &Nd) -> Result<Nd, String> {
    if a.dtype == DType::Bool {
        return ufunc::angle(&a.astype(DType::I64));
    }
    ufunc::angle(a)
}

/// `NumpyUnaryMathNode`.
#[derive(Default)]
pub struct UnaryMath;
impl Kernel for UnaryMath {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        run(inputs, ctx, false, DType::F64, "Waiting for A", |inputs| {
            let Some(a) = input(inputs, "A")? else { return Ok(None) };
            let op = get_str(inputs, "op", "Sin");
            let un = match op.as_str() {
                "Sin" => Un::Sin,
                "Cos" => Un::Cos,
                "Tan" => Un::Tan,
                "Arcsin" => Un::Arcsin,
                "Arccos" => Un::Arccos,
                "Arctan" => Un::Arctan,
                "Sinh" => Un::Sinh,
                "Cosh" => Un::Cosh,
                "Tanh" => Un::Tanh,
                "Arcsinh" => Un::Arcsinh,
                "Arccosh" => Un::Arccosh,
                "Arctanh" => Un::Arctanh,
                "Deg → Rad" => Un::Deg2Rad,
                "Rad → Deg" => Un::Rad2Deg,
                "Exp (eˣ)" => Un::Exp,
                "Exp2 (2ˣ)" => Un::Exp2,
                "Expm1 (eˣ − 1)" => Un::Expm1,
                "Log (ln)" => Un::Log,
                "Log2" => Un::Log2,
                "Log10" => Un::Log10,
                "Log1p (ln(1+x))" => Un::Log1p,
                "Floor (⌊x⌋)" => Un::Floor,
                "Ceil (⌈x⌉)" => Un::Ceil,
                "Trunc (→ 0)" => Un::Trunc,
                "Rint (round int)" => Un::Rint,
                "Abs (|x|)" => Un::Abs,
                "Sign" => Un::Sign,
                "Negative" => Un::Negative,
                "Positive" => Un::Positive,
                "Reciprocal" => Un::Reciprocal,
                "Cube Root" => Un::Cbrt,
                "Square" => Un::Square,
                "Sqrt" => Un::Sqrt,
                // NumPy 2's `np.fix` is `np.trunc`.
                "Fix (→ 0 int)" => Un::Trunc,
                "Round (nearest)" => return Ok(Some(Res::ufunc(ufunc::round(&a)))),
                "Real Part" => return Ok(Some(Res::array(ufunc::real(&a)))),
                "Imaginary Part" => return Ok(Some(Res::array(ufunc::imag(&a)))),
                "Conjugate" => return Ok(Some(Res::ufunc(ufunc::conj(&a)))),
                "Angle (rad)" => return Ok(Some(Res::ufunc(angle(&a)?))),
                "Angle (deg)" => return Ok(Some(Res::ufunc(ufunc::unary(Un::Rad2Deg, &angle(&a)?)?))),
                other => return Err(unknown(other)),
            };
            Ok(Some(Res::ufunc(ufunc::unary(un, &a)?)))
        })
    }
}

// --- logic ------------------------------------------------------------------

/// `NumpyLogicNode`.
#[derive(Default)]
pub struct Logic;
impl Kernel for Logic {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        run(inputs, ctx, false, DType::Bool, "Waiting for input A", |inputs| {
            let Some(a) = input(inputs, "A")? else { return Ok(None) };
            let b = Nd::from_value(&crate::get_or(inputs, "B", Value::Float(1.0)))?;
            let op = get_str(inputs, "op", "Equal (A == B)");
            let bin = match op.as_str() {
                "Equal (A == B)" => Bin::Eq,
                "Not Equal (A != B)" => Bin::Ne,
                "Less (A < B)" => Bin::Lt,
                "Less or Equal (A <= B)" => Bin::Le,
                "Greater (A > B)" => Bin::Gt,
                "Greater or Equal (A >= B)" => Bin::Ge,
                "Logical AND" => Bin::And,
                "Logical OR" => Bin::Or,
                "Logical XOR" => Bin::Xor,
                "Bitwise AND" => Bin::BitAnd,
                "Bitwise OR" => Bin::BitOr,
                "Bitwise XOR" => Bin::BitXor,
                "Left Shift (A << B)" => Bin::Shl,
                "Right Shift (A >> B)" => Bin::Shr,
                other => return Err(unknown(other)),
            };
            Ok(Some(Res::ufunc(ufunc::binary(bin, &a, &b)?)))
        })
    }
}

// --- array ops --------------------------------------------------------------

/// NumPy's sort order of complex values (NaNs last).
fn c_order(a: &C, b: &C) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    let key = |z: &C| (z.re.is_nan(), z.im.is_nan());
    match (key(a), key(b)) {
        ((false, false), (false, false)) => {
            if ufunc::c_lt(*a, *b) {
                Less
            } else if ufunc::c_lt(*b, *a) {
                Greater
            } else {
                Equal
            }
        }
        (ka, kb) => ka.cmp(&kb),
    }
}

/// The stable sort order of the elements at *idx* of *a*.
fn order(a: &Nd, idx: &[usize]) -> Vec<usize> {
    let mut pos: Vec<usize> = (0..idx.len()).collect();
    match &a.data {
        Data::Bool(v) => pos.sort_by_key(|k| v[idx[*k]]),
        Data::Int(v) if crate::nd::is_unsigned(a.dtype) => pos.sort_by_key(|k| v[idx[*k]] as u64),
        Data::Int(v) => pos.sort_by_key(|k| v[idx[*k]]),
        Data::Float(v) => pos.sort_by(|x, y| {
            let (p, q) = (v[idx[*x]], v[idx[*y]]);
            match (p.is_nan(), q.is_nan()) {
                (false, false) => p.partial_cmp(&q).unwrap(),
                (a, b) => a.cmp(&b),
            }
        }),
        Data::Complex(v) => pos.sort_by(|x, y| c_order(&v[idx[*x]], &v[idx[*y]])),
    }
    pos
}

/// `np.sort(a, axis=-1)` (`arg`: `np.argsort`).
fn sort(a: &Nd, arg: bool) -> Result<Nd, String> {
    if a.ndim() == 0 {
        if arg {
            return Ok(Nd::ints(vec![1], vec![0]));
        }
        return Err("axis -1 is out of bounds for array of dimension 0".into());
    }
    let axis = a.ndim() - 1;
    let mut take = vec![0; a.size()];
    let mut args = vec![0i64; a.size()];
    for lane in lanes(&a.shape, axis) {
        for (k, p) in order(a, &lane).into_iter().enumerate() {
            take[lane[k]] = lane[p];
            args[lane[k]] = p as i64;
        }
    }
    Ok(if arg { Nd::ints(a.shape.clone(), args) } else { a.take(&take, a.shape.clone()) })
}

/// *a* reversed along the axes for which *flip* holds.
fn flip_axes(a: &Nd, flip: &[bool]) -> Nd {
    let st = nd::strides(&a.shape);
    let idx: Vec<usize> = (0..a.size())
        .map(|i| {
            let mut rest = i;
            let mut src = 0;
            for (d, (s, n)) in st.iter().zip(&a.shape).enumerate() {
                let k = rest / s;
                rest %= s;
                src += if flip[d] { n - 1 - k } else { k } * s;
            }
            src
        })
        .collect();
    a.take(&idx, a.shape.clone())
}

/// `np.cumsum` / `np.cumprod` of the flattened array.
fn cumulate(a: &Nd, prod: bool) -> Nd {
    let d = reduce::sum_dtype(a.dtype);
    let a = a.astype(d).ravel();
    let n = a.size();
    let r = |x: f64| nd::round_f(d, x);
    let data = match &a.data {
        Data::Int(v) => {
            let mut acc = if prod { 1i64 } else { 0 };
            Data::Int(
                v.iter()
                    .map(|x| {
                        acc = nd::wrap(d, if prod { acc.wrapping_mul(*x) } else { acc.wrapping_add(*x) });
                        acc
                    })
                    .collect(),
            )
        }
        Data::Float(v) => {
            let mut out = Vec::with_capacity(n);
            for (i, x) in v.iter().enumerate() {
                let prev = if i == 0 { None } else { Some(out[i - 1]) };
                out.push(match prev {
                    None => *x,
                    Some(p) => r(if prod { p * x } else { p + x }),
                });
            }
            Data::Float(out)
        }
        Data::Complex(v) => {
            let mut out: Vec<C> = Vec::with_capacity(n);
            for (i, x) in v.iter().enumerate() {
                let z = if i == 0 {
                    *x
                } else if prod {
                    out[i - 1] * x
                } else {
                    out[i - 1] + x
                };
                out.push(C::new(r(z.re), r(z.im)));
            }
            Data::Complex(out)
        }
        Data::Bool(_) => unreachable!("a cumulative sum widens bool"),
    };
    Nd::new(d, vec![n], data)
}

/// `NumpyArrayOpsNode`.
#[derive(Default)]
pub struct ArrayOps;
impl Kernel for ArrayOps {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        run(inputs, ctx, false, DType::F64, "Waiting for A", |inputs| {
            let Some(a) = input(inputs, "A")? else { return Ok(None) };
            let op = get_str(inputs, "op", "Sort (axis=-1)");
            Ok(Some(match op.as_str() {
                "Sort (axis=-1)" => Res::array(sort(&a, false)?),
                "Argsort (axis=-1)" => Res::array(sort(&a, true)?),
                "Flip (all axes)" => Res::ufunc(flip_axes(&a, &vec![true; a.ndim()])),
                "Flip Left-Right" => {
                    if a.ndim() < 2 {
                        return Err("Input must be >= 2-d.".into());
                    }
                    let mut f = vec![false; a.ndim()];
                    f[1] = true;
                    Res::array(flip_axes(&a, &f))
                }
                "Flip Up-Down" => {
                    if a.ndim() < 1 {
                        return Err("Input must be >= 1-d.".into());
                    }
                    let mut f = vec![false; a.ndim()];
                    f[0] = true;
                    Res::array(flip_axes(&a, &f))
                }
                "Cumsum" => Res::array(cumulate(&a, false)),
                "Cumprod" => Res::array(cumulate(&a, true)),
                "Bitwise NOT" => Res::ufunc(ufunc::unary(Un::Invert, &a)?),
                "Is NaN" => Res::ufunc(ufunc::classify(&a, "nan")),
                "Is Inf" => Res::ufunc(ufunc::classify(&a, "inf")),
                "Is Finite" => Res::ufunc(ufunc::classify(&a, "finite")),
                "Is Neg Inf" => Res::ufunc(ufunc::signed_inf(&a, false)?),
                "Is Pos Inf" => Res::ufunc(ufunc::signed_inf(&a, true)?),
                other => return Err(unknown(other)),
            }))
        })
    }
}

// --- reductions -------------------------------------------------------------

/// `np.linalg.norm(a, keepdims=True)`: the Frobenius norm of the
/// flattened array (integers as `float64`).
fn norm(a: &Nd) -> Nd {
    let a = if matches!(a.fam(), Fam::Bool | Fam::Int) { a.astype(DType::F64) } else { a.clone() };
    let d = a.dtype.real();
    let r = |x: f64| nd::round_f(d, x);
    let dot = |v: &[f64]| v.iter().fold(0.0, |acc, x| r(acc + r(x * x)));
    let sq = match &a.data {
        Data::Complex(v) => {
            let re: Vec<f64> = v.iter().map(|z| z.re).collect();
            let im: Vec<f64> = v.iter().map(|z| z.im).collect();
            r(dot(&re) + dot(&im))
        }
        _ => dot(&a.to_f64()),
    };
    Nd::new(d, vec![1; a.ndim()], Data::Float(vec![r(sq.sqrt())]))
}

/// `NumpyReductionNode`: every reduction over the whole array, with its
/// dimensions kept.
#[derive(Default)]
pub struct Reduction;
impl Kernel for Reduction {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        run(inputs, ctx, false, DType::F64, "Waiting for A", |inputs| {
            let Some(a) = input(inputs, "A")? else { return Ok(None) };
            let op = get_str(inputs, "op", "Sum");
            let all: Axis = None;
            // A reduction of a 0-d array, kept 0-d, is a NumPy scalar.
            Ok(Some(Res::ufunc(match op.as_str() {
                "Sum" => reduce::sum(&a, all, true, None),
                "Prod" => reduce::prod(&a, all, true),
                "Nan Sum" => reduce::nansum(&a, all, true),
                "Nan Prod" => reduce::nanprod(&a, all, true),
                "Min" => reduce::extreme(&a, all, true, false, false)?,
                "Max" => reduce::extreme(&a, all, true, true, false)?,
                "Nan Min" => reduce::extreme(&a, all, true, false, true)?,
                "Nan Max" => reduce::extreme(&a, all, true, true, true)?,
                "Mean" => reduce::mean(&a, all, true),
                "Nan Mean" => reduce::nanmean(&a, all, true),
                "Std" => reduce::var(&a, all, true, true),
                "Nan Std" => reduce::nanvar(&a, all, true, true),
                "Var" => reduce::var(&a, all, true, false),
                "Nan Var" => reduce::nanvar(&a, all, true, false),
                "Norm (Frobenius)" => norm(&a),
                "Trace" => return Err("trace() got an unexpected keyword argument 'keepdims'".into()),
                "Any" => reduce::any_all(&a, all, true, false),
                "All" => reduce::any_all(&a, all, true, true),
                other => return Err(unknown(other)),
            })))
        })
    }
}

// --- linear algebra ---------------------------------------------------------

/// The sum of products of *x* and *y* at the paired positions, in the
/// family of *d* (NumPy's integer loops; BLAS order for floats is not
/// reproduced bit for bit).
fn dot_sum(x: &Nd, y: &Nd, pairs: impl Iterator<Item = (usize, usize)>) -> Data {
    let r = |v: f64| nd::round_f(x.dtype, v);
    match (&x.data, &y.data) {
        (Data::Bool(a), Data::Bool(b)) => {
            let mut acc = false;
            for (i, j) in pairs {
                acc |= a[i] && b[j];
            }
            Data::Bool(vec![acc])
        }
        (Data::Int(a), Data::Int(b)) => {
            let mut acc = 0i64;
            for (i, j) in pairs {
                acc = acc.wrapping_add(a[i].wrapping_mul(b[j]));
            }
            Data::Int(vec![acc])
        }
        (Data::Float(a), Data::Float(b)) => {
            let mut acc = 0.0;
            for (i, j) in pairs {
                acc = r(acc + r(a[i] * b[j]));
            }
            Data::Float(vec![acc])
        }
        (Data::Complex(a), Data::Complex(b)) => {
            let mut acc = C::new(0.0, 0.0);
            for (i, j) in pairs {
                acc += a[i] * b[j];
            }
            Data::Complex(vec![acc])
        }
        _ => unreachable!("both operands are cast to one dtype"),
    }
}

fn concat_data(parts: Vec<Data>, d: DType) -> Data {
    let mut out = Nd::empty(d).data;
    for p in parts {
        nd::extend(&mut out, p);
    }
    out
}

/// `sum(a[..., i, :] * b[..., :, j])`-style contraction: *a*'s axis *ka*
/// against *b*'s axis *kb*, the free axes of *a* then of *b* (`np.dot`'s and
/// `np.tensordot`'s layout).
fn contract(a: &Nd, b: &Nd, ka: usize, kb: usize) -> Nd {
    let d = result_type(a.dtype, b.dtype);
    let (a, b) = (a.astype(d), b.astype(d));
    let n = a.shape[ka];
    let sa = nd::strides(&a.shape);
    let sb = nd::strides(&b.shape);
    let free_a: Vec<usize> = (0..a.ndim()).filter(|k| *k != ka).collect();
    let free_b: Vec<usize> = (0..b.ndim()).filter(|k| *k != kb).collect();
    let shape_a: Vec<usize> = free_a.iter().map(|k| a.shape[*k]).collect();
    let shape_b: Vec<usize> = free_b.iter().map(|k| b.shape[*k]).collect();
    let offsets = |shape: &[usize], free: &[usize], st: &[usize]| -> Vec<usize> {
        let total: usize = shape.iter().product();
        let fst = nd::strides(shape);
        (0..total)
            .map(|i| {
                let mut rest = i;
                let mut off = 0;
                for (k, s) in fst.iter().enumerate() {
                    off += (rest / s) * st[free[k]];
                    rest %= s;
                }
                off
            })
            .collect()
    };
    let oa = offsets(&shape_a, &free_a, &sa);
    let ob = offsets(&shape_b, &free_b, &sb);
    let mut parts = Vec::with_capacity(oa.len() * ob.len());
    for i in &oa {
        for j in &ob {
            parts.push(dot_sum(&a, &b, (0..n).map(|k| (i + k * sa[ka], j + k * sb[kb]))));
        }
    }
    let mut shape = shape_a;
    shape.extend(shape_b);
    Nd::new(d, shape, concat_data(parts, d))
}

/// `np.dot(a, b)`.
fn dot(a: &Nd, b: &Nd) -> Result<Res, String> {
    if a.ndim() == 0 || b.ndim() == 0 {
        return Ok(Res::ufunc(ufunc::binary(Bin::Mul, a, b)?));
    }
    let ka = a.ndim() - 1;
    let kb = if b.ndim() == 1 { 0 } else { b.ndim() - 2 };
    if a.shape[ka] != b.shape[kb] {
        return Err(format!(
            "shapes {} and {} not aligned: {} (dim {ka}) != {} (dim {kb})",
            shape_repr(&a.shape).replace(' ', ""),
            shape_repr(&b.shape).replace(' ', ""),
            a.shape[ka],
            b.shape[kb]
        ));
    }
    let r = contract(a, b, ka, kb);
    Ok(Res::ufunc(r))
}

/// `np.matmul(a, b)`.
fn matmul(a: &Nd, b: &Nd) -> Result<Res, String> {
    const SIG: &str = "(n?,k),(k,m?)->(n?,m?)";
    for (k, x) in [a, b].iter().enumerate() {
        if x.ndim() == 0 {
            return Err(format!(
                "matmul: Input operand {k} does not have enough dimensions (has 0, gufunc core with signature {SIG} requires 1)"
            ));
        }
    }
    let a2 = if a.ndim() == 1 { a.clone().reshaped(vec![1, a.shape[0]]) } else { a.clone() };
    let b2 = if b.ndim() == 1 { b.clone().reshaped(vec![b.shape[0], 1]) } else { b.clone() };
    let (n, k) = (a2.shape[a2.ndim() - 2], a2.shape[a2.ndim() - 1]);
    let (k2, m) = (b2.shape[b2.ndim() - 2], b2.shape[b2.ndim() - 1]);
    if k != k2 {
        return Err(format!(
            "matmul: Input operand 1 has a mismatch in its core dimension 0, with gufunc signature {SIG} (size {k2} is different from {k})"
        ));
    }
    let batch = broadcast_shapes(&[&a2.shape[..a2.ndim() - 2], &b2.shape[..b2.ndim() - 2]])?;
    let d = result_type(a.dtype, b.dtype);
    let (a2, b2) = (a2.astype(d), b2.astype(d));
    let ia = broadcast_index(&a2.shape[..a2.ndim() - 2], &batch);
    let ib = broadcast_index(&b2.shape[..b2.ndim() - 2], &batch);
    let mut parts = Vec::new();
    for (pa, pb) in ia.iter().zip(&ib) {
        let (oa, ob) = (pa * n * k, pb * k * m);
        for i in 0..n {
            for j in 0..m {
                parts.push(dot_sum(&a2, &b2, (0..k).map(|t| (oa + i * k + t, ob + t * m + j))));
            }
        }
    }
    let mut shape = batch;
    if a.ndim() > 1 {
        shape.push(n);
    }
    if b.ndim() > 1 {
        shape.push(m);
    }
    Ok(Res::ufunc(Nd::new(d, shape, concat_data(parts, d))))
}

/// `np.outer(a, b)`.
fn outer(a: &Nd, b: &Nd) -> Result<Res, String> {
    let (x, y) = (a.ravel(), b.ravel());
    let x = x.clone().reshaped(vec![x.size(), 1]);
    let y = y.clone().reshaped(vec![1, y.size()]);
    Ok(Res::array(ufunc::binary(Bin::Mul, &x, &y)?))
}

/// `np.cross(a, b)` of 2- or 3-vectors along the last axis.
fn cross(a: &Nd, b: &Nd) -> Result<Res, String> {
    let (na, nb) = (a.shape.last().copied().unwrap_or(0), b.shape.last().copied().unwrap_or(0));
    // NumPy 2 takes 3-vectors only.
    if a.ndim() == 0 || b.ndim() == 0 || na != 3 || nb != 3 {
        let dims = |x: &Nd| x.shape.last().copied().unwrap_or(0);
        return Err(format!(
            "Both input arrays must be (arrays of) 3-dimensional vectors, but they are {} and {} dimensional instead.",
            dims(a),
            dims(b)
        ));
    }
    if na == 2 && nb == 2 {
        // NumPy 2 deprecates 2-vectors but still returns the z component.
    }
    let d = result_type(a.dtype, b.dtype);
    let comp = |x: &Nd, c: usize| -> Nd {
        let n = x.shape[x.ndim() - 1];
        let outer: usize = x.shape[..x.ndim() - 1].iter().product();
        if c >= n {
            return Nd::new(x.dtype, x.shape[..x.ndim() - 1].to_vec(), Data::Int(vec![0; outer]));
        }
        let idx: Vec<usize> = (0..outer).map(|o| o * n + c).collect();
        x.take(&idx, x.shape[..x.ndim() - 1].to_vec())
    };
    let (a0, a1, a2) = (comp(a, 0), comp(a, 1), comp(a, 2));
    let (b0, b1, b2) = (comp(b, 0), comp(b, 1), comp(b, 2));
    let mul = |x: &Nd, y: &Nd| ufunc::binary(Bin::Mul, x, y);
    let sub = |x: &Nd, y: &Nd| ufunc::binary(if d == DType::Bool { Bin::BitXor } else { Bin::Sub }, x, y);
    let z = sub(&mul(&a0, &b1)?, &mul(&a1, &b0)?)?;
    if na == 2 && nb == 2 {
        return Ok(Res::ufunc(z.astype(d)));
    }
    let x = sub(&mul(&a1, &b2)?, &mul(&a2, &b1)?)?;
    let y = sub(&mul(&a2, &b0)?, &mul(&a0, &b2)?)?;
    let shape = z.shape.clone();
    let n = z.size();
    let (x, y, z) = (x.astype(d), y.astype(d), z.astype(d));
    let mut idx = Vec::with_capacity(3 * n);
    for i in 0..n {
        idx.extend([i, n + i, 2 * n + i]);
    }
    let all = concat_data(vec![x.data, y.data, z.data], d);
    let stacked = Nd::new(d, vec![3 * n], all);
    let mut shape3 = shape;
    shape3.push(3);
    Ok(Res::array(stacked.take(&idx, shape3)))
}

/// `np.tensordot(a, b, axes=1)`.
fn tensordot(a: &Nd, b: &Nd) -> Result<Res, String> {
    if a.ndim() == 0 || b.ndim() == 0 || a.shape[a.ndim() - 1] != b.shape[0] {
        return Err("shape-mismatch for sum".into());
    }
    Ok(Res::array(contract(a, b, a.ndim() - 1, 0)))
}

/// `NumpyLinalgNode`.
#[derive(Default)]
pub struct Linalg;
impl Kernel for Linalg {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        run(inputs, ctx, false, DType::F64, "Waiting for A and B", |inputs| {
            let (Some(a), Some(b)) = (input(inputs, "A")?, input(inputs, "B")?) else { return Ok(None) };
            let op = get_str(inputs, "op", "Dot Product");
            Ok(Some(match op.as_str() {
                "Dot Product" => dot(&a, &b)?,
                "Matrix Multiply (A @ B)" => matmul(&a, &b)?,
                "Outer Product" => outer(&a, &b)?,
                "Cross Product" => cross(&a, &b)?,
                "Tensordot (axes=1)" => tensordot(&a, &b)?,
                other => return Err(unknown(other)),
            }))
        })
    }
}

pub fn entries() -> Vec<Entry> {
    vec![
        entry::<Arithmetic>("NumpyArithmeticNode"),
        entry::<UnaryMath>("NumpyUnaryMathNode"),
        entry::<Logic>("NumpyLogicNode"),
        entry::<ArrayOps>("NumpyArrayOpsNode"),
        entry::<Reduction>("NumpyReductionNode"),
        entry::<Linalg>("NumpyLinalgNode"),
    ]
}

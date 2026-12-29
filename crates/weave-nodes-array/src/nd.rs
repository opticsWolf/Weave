// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The array the NumPy kernels compute on: a shape, a NumPy dtype and the
//! elements in one of four families (bool, integer, float, complex).
//!
//! An element is held at the family's widest type (`i64`, `f64`,
//! `Complex<f64>`) and kept within its dtype: integers wrap to its width
//! and `float32` values are rounded to `f32` whenever an array is built.
//! Integer and float type resolution is NumPy's: a ufunc runs the first of
//! its loops both operands cast to safely (`np.can_cast(..., "safe")`),
//! which is how NumPy 2 resolves arrays (no Python scalars reach these
//! kernels: V6 passed every operand through `np.asarray`).
//!
//! Known difference: NumPy's `float16` has no `weave-array` dtype; a
//! ufunc whose NumPy loop would be `float16` (an `int8`, `uint8` or bool
//! input to `sin`) runs in `float32` here.

use std::sync::Arc;

use num_complex::Complex64 as C;
use weave_array::array::{Complex32, Complex64};
use weave_array::{Array, DType};
use weave_core::value::Value;

/// The elements, by family.
#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    Bool(Vec<bool>),
    Int(Vec<i64>),
    Float(Vec<f64>),
    Complex(Vec<C>),
}

/// A dtype's family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fam {
    Bool,
    Int,
    Float,
    Complex,
}

pub fn fam(d: DType) -> Fam {
    use DType::*;
    match d {
        Bool => Fam::Bool,
        I8 | I16 | I32 | I64 | U8 | U16 | U32 | U64 => Fam::Int,
        F32 | F64 => Fam::Float,
        C64 | C128 => Fam::Complex,
    }
}

pub fn is_unsigned(d: DType) -> bool {
    matches!(d, DType::U8 | DType::U16 | DType::U32 | DType::U64)
}

pub fn is_int(d: DType) -> bool {
    fam(d) == Fam::Int
}

fn bits(d: DType) -> usize {
    d.size() * 8
}

/// *v* wrapped to integer dtype *d*'s width.
pub fn wrap(d: DType, v: i64) -> i64 {
    match d {
        DType::I8 => v as i8 as i64,
        DType::U8 => v as u8 as i64,
        DType::I16 => v as i16 as i64,
        DType::U16 => v as u16 as i64,
        DType::I32 => v as i32 as i64,
        DType::U32 => v as u32 as i64,
        _ => v,
    }
}

/// *x* as dtype *d* holds it (`float32` rounds).
pub fn round_f(d: DType, x: f64) -> f64 {
    if matches!(d, DType::F32 | DType::C64) { x as f32 as f64 } else { x }
}

/// `np.can_cast(a, b, "safe")`.
pub fn can_cast(a: DType, b: DType) -> bool {
    use DType::*;
    if a == b || a == Bool {
        return true;
    }
    match (fam(a), fam(b)) {
        (Fam::Int, Fam::Int) => match (is_unsigned(a), is_unsigned(b)) {
            (false, false) | (true, true) => bits(b) >= bits(a),
            (true, false) => bits(b) > bits(a),
            (false, true) => false,
        },
        (Fam::Int, Fam::Float) => bits(a) <= 16 || b == F64,
        (Fam::Int, Fam::Complex) => bits(a) <= 16 || b == C128,
        (Fam::Float, Fam::Float) => bits(b) >= bits(a),
        (Fam::Float, Fam::Complex) => a == F32 || b == C128,
        (Fam::Complex, Fam::Complex) => bits(b) >= bits(a),
        _ => false,
    }
}

/// NumPy's loop order (`?bBhHiIlLqQefdgFDG`, without the types Weave has
/// no dtype for).
pub const LOOPS: [DType; 13] = [
    DType::Bool,
    DType::I8,
    DType::U8,
    DType::I16,
    DType::U16,
    DType::I32,
    DType::U32,
    DType::I64,
    DType::U64,
    DType::F32,
    DType::F64,
    DType::C64,
    DType::C128,
];

/// The first loop of *loops* every one of *inputs* casts to safely.
pub fn pick_loop(loops: &[DType], inputs: &[DType]) -> Option<DType> {
    loops.iter().copied().find(|l| inputs.iter().all(|i| can_cast(*i, *l)))
}

/// `np.result_type(a, b)` for arrays.
pub fn result_type(a: DType, b: DType) -> DType {
    pick_loop(&LOOPS, &[a, b]).unwrap_or(DType::C128)
}

/// A plain-English name for a value's type, used in array error messages.
pub fn value_type_name(v: &Value) -> String {
    match v {
        Value::None => "empty value".into(),
        Value::Bool(_) => "true/false value".into(),
        Value::Int(_) | Value::Float(_) => "number".into(),
        Value::Str(_) => "text".into(),
        Value::List(_) => "list".into(),
        Value::Map(_) => "dictionary".into(),
        Value::Bytes(_) => "bytes".into(),
        Value::Array(_) => "array".into(),
        Value::Opaque(o) => o.type_name(),
    }
}

/// Plain-English error when an operation does not support the input dtype(s).
pub fn not_supported(name: &str, dtypes: &[DType]) -> String {
    let list = match dtypes {
        [] => "these input types".to_string(),
        [d] => d.name().to_string(),
        many => many.iter().map(|d| d.name()).collect::<Vec<_>>().join(" and "),
    };
    format!("Operation '{name}' does not support {list}. Convert the input to a supported type.")
}

/// An N-dimensional array.
#[derive(Clone, Debug, PartialEq)]
pub struct Nd {
    pub dtype: DType,
    pub shape: Vec<usize>,
    pub data: Data,
}

impl Nd {
    /// An array of *data* as *dtype* (converted into its family and kept
    /// within its range).
    pub fn new(dtype: DType, shape: Vec<usize>, data: Data) -> Nd {
        let data = convert(data, dtype);
        Nd { dtype, shape, data }
    }

    pub fn floats(shape: Vec<usize>, v: Vec<f64>) -> Nd {
        Nd { dtype: DType::F64, shape, data: Data::Float(v) }
    }

    pub fn ints(shape: Vec<usize>, v: Vec<i64>) -> Nd {
        Nd { dtype: DType::I64, shape, data: Data::Int(v) }
    }

    pub fn bools(shape: Vec<usize>, v: Vec<bool>) -> Nd {
        Nd { dtype: DType::Bool, shape, data: Data::Bool(v) }
    }

    pub fn complex(shape: Vec<usize>, v: Vec<C>) -> Nd {
        Nd { dtype: DType::C128, shape, data: Data::Complex(v) }
    }

    /// `np.array([], dtype)`.
    pub fn empty(dtype: DType) -> Nd {
        Nd::new(dtype, vec![0], Data::Float(Vec::new()))
    }

    pub fn scalar(x: f64) -> Nd {
        Nd::floats(Vec::new(), vec![x])
    }

    pub fn size(&self) -> usize {
        self.shape.iter().product()
    }

    pub fn ndim(&self) -> usize {
        self.shape.len()
    }

    pub fn fam(&self) -> Fam {
        fam(self.dtype)
    }

    /// `"×".join(shape) or "scalar"`, as the V6 status lines show it.
    pub fn shape_str(&self) -> String {
        shape_str(&self.shape)
    }

    /// The shape as Python prints a tuple: `(3,)`, `(2, 3)`, `()`.
    pub fn shape_repr(&self) -> String {
        shape_repr(&self.shape)
    }

    pub fn to_f64(&self) -> Vec<f64> {
        match &self.data {
            Data::Bool(v) => v.iter().map(|b| f64::from(u8::from(*b))).collect(),
            Data::Int(v) => v.iter().map(|i| int_to_f64(self.dtype, *i)).collect(),
            Data::Float(v) => v.clone(),
            Data::Complex(v) => v.iter().map(|z| z.re).collect(),
        }
    }

    pub fn to_c(&self) -> Vec<C> {
        match &self.data {
            Data::Complex(v) => v.clone(),
            _ => self.to_f64().into_iter().map(|x| C::new(x, 0.0)).collect(),
        }
    }

    pub fn to_i64(&self) -> Vec<i64> {
        match &self.data {
            Data::Bool(v) => v.iter().map(|b| i64::from(*b)).collect(),
            Data::Int(v) => v.clone(),
            Data::Float(v) => v.iter().map(|x| f64_to_i64(*x)).collect(),
            Data::Complex(v) => v.iter().map(|z| f64_to_i64(z.re)).collect(),
        }
    }

    pub fn to_bool(&self) -> Vec<bool> {
        match &self.data {
            Data::Bool(v) => v.clone(),
            Data::Int(v) => v.iter().map(|i| *i != 0).collect(),
            Data::Float(v) => v.iter().map(|x| *x != 0.0).collect(),
            Data::Complex(v) => v.iter().map(|z| z.re != 0.0 || z.im != 0.0).collect(),
        }
    }

    /// `arr.astype(dtype)`.
    pub fn astype(&self, dtype: DType) -> Nd {
        if dtype == self.dtype {
            return self.clone();
        }
        Nd::new(dtype, self.shape.clone(), self.data.clone())
    }

    /// The same elements with *shape*.
    pub fn reshaped(mut self, shape: Vec<usize>) -> Nd {
        debug_assert_eq!(shape.iter().product::<usize>(), self.size());
        self.shape = shape;
        self
    }

    /// `arr.ravel()`.
    pub fn ravel(&self) -> Nd {
        self.clone().reshaped(vec![self.size()])
    }

    /// The elements at flat positions *idx*, as an array of *shape*.
    pub fn take(&self, idx: &[usize], shape: Vec<usize>) -> Nd {
        let data = match &self.data {
            Data::Bool(v) => Data::Bool(idx.iter().map(|i| v[*i]).collect()),
            Data::Int(v) => Data::Int(idx.iter().map(|i| v[*i]).collect()),
            Data::Float(v) => Data::Float(idx.iter().map(|i| v[*i]).collect()),
            Data::Complex(v) => Data::Complex(idx.iter().map(|i| v[*i]).collect()),
        };
        Nd { dtype: self.dtype, shape, data }
    }

    /// `np.asarray(value)` of a Weave value.
    pub fn from_value(v: &Value) -> Result<Nd, String> {
        match v {
            Value::Bool(b) => Ok(Nd::bools(Vec::new(), vec![*b])),
            Value::Int(i) => Ok(Nd::ints(Vec::new(), vec![*i])),
            Value::Float(x) => Ok(Nd::scalar(*x)),
            Value::Array(a) => Ok(Nd::from_array(a)),
            Value::List(_) => from_list(v),
            Value::Opaque(_) => match v.as_array() {
                Some(a) => Ok(Nd::from_array(&a)),
                None => Err(format!("Cannot read {} as an array.", value_type_name(v))),
            },
            Value::Str(_) => Err("The input is text, not an array.".into()),
            other => Err(format!("Cannot read {} as an array.", value_type_name(other))),
        }
    }

    /// The elements of a `weave-array` array.
    pub fn from_array(a: &Array) -> Nd {
        let shape = a.shape().to_vec();
        let d = a.dtype();
        if shape.iter().product::<usize>() == 0 {
            // No elements to read (and an empty buffer need not be aligned).
            return Nd::new(d, shape, Data::Float(Vec::new()));
        }
        macro_rules! ints {
            ($t:ty) => {
                Data::Int(a.as_slice::<$t>().unwrap_or(&[]).iter().map(|x| *x as i64).collect())
            };
        }
        let data = match d {
            DType::Bool => Data::Bool(a.as_slice::<bool>().unwrap_or(&[]).to_vec()),
            DType::I8 => ints!(i8),
            DType::I16 => ints!(i16),
            DType::I32 => ints!(i32),
            DType::I64 => ints!(i64),
            DType::U8 => ints!(u8),
            DType::U16 => ints!(u16),
            DType::U32 => ints!(u32),
            DType::U64 => ints!(u64),
            DType::F32 => Data::Float(a.as_slice::<f32>().unwrap_or(&[]).iter().map(|x| *x as f64).collect()),
            DType::F64 => Data::Float(a.as_slice::<f64>().unwrap_or(&[]).to_vec()),
            DType::C64 => Data::Complex(
                a.as_slice::<Complex32>()
                    .unwrap_or(&[])
                    .iter()
                    .map(|z| C::new(z.re as f64, z.im as f64))
                    .collect(),
            ),
            DType::C128 => Data::Complex(
                a.as_slice::<Complex64>().unwrap_or(&[]).iter().map(|z| C::new(z.re, z.im)).collect(),
            ),
        };
        Nd { dtype: d, shape, data }
    }

    /// The array as a `weave-array` array.
    pub fn to_array(&self) -> Array {
        let shape = self.shape.clone();
        macro_rules! mk {
            ($v:expr) => {
                Array::from_vec($v, shape).expect("the elements fill the shape")
            };
        }
        let i = || self.to_i64();
        match self.dtype {
            DType::Bool => mk!(self.to_bool()),
            DType::I8 => mk!(i().into_iter().map(|x| x as i8).collect::<Vec<_>>()),
            DType::I16 => mk!(i().into_iter().map(|x| x as i16).collect::<Vec<_>>()),
            DType::I32 => mk!(i().into_iter().map(|x| x as i32).collect::<Vec<_>>()),
            DType::I64 => mk!(i()),
            DType::U8 => mk!(i().into_iter().map(|x| x as u8).collect::<Vec<_>>()),
            DType::U16 => mk!(i().into_iter().map(|x| x as u16).collect::<Vec<_>>()),
            DType::U32 => mk!(i().into_iter().map(|x| x as u32).collect::<Vec<_>>()),
            DType::U64 => mk!(i().into_iter().map(|x| x as u64).collect::<Vec<_>>()),
            DType::F32 => mk!(self.to_f64().into_iter().map(|x| x as f32).collect::<Vec<_>>()),
            DType::F64 => mk!(self.to_f64()),
            DType::C64 => {
                mk!(self
                    .to_c()
                    .into_iter()
                    .map(|z| Complex32 { re: z.re as f32, im: z.im as f32 })
                    .collect::<Vec<_>>())
            }
            DType::C128 => {
                mk!(self.to_c().into_iter().map(|z| Complex64 { re: z.re, im: z.im }).collect::<Vec<_>>())
            }
        }
    }

    pub fn to_value(&self) -> Value {
        Value::Array(Arc::new(self.to_array()))
    }

    /// `arr.item()` as Python's `str()` prints it (one element).
    pub fn item_str(&self) -> String {
        match &self.data {
            Data::Bool(v) => if v[0] { "True" } else { "False" }.into(),
            Data::Int(v) => v[0].to_string(),
            Data::Float(v) => weave_stdlib::py::float_repr(v[0]),
            Data::Complex(v) => complex_repr(v[0]),
        }
    }
}

/// Python's `repr(complex)`.
pub fn complex_repr(z: C) -> String {
    let part = |x: f64| {
        let s = weave_stdlib::py::float_repr(x);
        s.strip_suffix(".0").map(str::to_string).unwrap_or(s)
    };
    if z.re == 0.0 && z.re.is_sign_positive() {
        return format!("{}j", part(z.im));
    }
    let sign =
        if z.im < 0.0 || (z.im == 0.0 && z.im.is_sign_negative()) || z.im.is_nan() && z.im.is_sign_negative()
        {
            "-"
        } else {
            "+"
        };
    format!("({}{sign}{}j)", part(z.re), part(z.im.abs()))
}

pub fn shape_str(shape: &[usize]) -> String {
    if shape.is_empty() {
        return "scalar".into();
    }
    shape.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("×")
}

pub fn shape_repr(shape: &[usize]) -> String {
    match shape {
        [] => "()".into(),
        [n] => format!("({n},)"),
        many => format!("({})", many.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(", ")),
    }
}

/// A shape as NumPy's broadcast error prints it: `(2,3)`, `(2,)`.
pub fn shape_compact(shape: &[usize]) -> String {
    match shape {
        [n] => format!("({n},)"),
        many => format!("({})", many.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(",")),
    }
}

fn int_to_f64(d: DType, i: i64) -> f64 {
    if d == DType::U64 { i as u64 as f64 } else { i as f64 }
}

/// `2^63` and `2^64` as `f64`: the bounds of `i64`'s and `u64`'s ranges, and
/// the point an x86 conversion saturates at. Written as a shift so they are
/// exactly those powers rather than the shortest decimal that rounds to them.
const I64_LIMIT: f64 = (1u64 << 63) as f64;
const U64_LIMIT: f64 = I64_LIMIT * 2.0;

/// A float cast to an integer as NumPy does on x86 (truncation; NaN and
/// out-of-range values give the minimum).
pub fn f64_to_i64(x: f64) -> i64 {
    if x.is_nan() || !(-I64_LIMIT..I64_LIMIT).contains(&x) { i64::MIN } else { x as i64 }
}

/// A float cast to a 32-bit or narrower integer (as C's conversion on x86:
/// via a 32-bit conversion for the 32-bit types).
fn f64_to_int(d: DType, x: f64) -> i64 {
    match d {
        DType::I32 | DType::I16 | DType::I8 | DType::U8 | DType::U16 => {
            let v = if x.is_nan() || !(-2_147_483_648.0..2_147_483_648.0).contains(&x) {
                i32::MIN
            } else {
                x as i32
            };
            wrap(d, v as i64)
        }
        DType::U32 => wrap(d, f64_to_i64(x)),
        DType::U64 if (I64_LIMIT..U64_LIMIT).contains(&x) => (x as u64) as i64,
        _ => f64_to_i64(x),
    }
}

fn convert(data: Data, d: DType) -> Data {
    match fam(d) {
        Fam::Bool => Data::Bool(match data {
            Data::Bool(v) => v,
            other => Nd { dtype: DType::F64, shape: Vec::new(), data: other }.to_bool(),
        }),
        Fam::Int => Data::Int(match data {
            Data::Bool(v) => v.into_iter().map(i64::from).collect(),
            Data::Int(v) => v.into_iter().map(|i| wrap(d, i)).collect(),
            Data::Float(v) => v.into_iter().map(|x| f64_to_int(d, x)).collect(),
            Data::Complex(v) => v.into_iter().map(|z| f64_to_int(d, z.re)).collect(),
        }),
        Fam::Float => Data::Float(match data {
            Data::Bool(v) => v.into_iter().map(|b| f64::from(u8::from(b))).collect(),
            Data::Int(v) => v.into_iter().map(|i| round_f(d, i as f64)).collect(),
            Data::Float(v) => v.into_iter().map(|x| round_f(d, x)).collect(),
            Data::Complex(v) => v.into_iter().map(|z| round_f(d, z.re)).collect(),
        }),
        Fam::Complex => Data::Complex(match data {
            Data::Complex(v) => v.into_iter().map(|z| C::new(round_f(d, z.re), round_f(d, z.im))).collect(),
            other => {
                let f = convert(other, DType::F64);
                let Data::Float(v) = f else { unreachable!() };
                v.into_iter().map(|x| C::new(round_f(d, x), 0.0)).collect()
            }
        }),
    }
}

/// `np.asarray(list)`: a regular nested list of numbers.
fn from_list(v: &Value) -> Result<Nd, String> {
    fn shape_of(v: &Value, depth: usize, shape: &mut Vec<usize>, ragged: &mut Option<usize>) {
        let items: Vec<Value> = match v {
            Value::List(items) => items.to_vec(),
            Value::Array(a) => {
                let nd = Nd::from_array(a);
                let n = nd.shape.first().copied();
                match n {
                    None => return leaf(depth, shape, ragged),
                    Some(_) => (0..nd.shape[0]).map(|i| sub(&nd, i).to_value()).collect(),
                }
            }
            _ => return leaf(depth, shape, ragged),
        };
        if shape.len() == depth {
            if ragged.is_none() {
                shape.push(items.len());
            }
        } else if shape.len() < depth || shape[depth] != items.len() {
            ragged.get_or_insert(depth);
            return;
        }
        for item in &items {
            shape_of(item, depth + 1, shape, ragged);
        }
    }
    fn leaf(depth: usize, shape: &[usize], ragged: &mut Option<usize>) {
        if shape.len() > depth {
            ragged.get_or_insert(depth);
        }
    }
    let mut shape = Vec::new();
    let mut ragged = None;
    shape_of(v, 0, &mut shape, &mut ragged);
    if let Some(depth) = ragged {
        let detected = &shape[..depth.min(shape.len())];
        return Err(format!(
            "Nested list rows do not have the same shape after dimension {} (shape so far: {}). Make every sub-list the same length.",
            detected.len(),
            shape_repr(detected)
        ));
    }
    let mut leaves = Vec::new();
    flatten(v, &mut leaves)?;
    let dtype = leaves.iter().fold(None::<DType>, |acc, l| {
        let d = l.dtype;
        Some(acc.map_or(d, |a| result_type(a, d)))
    });
    let dtype = dtype.unwrap_or(DType::F64);
    let mut data = Nd::empty(dtype).data;
    for l in &leaves {
        extend(&mut data, l.astype(dtype).data);
    }
    Ok(Nd { dtype, shape, data })
}

/// *src*'s elements appended to *dst* (the same family).
pub fn extend(dst: &mut Data, src: Data) {
    match (dst, src) {
        (Data::Bool(a), Data::Bool(b)) => a.extend(b),
        (Data::Int(a), Data::Int(b)) => a.extend(b),
        (Data::Float(a), Data::Float(b)) => a.extend(b),
        (Data::Complex(a), Data::Complex(b)) => a.extend(b),
        _ => panic!("extend: the families differ"),
    }
}

fn flatten(v: &Value, out: &mut Vec<Nd>) -> Result<(), String> {
    match v {
        Value::List(items) => {
            for item in items.iter() {
                flatten(item, out)?;
            }
            Ok(())
        }
        Value::Array(a) => {
            let nd = Nd::from_array(a);
            for i in 0..nd.size() {
                out.push(nd.take(&[i], Vec::new()));
            }
            Ok(())
        }
        Value::Bool(_) | Value::Int(_) | Value::Float(_) => {
            out.push(Nd::from_value(v)?);
            Ok(())
        }
        Value::Str(s) => Err(format!(
            "Cannot use text '{s}' as a number. Remove text entries or convert them to numbers first."
        )),
        other => Err(format!("Cannot read {} as a number.", value_type_name(other))),
    }
}

/// `a[i]`: the sub-array at position *i* of axis 0.
pub fn sub(a: &Nd, i: usize) -> Nd {
    let inner: usize = a.shape[1..].iter().product();
    let idx: Vec<usize> = (i * inner..(i + 1) * inner).collect();
    a.take(&idx, a.shape[1..].to_vec())
}

/// C-order strides (in elements) of *shape*.
pub fn strides(shape: &[usize]) -> Vec<usize> {
    let mut s = vec![1; shape.len()];
    for d in (0..shape.len().saturating_sub(1)).rev() {
        s[d] = s[d + 1] * shape[d + 1];
    }
    s
}

/// The broadcast shape of *shapes*, or NumPy's error.
pub fn broadcast_shapes(shapes: &[&[usize]]) -> Result<Vec<usize>, String> {
    let n = shapes.iter().map(|s| s.len()).max().unwrap_or(0);
    let mut out = vec![1; n];
    for s in shapes {
        for (k, d) in s.iter().enumerate() {
            let o = &mut out[n - s.len() + k];
            if *o == 1 {
                *o = *d;
            } else if *d != 1 && *d != *o {
                let list: Vec<String> = shapes.iter().map(|s| shape_compact(s)).collect();
                return Err(format!(
                    "Shapes {} cannot be broadcast together. Make trailing dimensions equal or 1.",
                    list.join(" and ")
                ));
            }
        }
    }
    Ok(out)
}

/// For each element of *out* (C order), the flat index of the element of
/// an array of shape *shape* broadcast to it.
pub fn broadcast_index(shape: &[usize], out: &[usize]) -> Vec<usize> {
    let total: usize = out.iter().product();
    let off = out.len() - shape.len();
    let src = strides(shape);
    let mut bstr = vec![0; out.len()];
    for (k, d) in shape.iter().enumerate() {
        bstr[off + k] = if *d == 1 { 0 } else { src[k] };
    }
    let mut idx = Vec::with_capacity(total);
    let mut counter = vec![0usize; out.len()];
    let mut pos = 0usize;
    for _ in 0..total {
        idx.push(pos);
        for d in (0..out.len()).rev() {
            counter[d] += 1;
            pos += bstr[d];
            if counter[d] < out[d] {
                break;
            }
            pos -= bstr[d] * counter[d];
            counter[d] = 0;
        }
    }
    idx
}

/// *a* broadcast to *shape* (a copy).
pub fn broadcast_to(a: &Nd, shape: &[usize]) -> Result<Nd, String> {
    let s = broadcast_shapes(&[&a.shape, shape])?;
    if s != shape {
        return Err(format!(
            "Shape {} cannot be broadcast to {}. Make trailing dimensions equal or 1.",
            shape_compact(&a.shape),
            shape_compact(shape)
        ));
    }
    Ok(a.take(&broadcast_index(&a.shape, shape), shape.to_vec()))
}

/// The positions of the lanes along *axis*: for each lane (in the C
/// order of the other axes), the flat indices of its elements.
pub fn lanes(shape: &[usize], axis: usize) -> Vec<Vec<usize>> {
    let st = strides(shape);
    let n = shape[axis];
    let outer: usize = shape[..axis].iter().product();
    let inner: usize = shape[axis + 1..].iter().product();
    let mut out = Vec::with_capacity(outer * inner);
    for o in 0..outer {
        for i in 0..inner {
            let base = o * n * inner + i;
            out.push((0..n).map(|k| base + k * st[axis]).collect());
        }
    }
    out
}

/// The shape a reduction over *axis* leaves (`None`: every axis).
pub fn reduced_shape(shape: &[usize], axis: Option<usize>, keepdims: bool) -> Vec<usize> {
    match (axis, keepdims) {
        (None, false) => Vec::new(),
        (None, true) => vec![1; shape.len()],
        (Some(a), false) => shape.iter().enumerate().filter(|(k, _)| *k != a).map(|(_, d)| *d).collect(),
        (Some(a), true) => shape.iter().enumerate().map(|(k, d)| if k == a { 1 } else { *d }).collect(),
    }
}

/// `np.concatenate(parts, axis)` (same dtype, matching other axes).
pub fn concatenate(parts: &[Nd], axis: usize) -> Nd {
    let dtype = parts.iter().map(|p| p.dtype).reduce(result_type).unwrap_or(DType::F64);
    let mut shape = parts[0].shape.clone();
    shape[axis] = parts.iter().map(|p| p.shape[axis]).sum();
    let outer: usize = shape[..axis].iter().product();
    let cast: Vec<Nd> = parts.iter().map(|p| p.astype(dtype)).collect();
    let mut data = Nd::empty(dtype).data;
    for o in 0..outer {
        for p in &cast {
            let chunk: usize = p.shape[axis..].iter().product();
            let idx: Vec<usize> = (o * chunk..(o + 1) * chunk).collect();
            extend(&mut data, p.take(&idx, Vec::new()).data);
        }
    }
    Nd { dtype, shape, data }
}

/// `np.moveaxis(a, axis, -1)` (a copy).
pub fn move_axis_last(a: &Nd, axis: usize) -> Nd {
    if axis + 1 == a.ndim() {
        return a.clone();
    }
    let idx: Vec<usize> = lanes(&a.shape, axis).into_iter().flatten().collect();
    let mut shape: Vec<usize> =
        a.shape.iter().enumerate().filter(|(k, _)| *k != axis).map(|(_, d)| *d).collect();
    shape.push(a.shape[axis]);
    a.take(&idx, shape)
}

/// The inverse of [`move_axis_last`]: the last axis of *a* moved to *axis*.
pub fn move_last_to(a: &Nd, axis: usize) -> Nd {
    let nd = a.ndim();
    if axis + 1 == nd {
        return a.clone();
    }
    let mut shape = a.shape[..nd - 1].to_vec();
    shape.insert(axis, a.shape[nd - 1]);
    // Element j of lane l (lanes of the target shape along axis) is a's
    // element l * n + j.
    let n = a.shape[nd - 1];
    let mut idx = vec![0; a.size()];
    for (l, lane) in lanes(&shape, axis).into_iter().enumerate() {
        for (j, pos) in lane.into_iter().enumerate() {
            idx[pos] = l * n + j;
        }
    }
    a.take(&idx, shape)
}

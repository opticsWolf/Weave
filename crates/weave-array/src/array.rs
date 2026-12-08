// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Arrays: N-dimensional, typed, C-contiguous, with Arrow's memory layout
//! (manifest P2, "Values across boundaries").
//!
//! An [`Array`] is a dtype, a shape and one buffer of elements in row-major
//! order, plus an optional validity bitmap over the first axis (Arrow's:
//! bit *i* set means row *i* is valid). The buffer is either owned here
//! (64-byte aligned, as Arrow wants) or *borrowed*: a NumPy array's memory,
//! or an Arrow array imported through the C Data Interface, kept alive by
//! an owner object for as long as any clone of the array exists. Cloning
//! an array is a reference-count bump; nothing is ever copied to share one.
//!
//! How an array is written as Arrow ([`crate::ffi`]):
//!
//! * one dimension: a primitive array (`float64`, `int32`, ...);
//! * more: the canonical `arrow.fixed_shape_tensor` extension over a
//!   fixed-size list, the first axis being the array's length (pyarrow's
//!   `FixedShapeTensorArray.from_numpy_ndarray` reads it as it was);
//! * complex numbers: a trailing axis of two floats, real then imaginary,
//!   and `weave.dtype` in the field metadata. This is NumPy's, C99's and
//!   `num-complex`'s layout, so a complex array crosses without a copy; a
//!   reader that does not know the tag sees a float tensor whose last axis
//!   is (re, im).
//! * booleans are bytes here (NumPy's layout) and bits in Arrow, so they
//!   are the one dtype that is packed or unpacked on the way.

use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::any::Any;
use std::fmt;
use std::sync::Arc;

/// An element type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DType {
    Bool,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    /// Two `f32`, real then imaginary.
    C64,
    /// Two `f64`, real then imaginary.
    C128,
}

impl DType {
    pub const ALL: [DType; 13] = [
        DType::Bool,
        DType::I8,
        DType::I16,
        DType::I32,
        DType::I64,
        DType::U8,
        DType::U16,
        DType::U32,
        DType::U64,
        DType::F32,
        DType::F64,
        DType::C64,
        DType::C128,
    ];

    /// Bytes per element here (a bool is one byte).
    pub fn size(self) -> usize {
        match self {
            DType::Bool | DType::I8 | DType::U8 => 1,
            DType::I16 | DType::U16 => 2,
            DType::I32 | DType::U32 | DType::F32 => 4,
            DType::I64 | DType::U64 | DType::F64 | DType::C64 => 8,
            DType::C128 => 16,
        }
    }

    /// NumPy's name (`"float64"`), which is also how Weave writes it.
    pub fn name(self) -> &'static str {
        match self {
            DType::Bool => "bool",
            DType::I8 => "int8",
            DType::I16 => "int16",
            DType::I32 => "int32",
            DType::I64 => "int64",
            DType::U8 => "uint8",
            DType::U16 => "uint16",
            DType::U32 => "uint32",
            DType::U64 => "uint64",
            DType::F32 => "float32",
            DType::F64 => "float64",
            DType::C64 => "complex64",
            DType::C128 => "complex128",
        }
    }

    pub fn from_name(name: &str) -> Option<DType> {
        DType::ALL.into_iter().find(|d| d.name() == name)
    }

    /// The array-interface type string, little-endian (`"<f8"`, `"|b1"`).
    pub fn typestr(self) -> &'static str {
        match self {
            DType::Bool => "|b1",
            DType::I8 => "|i1",
            DType::I16 => "<i2",
            DType::I32 => "<i4",
            DType::I64 => "<i8",
            DType::U8 => "|u1",
            DType::U16 => "<u2",
            DType::U32 => "<u4",
            DType::U64 => "<u8",
            DType::F32 => "<f4",
            DType::F64 => "<f8",
            DType::C64 => "<c8",
            DType::C128 => "<c16",
        }
    }

    /// The dtype a type string names; `=` and `<` are little-endian on
    /// every platform Weave builds for, `>` is refused.
    pub fn from_typestr(t: &str) -> Option<DType> {
        let (order, rest) = t.split_at(1.min(t.len()));
        if !matches!(order, "<" | "|" | "=") {
            return None;
        }
        Some(match rest {
            "b1" => DType::Bool,
            "i1" => DType::I8,
            "i2" => DType::I16,
            "i4" => DType::I32,
            "i8" => DType::I64,
            "u1" => DType::U8,
            "u2" => DType::U16,
            "u4" => DType::U32,
            "u8" => DType::U64,
            "f4" => DType::F32,
            "f8" => DType::F64,
            "c8" => DType::C64,
            "c16" => DType::C128,
            _ => return None,
        })
    }

    pub fn is_complex(self) -> bool {
        matches!(self, DType::C64 | DType::C128)
    }

    /// The real type of a complex one's parts.
    pub fn real(self) -> DType {
        match self {
            DType::C64 => DType::F32,
            DType::C128 => DType::F64,
            other => other,
        }
    }
}

/// A complex `f64`, as NumPy's `complex128` lays it out.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Complex64 {
    pub re: f64,
    pub im: f64,
}

/// A complex `f32`, as NumPy's `complex64`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Complex32 {
    pub re: f32,
    pub im: f32,
}

/// A Rust type an array can hold.
///
/// # Safety
/// `Self` is plain data of exactly `DTYPE.size()` bytes, valid for every
/// bit pattern (for `bool`, only 0 and 1, which [`Array::as_slice`] checks).
pub unsafe trait Element: Copy + Send + Sync + 'static {
    const DTYPE: DType;
}

macro_rules! element {
    ($($t:ty => $d:ident),+ $(,)?) => {
        $(unsafe impl Element for $t { const DTYPE: DType = DType::$d; })+
    };
}

element!(
    bool => Bool, i8 => I8, i16 => I16, i32 => I32, i64 => I64,
    u8 => U8, u16 => U16, u32 => U32, u64 => U64,
    f32 => F32, f64 => F64, Complex32 => C64, Complex64 => C128,
);

/// Arrow's buffer alignment.
pub const ALIGN: usize = 64;

/// Bytes: owned and aligned, or someone else's kept alive by an owner.
pub struct Buffer {
    ptr: *const u8,
    len: usize,
    owner: Owner,
}

enum Owner {
    /// Allocated here with [`ALIGN`]; `cap` is the allocation's size.
    Rust { cap: usize },
    /// Someone else's memory: dropping the owner releases it.
    Foreign(#[allow(dead_code)] Box<dyn Any + Send + Sync>),
}

// The buffer is immutable once made, and the owner is Send + Sync.
unsafe impl Send for Buffer {}
unsafe impl Sync for Buffer {}

impl Buffer {
    /// *len* zeroed bytes, aligned.
    pub fn zeroed(len: usize) -> Buffer {
        let cap = len.max(1).div_ceil(ALIGN) * ALIGN;
        let layout = Layout::from_size_align(cap, ALIGN).expect("a buffer size");
        let ptr = unsafe { alloc_zeroed(layout) };
        if ptr.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        Buffer { ptr, len, owner: Owner::Rust { cap } }
    }

    /// A copy of *bytes*, aligned.
    pub fn copy_of(bytes: &[u8]) -> Buffer {
        let mut b = Buffer::zeroed(bytes.len());
        b.bytes_mut().copy_from_slice(bytes);
        b
    }

    /// Someone else's *len* bytes at *ptr*, alive while *owner* is.
    ///
    /// # Safety
    /// `ptr` must point to `len` readable bytes that do not change and stay
    /// valid until `owner` is dropped.
    pub unsafe fn foreign(ptr: *const u8, len: usize, owner: Box<dyn Any + Send + Sync>) -> Buffer {
        Buffer { ptr, len, owner: Owner::Foreign(owner) }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn as_ptr(&self) -> *const u8 {
        self.ptr
    }

    pub fn bytes(&self) -> &[u8] {
        if self.len == 0 {
            return &[];
        }
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }

    /// Writable bytes of a buffer made here (only before it is shared).
    fn bytes_mut(&mut self) -> &mut [u8] {
        assert!(matches!(self.owner, Owner::Rust { .. }), "a borrowed buffer is read-only");
        if self.len == 0 {
            return &mut [];
        }
        unsafe { std::slice::from_raw_parts_mut(self.ptr as *mut u8, self.len) }
    }

    pub fn is_borrowed(&self) -> bool {
        matches!(self.owner, Owner::Foreign(_))
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        if let Owner::Rust { cap } = self.owner {
            unsafe { dealloc(self.ptr as *mut u8, Layout::from_size_align_unchecked(cap, ALIGN)) }
        }
    }
}

impl fmt::Debug for Buffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Buffer({} bytes{})", self.len, if self.is_borrowed() { ", borrowed" } else { "" })
    }
}

/// A validity bitmap over the first axis (Arrow's, least significant bit
/// first), starting at bit `offset` of `buffer`.
#[derive(Clone, Debug)]
pub struct Validity {
    pub buffer: Arc<Buffer>,
    pub offset: usize,
    pub null_count: usize,
}

impl Validity {
    pub fn is_valid(&self, i: usize) -> bool {
        let bit = self.offset + i;
        self.buffer.bytes()[bit / 8] >> (bit % 8) & 1 == 1
    }

    /// The bitmap from bit 0, `len` bits long (a copy only if it starts
    /// mid-byte).
    pub fn aligned(&self, len: usize) -> Arc<Buffer> {
        if self.offset == 0 {
            return self.buffer.clone();
        }
        let mut out = Buffer::zeroed(len.div_ceil(8));
        let bytes = out.bytes_mut();
        for i in 0..len {
            if self.is_valid(i) {
                bytes[i / 8] |= 1 << (i % 8);
            }
        }
        Arc::new(out)
    }
}

/// Why an array cannot be made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArrayError(pub String);

impl fmt::Display for ArrayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ArrayError {}

fn err<T>(msg: impl Into<String>) -> Result<T, ArrayError> {
    Err(ArrayError(msg.into()))
}

/// An N-dimensional array.
#[derive(Clone)]
pub struct Array {
    dtype: DType,
    shape: Vec<usize>,
    buffer: Arc<Buffer>,
    /// Where the elements start in the buffer, in bytes.
    start: usize,
    validity: Option<Validity>,
}

impl Array {
    /// The number of elements a shape holds.
    pub fn count(shape: &[usize]) -> usize {
        shape.iter().product()
    }

    /// An array over *buffer*'s bytes from *start*.
    pub fn new(
        dtype: DType,
        shape: Vec<usize>,
        buffer: Arc<Buffer>,
        start: usize,
    ) -> Result<Array, ArrayError> {
        let need = Array::count(&shape)
            .checked_mul(dtype.size())
            .ok_or_else(|| ArrayError(format!("shape {shape:?} is too large")))?;
        if start.checked_add(need).map_or(true, |end| end > buffer.len()) {
            return err(format!(
                "a {} array of shape {shape:?} needs {need} bytes; the buffer has {} from {start}",
                dtype.name(),
                buffer.len().saturating_sub(start)
            ));
        }
        if (buffer.as_ptr() as usize + start) % dtype.real().size().max(1) != 0 {
            return err(format!(
                "{} elements must be aligned to {} bytes",
                dtype.name(),
                dtype.real().size()
            ));
        }
        Ok(Array { dtype, shape, buffer, start, validity: None })
    }

    /// An array of *values* with *shape* (their count must match).
    pub fn from_vec<T: Element>(values: Vec<T>, shape: Vec<usize>) -> Result<Array, ArrayError> {
        if Array::count(&shape) != values.len() {
            return err(format!("{} values do not fill shape {shape:?}", values.len()));
        }
        let bytes = unsafe {
            std::slice::from_raw_parts(values.as_ptr() as *const u8, std::mem::size_of_val(&values[..]))
        };
        Array::new(T::DTYPE, shape, Arc::new(Buffer::copy_of(bytes)), 0)
    }

    /// A one-dimensional array of *values*.
    pub fn vector<T: Element>(values: Vec<T>) -> Array {
        let n = values.len();
        Array::from_vec(values, vec![n]).expect("a vector fills its shape")
    }

    /// Zeros.
    pub fn zeros(dtype: DType, shape: Vec<usize>) -> Array {
        let buffer = Buffer::zeroed(Array::count(&shape) * dtype.size());
        Array::new(dtype, shape, Arc::new(buffer), 0).expect("a zeroed buffer fits")
    }

    /// The same elements with a validity bitmap over the first axis.
    pub fn with_validity(mut self, validity: Option<Validity>) -> Result<Array, ArrayError> {
        if let Some(v) = &validity {
            let rows = self.rows();
            if (v.offset + rows).div_ceil(8) > v.buffer.len() {
                return err(format!("a validity bitmap for {rows} rows from bit {} is too short", v.offset));
            }
        }
        self.validity = validity.filter(|v| v.null_count > 0);
        Ok(self)
    }

    pub fn dtype(&self) -> DType {
        self.dtype
    }

    pub fn shape(&self) -> &[usize] {
        &self.shape
    }

    pub fn ndim(&self) -> usize {
        self.shape.len()
    }

    /// Elements in all.
    pub fn len(&self) -> usize {
        Array::count(&self.shape)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Rows: the length of the first axis (1 for a 0-d array).
    pub fn rows(&self) -> usize {
        self.shape.first().copied().unwrap_or(1)
    }

    pub fn nbytes(&self) -> usize {
        self.len() * self.dtype.size()
    }

    /// The elements' bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.buffer.bytes()[self.start..self.start + self.nbytes()]
    }

    /// The address of the first element (what a view of it points at).
    pub fn data_ptr(&self) -> *const u8 {
        unsafe { self.buffer.as_ptr().add(self.start) }
    }

    pub fn buffer(&self) -> &Arc<Buffer> {
        &self.buffer
    }

    /// Whether the memory is someone else's (NumPy's, an Arrow producer's).
    pub fn is_borrowed(&self) -> bool {
        self.buffer.is_borrowed()
    }

    pub fn validity(&self) -> Option<&Validity> {
        self.validity.as_ref()
    }

    pub fn null_count(&self) -> usize {
        self.validity.as_ref().map_or(0, |v| v.null_count)
    }

    /// Whether row *i* is valid (not null).
    pub fn is_valid(&self, i: usize) -> bool {
        self.validity.as_ref().map_or(true, |v| v.is_valid(i))
    }

    /// The elements as `T`, if `T` is the dtype.
    pub fn as_slice<T: Element>(&self) -> Option<&[T]> {
        if T::DTYPE != self.dtype {
            return None;
        }
        let bytes = self.bytes();
        if self.dtype == DType::Bool && bytes.iter().any(|b| *b > 1) {
            return None;
        }
        Some(unsafe { std::slice::from_raw_parts(bytes.as_ptr() as *const T, self.len()) })
    }

    /// Every element as `f64` (the real part of a complex one), copied.
    pub fn to_f64(&self) -> Vec<f64> {
        let n = self.len();
        let b = self.bytes();
        macro_rules! read {
            ($t:ty) => {{
                let s = unsafe { std::slice::from_raw_parts(b.as_ptr() as *const $t, n) };
                s.iter().map(|x| *x as f64).collect()
            }};
        }
        match self.dtype {
            DType::Bool => b.iter().map(|x| *x as f64).collect(),
            DType::I8 => read!(i8),
            DType::I16 => read!(i16),
            DType::I32 => read!(i32),
            DType::I64 => read!(i64),
            DType::U8 => read!(u8),
            DType::U16 => read!(u16),
            DType::U32 => read!(u32),
            DType::U64 => read!(u64),
            DType::F32 => read!(f32),
            DType::F64 => read!(f64),
            DType::C64 => self.as_slice::<Complex32>().unwrap().iter().map(|c| c.re as f64).collect(),
            DType::C128 => self.as_slice::<Complex64>().unwrap().iter().map(|c| c.re).collect(),
        }
    }

    /// The same elements under another shape with as many of them.
    pub fn reshape(&self, shape: Vec<usize>) -> Result<Array, ArrayError> {
        if Array::count(&shape) != self.len() {
            return err(format!("cannot reshape {:?} to {shape:?}", self.shape));
        }
        if self.validity.is_some() && shape.first() != self.shape.first() {
            return err("an array with nulls keeps its first axis");
        }
        Ok(Array { shape, ..self.clone() })
    }

    /// Element *i* (row-major) as JSON: a number, a bool, `[re, im]`.
    fn element_json(&self, i: usize) -> serde_json::Value {
        use serde_json::Value as J;
        let num = |f: f64| serde_json::Number::from_f64(f).map(J::Number).unwrap_or(J::Null);
        let b = &self.bytes()[i * self.dtype.size()..(i + 1) * self.dtype.size()];
        macro_rules! int {
            ($t:ty) => {
                J::from(<$t>::from_le_bytes(b.try_into().unwrap()))
            };
        }
        match self.dtype {
            DType::Bool => J::Bool(b[0] != 0),
            DType::I8 => int!(i8),
            DType::I16 => int!(i16),
            DType::I32 => int!(i32),
            DType::I64 => int!(i64),
            DType::U8 => int!(u8),
            DType::U16 => int!(u16),
            DType::U32 => int!(u32),
            DType::U64 => int!(u64),
            DType::F32 => num(f32::from_le_bytes(b.try_into().unwrap()) as f64),
            DType::F64 => num(f64::from_le_bytes(b.try_into().unwrap())),
            DType::C64 => J::Array(vec![
                num(f32::from_le_bytes(b[..4].try_into().unwrap()) as f64),
                num(f32::from_le_bytes(b[4..].try_into().unwrap()) as f64),
            ]),
            DType::C128 => J::Array(vec![
                num(f64::from_le_bytes(b[..8].try_into().unwrap())),
                num(f64::from_le_bytes(b[8..].try_into().unwrap())),
            ]),
        }
    }

    /// Nested lists, as NumPy's `tolist()` (complex as `[re, im]`, a null
    /// row as `null`).
    pub fn to_json(&self) -> serde_json::Value {
        fn nest(a: &Array, dims: &[usize], at: &mut usize, top: bool) -> serde_json::Value {
            match dims.split_first() {
                None => {
                    let v = a.element_json(*at);
                    *at += 1;
                    v
                }
                Some((n, rest)) => {
                    let inner: usize = rest.iter().product();
                    serde_json::Value::Array(
                        (0..*n)
                            .map(|row| {
                                if top && !a.is_valid(row) {
                                    *at += inner;
                                    serde_json::Value::Null
                                } else {
                                    nest(a, rest, at, false)
                                }
                            })
                            .collect(),
                    )
                }
            }
        }
        nest(self, &self.shape, &mut 0, true)
    }
}

/// An empty `float64` vector: what a node's output field holds before
/// its kernel sets it.
impl Default for Array {
    fn default() -> Self {
        Array::vector::<f64>(Vec::new())
    }
}

impl PartialEq for Array {
    /// Same dtype, shape, nulls and element bytes (so `NaN == NaN`, as
    /// bytes).
    fn eq(&self, other: &Self) -> bool {
        if self.dtype != other.dtype || self.shape != other.shape || self.null_count() != other.null_count() {
            return false;
        }
        let rows = self.rows();
        if self.null_count() > 0 && (0..rows).any(|r| self.is_valid(r) != other.is_valid(r)) {
            return false;
        }
        self.bytes() == other.bytes()
    }
}

impl fmt::Debug for Array {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Array({} {:?}", self.dtype.name(), self.shape)?;
        if self.null_count() > 0 {
            write!(f, ", {} null", self.null_count())?;
        }
        if self.is_borrowed() {
            write!(f, ", borrowed")?;
        }
        write!(f, ")")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrays_hold_elements_in_row_major_order() {
        let a = Array::from_vec(vec![1.0f64, 2.0, 3.0, 4.0, 5.0, 6.0], vec![2, 3]).unwrap();
        assert_eq!((a.ndim(), a.len(), a.rows(), a.nbytes()), (2, 6, 2, 48));
        assert_eq!(a.as_slice::<f64>().unwrap()[4], 5.0);
        assert!(a.as_slice::<f32>().is_none());
        assert_eq!(a.data_ptr() as usize % ALIGN, 0, "owned buffers are aligned for Arrow");
        assert_eq!(a.to_json(), serde_json::json!([[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]));
        let c = Array::vector(vec![Complex64 { re: 1.0, im: -2.0 }]);
        assert_eq!(c.to_json(), serde_json::json!([[1.0, -2.0]]));
        assert_eq!(c.to_f64(), [1.0]);
        assert!(Array::from_vec(vec![1i32, 2], vec![3]).is_err());
        assert_eq!(a.reshape(vec![3, 2]).unwrap().shape(), [3, 2]);
        assert_eq!(a.clone(), a);
        assert_ne!(a.reshape(vec![6]).unwrap(), a);
    }

    #[test]
    fn dtype_names_round_trip() {
        for d in DType::ALL {
            assert_eq!(DType::from_name(d.name()), Some(d));
            assert_eq!(DType::from_typestr(d.typestr()), Some(d));
        }
        assert_eq!(DType::from_typestr(">f8"), None, "big-endian is refused");
        assert_eq!(DType::from_typestr("=i4"), Some(DType::I32));
    }
}

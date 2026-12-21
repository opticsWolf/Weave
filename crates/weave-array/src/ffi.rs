// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Arrow C Data Interface for [`Array`]: export without a copy, import
//! without a copy (manifest P2).
//!
//! The two structs are Arrow's, field for field
//! (<https://arrow.apache.org/docs/format/CDataInterface.html>); any Arrow
//! implementation (pyarrow, arrow-rs, a C++ kernel) reads and writes them.
//! An exported array keeps its [`Array`] alive in the struct's private data
//! until the consumer calls `release`; an imported one is kept alive by an
//! owner that calls the producer's `release` when the last clone drops.
//!
//! See [`crate::array`] for which Arrow type each array is written as.

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr;
use std::sync::Arc;

use crate::array::{Array, ArrayError, Buffer, DType, Validity};

/// `ArrowSchema`.
#[repr(C)]
#[derive(Debug)]
pub struct FfiSchema {
    pub format: *const c_char,
    pub name: *const c_char,
    pub metadata: *const c_char,
    pub flags: i64,
    pub n_children: i64,
    pub children: *mut *mut FfiSchema,
    pub dictionary: *mut FfiSchema,
    pub release: Option<unsafe extern "C" fn(*mut FfiSchema)>,
    pub private_data: *mut c_void,
}

/// `ArrowArray`.
#[repr(C)]
#[derive(Debug)]
pub struct FfiArray {
    pub length: i64,
    pub null_count: i64,
    pub offset: i64,
    pub n_buffers: i64,
    pub n_children: i64,
    pub buffers: *mut *const c_void,
    pub children: *mut *mut FfiArray,
    pub dictionary: *mut FfiArray,
    pub release: Option<unsafe extern "C" fn(*mut FfiArray)>,
    pub private_data: *mut c_void,
}

/// `ARROW_FLAG_NULLABLE`.
pub const FLAG_NULLABLE: i64 = 2;

/// The extension Arrow names for N-dimensional arrays.
pub const TENSOR: &str = "arrow.fixed_shape_tensor";

/// The field metadata key a complex array carries (`"complex128"`).
pub const WEAVE_DTYPE: &str = "weave.dtype";

/// The field metadata key a 0-d array carries (`"[]"`).
pub const WEAVE_SHAPE: &str = "weave.shape";

impl FfiSchema {
    /// A released, empty schema: what a consumer passes to be filled.
    pub fn empty() -> FfiSchema {
        FfiSchema {
            format: ptr::null(),
            name: ptr::null(),
            metadata: ptr::null(),
            flags: 0,
            n_children: 0,
            children: ptr::null_mut(),
            dictionary: ptr::null_mut(),
            release: None,
            private_data: ptr::null_mut(),
        }
    }
}

impl FfiArray {
    pub fn empty() -> FfiArray {
        FfiArray {
            length: 0,
            null_count: 0,
            offset: 0,
            n_buffers: 0,
            n_children: 0,
            buffers: ptr::null_mut(),
            children: ptr::null_mut(),
            dictionary: ptr::null_mut(),
            release: None,
            private_data: ptr::null_mut(),
        }
    }
}

impl Drop for FfiSchema {
    fn drop(&mut self) {
        if let Some(release) = self.release {
            unsafe { release(self) }
        }
    }
}

impl Drop for FfiArray {
    fn drop(&mut self) {
        if let Some(release) = self.release {
            unsafe { release(self) }
        }
    }
}

// -- metadata ---------------------------------------------------------------

/// Arrow's metadata encoding: an `i32` pair count, then each key and value
/// as an `i32` length and its bytes (native-endian).
pub fn encode_metadata(pairs: &[(&str, String)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(pairs.len() as i32).to_ne_bytes());
    for (k, v) in pairs {
        out.extend_from_slice(&(k.len() as i32).to_ne_bytes());
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(&(v.len() as i32).to_ne_bytes());
        out.extend_from_slice(v.as_bytes());
    }
    out
}

/// Read metadata at *p* (null: none).
///
/// # Safety
/// `p` is null or points to metadata in Arrow's encoding.
pub unsafe fn decode_metadata(p: *const c_char) -> Vec<(String, String)> {
    unsafe {
        if p.is_null() {
            return Vec::new();
        }
        let mut at = p as *const u8;
        let read_i32 = |at: &mut *const u8| {
            let mut b = [0u8; 4];
            ptr::copy_nonoverlapping(*at, b.as_mut_ptr(), 4);
            *at = at.add(4);
            i32::from_ne_bytes(b).max(0) as usize
        };
        let read_str = |at: &mut *const u8| {
            let n = read_i32(at);
            let s = String::from_utf8_lossy(std::slice::from_raw_parts(*at, n)).into_owned();
            *at = at.add(n);
            s
        };
        let n = read_i32(&mut at);
        (0..n).map(|_| (read_str(&mut at), read_str(&mut at))).collect()
    }
}

// -- export -----------------------------------------------------------------

fn primitive_format(d: DType) -> &'static str {
    match d {
        DType::Bool => "b",
        DType::I8 => "c",
        DType::I16 => "s",
        DType::I32 => "i",
        DType::I64 => "l",
        DType::U8 => "C",
        DType::U16 => "S",
        DType::U32 => "I",
        DType::U64 => "L",
        DType::F32 => "f",
        DType::F64 => "g",
        DType::C64 | DType::C128 => unreachable!("complex is written as its parts"),
    }
}

fn format_dtype(f: &str) -> Option<DType> {
    Some(match f {
        "b" => DType::Bool,
        "c" => DType::I8,
        "s" => DType::I16,
        "i" => DType::I32,
        "l" => DType::I64,
        "C" => DType::U8,
        "S" => DType::U16,
        "I" => DType::U32,
        "L" => DType::U64,
        "f" => DType::F32,
        "g" => DType::F64,
        _ => return None,
    })
}

struct SchemaPrivate {
    _format: CString,
    _name: CString,
    _metadata: Option<Vec<u8>>,
    children: Vec<*mut FfiSchema>,
}

/// The release trampoline both Arrow structs share: free the private data (which
/// owns the format strings, buffers and children), then clear the release hook
/// so a second release is a no-op. The children are released through their own
/// `Drop`, which runs the trampoline of their kind.
macro_rules! release_private {
    ($name:ident, $ffi:ty, $private:ty) => {
        unsafe extern "C" fn $name(ptr: *mut $ffi) {
            unsafe {
                if ptr.is_null() || (*ptr).release.is_none() {
                    return;
                }
                let private = Box::from_raw((*ptr).private_data as *mut $private);
                for child in &private.children {
                    drop(Box::from_raw(*child)); // its Drop releases it
                }
                drop(private);
                (*ptr).release = None;
            }
        }
    };
}

release_private!(release_schema, FfiSchema, SchemaPrivate);

fn schema(
    format: &str,
    name: &str,
    metadata: Option<Vec<u8>>,
    flags: i64,
    children: Vec<FfiSchema>,
) -> FfiSchema {
    let format = CString::new(format).unwrap();
    let name = CString::new(name).unwrap();
    let mut children: Vec<*mut FfiSchema> =
        children.into_iter().map(|c| Box::into_raw(Box::new(c))).collect();
    let mut s = FfiSchema::empty();
    s.format = format.as_ptr();
    s.name = name.as_ptr();
    s.metadata = metadata.as_ref().map_or(ptr::null(), |m| m.as_ptr() as *const c_char);
    s.flags = flags;
    s.n_children = children.len() as i64;
    s.children = if children.is_empty() { ptr::null_mut() } else { children.as_mut_ptr() };
    let private = Box::new(SchemaPrivate { _format: format, _name: name, _metadata: metadata, children });
    // The children vector's heap block stays where it is when the Vec moves.
    s.private_data = Box::into_raw(private) as *mut c_void;
    s.release = Some(release_schema);
    s
}

struct ArrayPrivate {
    _array: Array,
    _owned: Vec<Arc<Buffer>>,
    buffers: Vec<*const c_void>,
    children: Vec<*mut FfiArray>,
}

release_private!(release_array, FfiArray, ArrayPrivate);

fn ffi_array(
    keep: &Array,
    length: usize,
    null_count: usize,
    buffers: Vec<*const c_void>,
    owned: Vec<Arc<Buffer>>,
    children: Vec<FfiArray>,
) -> FfiArray {
    let mut children: Vec<*mut FfiArray> = children.into_iter().map(|c| Box::into_raw(Box::new(c))).collect();
    let mut private =
        Box::new(ArrayPrivate { _array: keep.clone(), _owned: owned, buffers, children: Vec::new() });
    let mut a = FfiArray::empty();
    a.length = length as i64;
    a.null_count = null_count as i64;
    a.n_buffers = private.buffers.len() as i64;
    a.buffers = private.buffers.as_mut_ptr();
    a.n_children = children.len() as i64;
    a.children = if children.is_empty() { ptr::null_mut() } else { children.as_mut_ptr() };
    private.children = std::mem::take(&mut children);
    a.private_data = Box::into_raw(private) as *mut c_void;
    a.release = Some(release_array);
    a
}

/// The data buffer of a flat run of *dtype* elements of *array* (bools
/// bit-packed into a new buffer, everything else the array's own memory).
fn data_buffer(array: &Array, dtype: DType) -> (*const c_void, Option<Arc<Buffer>>) {
    if dtype == DType::Bool {
        let bytes = array.bytes();
        let mut packed = vec![0u8; bytes.len().div_ceil(8)];
        for (i, b) in bytes.iter().enumerate() {
            if *b != 0 {
                packed[i / 8] |= 1 << (i % 8);
            }
        }
        let buf = Arc::new(Buffer::copy_of(&packed));
        (buf.as_ptr() as *const c_void, Some(buf))
    } else {
        (array.data_ptr() as *const c_void, None)
    }
}

/// Export *array* as a schema and an array (no copy but for booleans).
pub fn export(array: &Array) -> (FfiSchema, FfiArray) {
    let dtype = array.dtype();
    // A complex array is written as its parts on a trailing axis of two.
    let (elem, mut dims) = if dtype.is_complex() {
        let mut d = array.shape().to_vec();
        d.push(2);
        (dtype.real(), d)
    } else {
        (dtype, array.shape().to_vec())
    };
    let zero_d = dims.is_empty();
    if zero_d {
        dims.push(1);
    }
    let mut meta: Vec<(&str, String)> = Vec::new();
    if dtype.is_complex() {
        meta.push((WEAVE_DTYPE, dtype.name().to_string()));
    }
    if zero_d {
        meta.push((WEAVE_SHAPE, "[]".to_string()));
    }
    let rows = dims[0];
    let (validity_ptr, validity_owned) = match array.validity() {
        Some(v) => {
            let b = v.aligned(rows);
            (b.as_ptr() as *const c_void, Some(b))
        }
        None => (ptr::null(), None),
    };
    let nulls = array.null_count();
    let flags = FLAG_NULLABLE;
    let (data, packed) = data_buffer(array, elem);
    if dims.len() == 1 {
        let metadata = (!meta.is_empty()).then(|| encode_metadata(&meta));
        let s = schema(primitive_format(elem), "", metadata, flags, Vec::new());
        let owned: Vec<Arc<Buffer>> = validity_owned.into_iter().chain(packed).collect();
        let a = ffi_array(array, rows, nulls, vec![validity_ptr, data], owned, Vec::new());
        return (s, a);
    }
    let inner: Vec<usize> = dims[1..].to_vec();
    let per_row: usize = inner.iter().product();
    let tensor_meta = format!("{{\"shape\":{}}}", serde_json::to_string(&inner).unwrap());
    meta.insert(0, ("ARROW:extension:name", TENSOR.to_string()));
    meta.insert(1, ("ARROW:extension:metadata", tensor_meta));
    let child_schema = schema(primitive_format(elem), "item", None, 0, Vec::new());
    let s = schema(&format!("+w:{per_row}"), "", Some(encode_metadata(&meta)), flags, vec![child_schema]);
    // A consumer may move the child out and release it on its own, so the
    // child owns its data (the packed bits of a bool tensor).
    let child = ffi_array(
        array,
        rows * per_row,
        0,
        vec![ptr::null(), data],
        packed.into_iter().collect(),
        Vec::new(),
    );
    let a =
        ffi_array(array, rows, nulls, vec![validity_ptr], validity_owned.into_iter().collect(), vec![child]);
    (s, a)
}

// -- import -----------------------------------------------------------------

/// Keeps an imported array's memory alive; releases it when dropped.
struct Imported(*mut FfiArray);

unsafe impl Send for Imported {}
unsafe impl Sync for Imported {}

impl Drop for Imported {
    fn drop(&mut self) {
        // The producer's release frees what it made; then the box.
        unsafe { drop(Box::from_raw(self.0)) }
    }
}

unsafe fn cstr(p: *const c_char) -> String {
    unsafe { if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() } }
}

unsafe fn buffer_ptr(a: &FfiArray, i: usize) -> *const u8 {
    unsafe {
        if i as i64 >= a.n_buffers || a.buffers.is_null() {
            return ptr::null();
        }
        *a.buffers.add(i) as *const u8
    }
}

fn ierr<T>(msg: impl Into<String>) -> Result<T, ArrayError> {
    Err(ArrayError(msg.into()))
}

/// Import an array the producer exported, taking ownership of it (*array*
/// is left released). *schema* is only read.
///
/// # Safety
/// `array` and `schema` are a valid C Data Interface pair from one
/// producer.
pub unsafe fn import(array: FfiArray, schema: &FfiSchema) -> Result<Array, ArrayError> {
    unsafe {
        let mut array = array;
        let owner =
            Arc::new(Imported(Box::into_raw(Box::new(std::mem::replace(&mut array, FfiArray::empty())))));
        let a: &FfiArray = &*owner.0;
        let format = cstr(schema.format);
        let meta = decode_metadata(schema.metadata);
        let get = |k: &str| meta.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone());
        let complex = get(WEAVE_DTYPE).and_then(|n| DType::from_name(&n)).filter(|d| d.is_complex());
        let zero_d = get(WEAVE_SHAPE).as_deref() == Some("[]");
        let rows = a.length.max(0) as usize;
        let offset = a.offset.max(0) as usize;
        let validity = {
            let p = buffer_ptr(a, 0);
            if a.null_count != 0 && !p.is_null() {
                let bytes = (offset + rows).div_ceil(8);
                let keep = owner.clone();
                let buf = Arc::new(Buffer::foreign(p, bytes, Box::new(keep)));
                let mut v = Validity { buffer: buf, offset, null_count: 0 };
                let nulls = if a.null_count > 0 {
                    a.null_count as usize
                } else {
                    (0..rows).filter(|i| !v.is_valid(*i)).count()
                };
                v.null_count = nulls;
                Some(v)
            } else {
                None
            }
        };

        let (elem, mut shape, data_array, elem_offset) = if let Some(d) = format_dtype(&format) {
            (d, vec![rows], a, offset)
        } else if let Some(n) = format.strip_prefix("+w:") {
            let per_row: usize = n.parse().map_err(|_| ArrayError(format!("format {format:?}")))?;
            if a.n_children != 1 || schema.n_children != 1 {
                return ierr("a fixed-size list has one child");
            }
            let child: &FfiArray = &**a.children;
            let child_schema: &FfiSchema = &**schema.children;
            let child_format = cstr(child_schema.format);
            let elem = format_dtype(&child_format).ok_or_else(|| {
                ArrayError(format!("a list of {child_format:?} is not an array Weave reads"))
            })?;
            if child.null_count != 0 && !buffer_ptr(child, 0).is_null() {
                return ierr("nulls inside a tensor's elements are not an array Weave reads");
            }
            let inner: Vec<usize> = match get("ARROW:extension:name").as_deref() {
                Some(TENSOR) => {
                    let m: serde_json::Value =
                        serde_json::from_str(&get("ARROW:extension:metadata").unwrap_or_default())
                            .map_err(|e| ArrayError(format!("tensor metadata: {e}")))?;
                    // pyarrow writes the identity ([0, 1, ...]); any other
                    // order is a strided view, not C-contiguous.
                    if let Some(p) = m.get("permutation").filter(|p| !p.is_null()) {
                        let p: Vec<usize> = serde_json::from_value(p.clone())
                            .map_err(|e| ArrayError(format!("tensor permutation: {e}")))?;
                        if p.iter().enumerate().any(|(i, x)| i != *x) {
                            return ierr(format!("a tensor permuted {p:?} is not C-contiguous"));
                        }
                    }
                    serde_json::from_value(m["shape"].clone())
                        .map_err(|e| ArrayError(format!("tensor shape: {e}")))?
                }
                _ => vec![per_row],
            };
            if inner.iter().product::<usize>() != per_row {
                return ierr(format!("tensor shape {inner:?} does not hold {per_row} elements"));
            }
            let mut shape = vec![rows];
            shape.extend(inner);
            (elem, shape, child, offset * per_row + child.offset.max(0) as usize)
        } else {
            return ierr(format!("Arrow format {format:?} is not an array Weave reads"));
        };

        let count: usize = shape.iter().product();
        let data = buffer_ptr(data_array, 1);
        let buffer = if elem == DType::Bool {
            // Bits to bytes: the one copy.
            let mut bytes = vec![0u8; count];
            if count > 0 {
                if data.is_null() {
                    return ierr("an array without its data buffer");
                }
                for (i, b) in bytes.iter_mut().enumerate() {
                    let bit = elem_offset + i;
                    *b = (*data.add(bit / 8) >> (bit % 8)) & 1;
                }
            }
            Arc::new(Buffer::copy_of(&bytes))
        } else if count == 0 {
            Arc::new(Buffer::zeroed(0))
        } else {
            if data.is_null() {
                return ierr("an array without its data buffer");
            }
            let start = data.add(elem_offset * elem.size());
            Arc::new(Buffer::foreign(start, count * elem.size(), Box::new(owner.clone())))
        };

        let mut dtype = elem;
        if let Some(c) = complex {
            if shape.last() != Some(&2) || c.real() != elem {
                return ierr(format!("a {} array's last axis is (re, im) of {}", c.name(), c.real().name()));
            }
            shape.pop();
            dtype = c;
        }
        if zero_d && shape == [1] {
            shape.clear();
        }
        Array::new(dtype, shape, buffer, 0)?.with_validity(validity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::array::Complex64;

    fn round(a: &Array) -> Array {
        let (s, x) = export(a);
        unsafe { import(x, &s) }.unwrap()
    }

    #[test]
    fn arrays_round_trip_without_a_copy() {
        let a = Array::from_vec((0..24).map(|i| i as f64).collect(), vec![2, 3, 4]).unwrap();
        let b = round(&a);
        assert_eq!(b, a);
        assert_eq!(b.data_ptr(), a.data_ptr(), "the consumer reads the producer's memory");
        assert!(b.is_borrowed());
        let v = Array::vector(vec![1i32, -2, 3]);
        assert_eq!(round(&v), v);
        let c =
            Array::from_vec(vec![Complex64 { re: 1.0, im: 2.0 }, Complex64 { re: -3.0, im: 0.5 }], vec![2])
                .unwrap();
        let back = round(&c);
        assert_eq!(back, c);
        assert_eq!(back.data_ptr(), c.data_ptr());
        let flags = Array::vector(vec![true, false, true, true, false, false, true, false, true]);
        assert_eq!(round(&flags), flags, "booleans pack and unpack");
        let scalar = Array::from_vec(vec![7u16], vec![]).unwrap();
        assert_eq!(round(&scalar).shape(), [] as [usize; 0]);
        assert_eq!(round(&Array::zeros(DType::F32, vec![0, 3])).shape(), [0, 3]);
    }

    #[test]
    fn nulls_travel_with_the_rows() {
        let bits = Arc::new(Buffer::copy_of(&[0b0000_0101]));
        let a = Array::vector(vec![1.0f64, 2.0, 3.0])
            .with_validity(Some(Validity { buffer: bits, offset: 0, null_count: 1 }))
            .unwrap();
        let b = round(&a);
        assert_eq!(b.null_count(), 1);
        assert!(b.is_valid(0) && !b.is_valid(1) && b.is_valid(2));
        assert_eq!(b.to_json(), serde_json::json!([1.0, null, 3.0]));
    }

    #[test]
    fn the_schema_is_the_canonical_tensor() {
        let a = Array::zeros(DType::F32, vec![5, 2, 3]);
        let (s, x) = export(&a);
        unsafe {
            assert_eq!(cstr(s.format), "+w:6");
            assert_eq!(cstr((**s.children).format), "f");
            let meta = decode_metadata(s.metadata);
            assert_eq!(meta[0], ("ARROW:extension:name".into(), TENSOR.into()));
            assert_eq!(meta[1], ("ARROW:extension:metadata".into(), "{\"shape\":[2,3]}".into()));
        }
        assert_eq!((x.length, x.n_buffers, x.n_children), (5, 1, 1));
        drop((s, x)); // released without a consumer
        let still = a.clone();
        assert_eq!(still.len(), 30);
    }
}

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The C ABI of `weave_node.h` (weave-node 1.1), field for field.
//!
//! Both sides link this module: a library built with the SDK exports the
//! header's functions through `weave_node::library`, and Weave's library
//! provider calls them with these same structs. Only C types cross: byte
//! spans, numbers, and the Arrow C Data Interface structs of
//! [`weave_array::ffi`], so an array crosses without a copy and two builds by
//! different compilers agree.
//!
//! Every `#[repr(C)]` type here is bound to the header by `weave-contracts`'
//! `tests/sdk_headers.rs`: a renamed field, a moved field or a changed size
//! fails that test, so this module cannot drift from the contract.

use std::ffi::c_void;

use weave_array::ffi::{self, FfiArray, FfiSchema};

use crate::value::Value;

/// `WEAVE_NODE_REVISION` in `weave_node.h`: the revision a library exports
/// from `weave_node_revision` and the host checks before it binds one.
pub use crate::REVISION;

pub const WEAVE_NONE: u32 = 0;
pub const WEAVE_BOOL: u32 = 1;
pub const WEAVE_INT: u32 = 2;
pub const WEAVE_FLOAT: u32 = 3;
pub const WEAVE_TEXT: u32 = 4;
pub const WEAVE_JSON: u32 = 5;
pub const WEAVE_ARRAY: u32 = 6;

/// UTF-8 text or bytes with a length (`WeaveBytes`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct WeaveBytes {
    pub ptr: *const u8,
    pub len: usize,
}

impl WeaveBytes {
    pub const EMPTY: WeaveBytes = WeaveBytes { ptr: std::ptr::null(), len: 0 };

    pub fn of(bytes: &[u8]) -> WeaveBytes {
        WeaveBytes { ptr: bytes.as_ptr(), len: bytes.len() }
    }

    /// # Safety
    /// `ptr` must point to `len` readable bytes for the returned lifetime.
    pub unsafe fn bytes<'a>(self) -> &'a [u8] {
        unsafe {
            if self.ptr.is_null() || self.len == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(self.ptr, self.len)
            }
        }
    }

    /// # Safety
    /// As [`WeaveBytes::bytes`].
    pub unsafe fn text(self) -> Result<String, String> {
        unsafe { String::from_utf8(self.bytes().to_vec()).map_err(|e| format!("not UTF-8: {e}")) }
    }
}

/// `WeaveValue`. Dropping one releases an array it still holds.
#[repr(C)]
pub struct WeaveValue {
    pub tag: u32,
    pub integer: i64,
    pub number: f64,
    pub text: WeaveBytes,
    pub schema: FfiSchema,
    pub array: FfiArray,
}

impl WeaveValue {
    fn scalar(tag: u32, integer: i64, number: f64, text: WeaveBytes) -> WeaveValue {
        WeaveValue { tag, integer, number, text, schema: FfiSchema::empty(), array: FfiArray::empty() }
    }
}

/// `WeaveNamed`.
#[repr(C)]
pub struct WeaveNamed {
    pub name: WeaveBytes,
    pub value: WeaveValue,
}

/// `WeaveHost`: callbacks into the host for one call.
#[repr(C)]
pub struct WeaveHost {
    pub ctx: *mut c_void,
    pub status: Option<unsafe extern "C" fn(*mut c_void, WeaveBytes)>,
    pub progress: Option<unsafe extern "C" fn(*mut c_void, f32)>,
    pub cancelled: Option<unsafe extern "C" fn(*mut c_void) -> bool>,
    pub set_state: Option<unsafe extern "C" fn(*mut c_void, WeaveBytes)>,
}

/// `WeaveHost13`: extended 1.3 callbacks into the host for one call.
#[repr(C)]
pub struct WeaveHost13 {
    pub base: WeaveHost,
    pub display: Option<unsafe extern "C" fn(*mut c_void, WeaveBytes, *mut WeaveValue)>,
    pub progress_labeled: Option<unsafe extern "C" fn(*mut c_void, f32, WeaveBytes)>,
    pub stream: Option<unsafe extern "C" fn(*mut c_void, WeaveBytes, *mut WeaveValue)>,
    pub pulse: Option<unsafe extern "C" fn(*mut c_void, WeaveBytes)>,
}

/// `WeaveResult`: owned by the side that filled it until
/// `weave_node_release`.
#[repr(C)]
pub struct WeaveResult {
    pub ok: i32,
    pub outputs: *mut WeaveNamed,
    pub count: usize,
    pub text: WeaveBytes,
    pub owner: *mut c_void,
}

impl WeaveResult {
    pub fn empty() -> WeaveResult {
        WeaveResult {
            ok: 0,
            outputs: std::ptr::null_mut(),
            count: 0,
            text: WeaveBytes::EMPTY,
            owner: std::ptr::null_mut(),
        }
    }
}

/// Owns what a list of [`WeaveNamed`] points into: the names, the texts,
/// and the structs themselves.
#[derive(Default)]
pub struct Packed {
    texts: Vec<Box<[u8]>>,
    pub items: Vec<WeaveNamed>,
}

impl Packed {
    fn keep(&mut self, bytes: &[u8]) -> WeaveBytes {
        let b: Box<[u8]> = bytes.into();
        let span = WeaveBytes::of(&b);
        self.texts.push(b);
        span
    }

    /// Append *value* under *name*; an array is exported without a copy.
    pub fn push(&mut self, name: &str, value: &Value) -> Result<(), String> {
        let name = self.keep(name.as_bytes());
        let value = self.build_value(value);
        self.items.push(WeaveNamed { name, value });
        Ok(())
    }

    pub fn build_value(&mut self, value: &Value) -> WeaveValue {
        match value {
            Value::None => WeaveValue::scalar(WEAVE_NONE, 0, 0.0, WeaveBytes::EMPTY),
            Value::Bool(b) => WeaveValue::scalar(WEAVE_BOOL, *b as i64, 0.0, WeaveBytes::EMPTY),
            Value::Int(i) => WeaveValue::scalar(WEAVE_INT, *i, 0.0, WeaveBytes::EMPTY),
            Value::Float(f) => WeaveValue::scalar(WEAVE_FLOAT, 0, *f, WeaveBytes::EMPTY),
            Value::Text(s) => {
                let t = self.keep(s.as_bytes());
                WeaveValue::scalar(WEAVE_TEXT, 0, 0.0, t)
            }
            Value::Json(j) => {
                let t = self.keep(j.to_string().as_bytes());
                WeaveValue::scalar(WEAVE_JSON, 0, 0.0, t)
            }
            Value::Array(a) => {
                let (schema, array) = ffi::export(a);
                WeaveValue {
                    tag: WEAVE_ARRAY,
                    integer: 0,
                    number: 0.0,
                    text: WeaveBytes::EMPTY,
                    schema,
                    array,
                }
            }
        }
    }
}

/// Convert a [`Value`] into a temporary [`WeaveValue`] (backed by `buf` for text/JSON).
/// If `Value::Array`, the caller's callback must move the Arrow struct out or release it.
pub fn with_weave_value<R>(value: &Value, f: impl FnOnce(&mut WeaveValue) -> R) -> R {
    let text_buf: Vec<u8>;
    let mut wv = match value {
        Value::None => WeaveValue::scalar(WEAVE_NONE, 0, 0.0, WeaveBytes::EMPTY),
        Value::Bool(b) => WeaveValue::scalar(WEAVE_BOOL, *b as i64, 0.0, WeaveBytes::EMPTY),
        Value::Int(i) => WeaveValue::scalar(WEAVE_INT, *i, 0.0, WeaveBytes::EMPTY),
        Value::Float(f) => WeaveValue::scalar(WEAVE_FLOAT, 0, *f, WeaveBytes::EMPTY),
        Value::Text(s) => {
            text_buf = s.as_bytes().to_vec();
            WeaveValue::scalar(WEAVE_TEXT, 0, 0.0, WeaveBytes::of(&text_buf))
        }
        Value::Json(j) => {
            text_buf = j.to_string().into_bytes();
            WeaveValue::scalar(WEAVE_JSON, 0, 0.0, WeaveBytes::of(&text_buf))
        }
        Value::Array(a) => {
            let (schema, array) = ffi::export(a);
            WeaveValue { tag: WEAVE_ARRAY, integer: 0, number: 0.0, text: WeaveBytes::EMPTY, schema, array }
        }
    };
    let res = f(&mut wv);
    if wv.tag == WEAVE_ARRAY {
        unsafe {
            if let Some(rel) = wv.array.release {
                rel(&mut wv.array as *mut FfiArray);
            }
            if let Some(rel) = wv.schema.release {
                rel(&mut wv.schema as *mut FfiSchema);
            }
        }
    }
    res
}

/// Read a value, moving an array out of it (its `release` becomes NULL,
/// so whoever frees the struct afterwards leaves it alone).
///
/// # Safety
/// The value's spans and Arrow structs must be valid.
pub unsafe fn take(v: &mut WeaveValue) -> Result<Value, String> {
    unsafe {
        Ok(match v.tag {
            WEAVE_NONE => Value::None,
            WEAVE_BOOL => Value::Bool(v.integer != 0),
            WEAVE_INT => Value::Int(v.integer),
            WEAVE_FLOAT => Value::Float(v.number),
            WEAVE_TEXT => Value::Text(v.text.text()?),
            WEAVE_JSON => {
                let text = v.text.text()?;
                Value::Json(
                    serde_json::from_str(&text)
                        .map_err(|e| format!("a JSON value that does not parse: {e}"))?,
                )
            }
            WEAVE_ARRAY => {
                let array = std::mem::replace(&mut v.array, FfiArray::empty());
                Value::Array(ffi::import(array, &v.schema).map_err(|e| e.0)?)
            }
            other => return Err(format!("value tag {other} is not one weave-node 1.1 has")),
        })
    }
}

/// Read *count* named values at *items*, moving arrays out.
///
/// # Safety
/// `items` must point to `count` valid [`WeaveNamed`].
pub unsafe fn take_all(items: *mut WeaveNamed, count: usize) -> Result<Vec<(String, Value)>, String> {
    unsafe {
        if items.is_null() || count == 0 {
            return Ok(Vec::new());
        }
        let items = std::slice::from_raw_parts_mut(items, count);
        items.iter_mut().map(|n| Ok((n.name.text()?, take(&mut n.value)?))).collect()
    }
}

/// What a [`WeaveResult`]'s `owner` holds.
struct Owner {
    packed: Packed,
    text: Box<[u8]>,
}

/// Fill *out* (owned by this side until [`release`]).
///
/// # Safety
/// `out` must be valid for writes.
pub unsafe fn fill(out: *mut WeaveResult, ok: bool, packed: Packed, text: &str) {
    unsafe {
        let mut owner = Box::new(Owner { packed, text: text.as_bytes().into() });
        let r = &mut *out;
        r.ok = ok as i32;
        r.count = owner.packed.items.len();
        r.outputs = if r.count == 0 { std::ptr::null_mut() } else { owner.packed.items.as_mut_ptr() };
        r.text = WeaveBytes::of(&owner.text);
        r.owner = Box::into_raw(owner) as *mut c_void;
    }
}

/// Free a result this side filled (`weave_node_release`), releasing any
/// array the other side left in it.
///
/// # Safety
/// `result` must have been filled by [`fill`] in this same library.
pub unsafe fn release(result: *mut WeaveResult) {
    unsafe {
        if result.is_null() {
            return;
        }
        let r = &mut *result;
        if !r.owner.is_null() {
            drop(Box::from_raw(r.owner as *mut Owner));
        }
        *r = WeaveResult::empty();
    }
}

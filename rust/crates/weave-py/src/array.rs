// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Arrays from Python (manifest P2): `weave_rs.Array`.
//!
//! * From NumPy without a copy: the array's memory, read through its
//!   `__array_interface__`, kept alive by the array itself. A view that is
//!   not C-contiguous, or not aligned, is copied once
//!   (`numpy.ascontiguousarray`).
//! * To NumPy without a copy: `numpy.asarray(a)` reads `a`'s
//!   `__array_interface__` and keeps `a` as the view's base; the view is
//!   read-only while the memory is shared (an engine cache, another value),
//!   and writable when Python holds the only reference (a kernel's output).
//! * To and from Arrow through the PyCapsule interface
//!   (`__arrow_c_array__`): `pyarrow.array(a)` imports it, and
//!   `Array.from_arrow(x)` imports anything that exports one -- a pyarrow
//!   array, a `FixedShapeTensorArray`, polars, nanoarrow -- without a copy,
//!   and without tying Weave to one pyo3 version of arrow's Python bridge.

use std::ffi::{c_void, CStr};
use std::sync::Arc;

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};
use weave_core::array::{Array, Buffer, DType};
use weave_core::ffi::{self, FfiArray, FfiSchema};

const SCHEMA: &CStr = c"arrow_schema";
const ARRAY: &CStr = c"arrow_array";

/// An N-dimensional array Weave carries (`weave_core::array::Array`).
#[pyclass(name = "Array", module = "weave_rs", frozen)]
pub struct PyArray {
    pub inner: Arc<Array>,
}

fn verr(e: impl std::fmt::Display) -> PyErr {
    PyValueError::new_err(e.to_string())
}

/// A NumPy array (or anything with an `__array_interface__`) as an array,
/// borrowing its memory where it can.
pub fn from_numpy(obj: &Bound<'_, PyAny>) -> PyResult<Array> {
    let py = obj.py();
    let iface = obj.getattr("__array_interface__")?;
    let typestr: String = iface.get_item("typestr")?.extract()?;
    let dtype = DType::from_typestr(&typestr)
        .ok_or_else(|| PyTypeError::new_err(format!("an array of {typestr:?} is not one Weave carries")))?;
    let shape: Vec<usize> = iface.get_item("shape")?.extract()?;
    let strides = iface.get_item("strides").ok().filter(|s| !s.is_none());
    let (ptr, _readonly): (usize, bool) = iface.get_item("data")?.extract()?;
    let contiguous = match &strides {
        None => true,
        Some(s) => {
            let s: Vec<isize> = s.extract()?;
            let mut want = dtype.size() as isize;
            let mut ok = true;
            for (dim, stride) in shape.iter().zip(&s).rev() {
                if *dim > 1 && *stride != want {
                    ok = false;
                }
                want *= *dim as isize;
            }
            ok
        }
    };
    let aligned = ptr % dtype.real().size().max(1) == 0;
    if !contiguous || !aligned {
        let np = py.import("numpy")?;
        let copy = np.call_method1("ascontiguousarray", (obj,))?;
        let copy = if aligned { copy } else { np.call_method1("array", (copy,))? };
        return from_numpy(&copy);
    }
    let nbytes = Array::count(&shape) * dtype.size();
    let owner: Py<PyAny> = obj.clone().unbind();
    let buffer = if nbytes == 0 {
        Buffer::zeroed(0)
    } else {
        // The ndarray owns the memory; holding it keeps the memory alive.
        unsafe { Buffer::foreign(ptr as *const u8, nbytes, Box::new(owner)) }
    };
    Array::new(dtype, shape, Arc::new(buffer), 0).map_err(verr)
}

unsafe extern "C" fn drop_schema_capsule(capsule: *mut pyo3::ffi::PyObject) {
    let p = pyo3::ffi::PyCapsule_GetPointer(capsule, SCHEMA.as_ptr()) as *mut FfiSchema;
    if !p.is_null() {
        drop(Box::from_raw(p)); // releases it unless a consumer moved it out
    }
}

unsafe extern "C" fn drop_array_capsule(capsule: *mut pyo3::ffi::PyObject) {
    let p = pyo3::ffi::PyCapsule_GetPointer(capsule, ARRAY.as_ptr()) as *mut FfiArray;
    if !p.is_null() {
        drop(Box::from_raw(p));
    }
}

fn capsule<T>(py: Python<'_>, value: T, name: &'static CStr, drop: unsafe extern "C" fn(*mut pyo3::ffi::PyObject))
    -> PyResult<Py<PyAny>> {
    let p = Box::into_raw(Box::new(value)) as *mut c_void;
    unsafe {
        let obj = pyo3::ffi::PyCapsule_New(p, name.as_ptr(), Some(drop));
        if obj.is_null() {
            drop_box::<T>(p);
            return Err(PyErr::fetch(py));
        }
        Ok(Bound::from_owned_ptr(py, obj).unbind())
    }
}

unsafe fn drop_box<T>(p: *mut c_void) {
    drop(Box::from_raw(p as *mut T));
}

fn capsule_ptr(obj: &Bound<'_, PyAny>, name: &CStr) -> PyResult<*mut c_void> {
    let p = unsafe { pyo3::ffi::PyCapsule_GetPointer(obj.as_ptr(), name.as_ptr()) };
    if p.is_null() {
        return Err(PyErr::fetch(obj.py()));
    }
    Ok(p)
}

/// Anything exporting `__arrow_c_array__` as an array, without a copy.
pub fn from_arrow(obj: &Bound<'_, PyAny>) -> PyResult<Array> {
    let pair = obj.call_method0("__arrow_c_array__")?;
    let pair = pair.cast::<PyTuple>()?;
    let (schema_cap, array_cap) = (pair.get_item(0)?, pair.get_item(1)?);
    let schema = capsule_ptr(&schema_cap, SCHEMA)? as *mut FfiSchema;
    let array = capsule_ptr(&array_cap, ARRAY)? as *mut FfiArray;
    unsafe {
        if (*array).release.is_none() {
            return Err(PyValueError::new_err("the Arrow array was released already"));
        }
        // Move the array out; the capsule's destructor then finds it released.
        let moved = std::ptr::replace(array, FfiArray::empty());
        ffi::import(moved, &*schema).map_err(verr)
    }
}

/// Whatever Python hands over, as an array: a `weave_rs.Array`, an Arrow
/// exporter, or a NumPy-style array.
pub fn any_to_array(obj: &Bound<'_, PyAny>) -> PyResult<Arc<Array>> {
    if let Ok(a) = obj.cast::<PyArray>() {
        return Ok(a.get().inner.clone());
    }
    if obj.hasattr("__arrow_c_array__")? && !obj.hasattr("__array_interface__")? {
        return Ok(Arc::new(from_arrow(obj)?));
    }
    if obj.hasattr("__array_interface__")? {
        return Ok(Arc::new(from_numpy(obj)?));
    }
    let np = obj.py().import("numpy")?;
    Ok(Arc::new(from_numpy(&np.call_method1("asarray", (obj,))?)?))
}

/// A value Weave holds as a NumPy view (or the `Array` itself without NumPy).
pub fn to_numpy(py: Python<'_>, a: &Arc<Array>) -> PyResult<Py<PyAny>> {
    into_numpy(py, a.clone())
}

/// [`to_numpy`], taking the reference: an array held nowhere else becomes
/// a writable view.
pub fn into_numpy(py: Python<'_>, a: Arc<Array>) -> PyResult<Py<PyAny>> {
    let null_count = a.null_count();
    let wrapped = Bound::new(py, PyArray { inner: a })?;
    match py.import("numpy") {
        Ok(np) if null_count == 0 => Ok(np.call_method1("asarray", (wrapped,))?.unbind()),
        _ => Ok(wrapped.into_any().unbind()),
    }
}

#[pymethods]
impl PyArray {
    /// `Array(obj)`: a NumPy array (borrowed), an Arrow array (imported),
    /// or a sequence NumPy can read (copied once).
    #[new]
    fn new(obj: &Bound<'_, PyAny>) -> PyResult<Self> {
        Ok(PyArray { inner: any_to_array(obj)? })
    }

    #[staticmethod]
    fn from_numpy(obj: &Bound<'_, PyAny>) -> PyResult<Self> {
        Ok(PyArray { inner: Arc::new(from_numpy(obj)?) })
    }

    #[staticmethod]
    fn from_arrow(obj: &Bound<'_, PyAny>) -> PyResult<Self> {
        Ok(PyArray { inner: Arc::new(from_arrow(obj)?) })
    }

    /// Zeros of *dtype* (`"float64"`) and *shape*.
    #[staticmethod]
    fn zeros(dtype: &str, shape: Vec<usize>) -> PyResult<Self> {
        let d = DType::from_name(dtype).ok_or_else(|| PyValueError::new_err(format!("dtype {dtype:?}")))?;
        Ok(PyArray { inner: Arc::new(Array::zeros(d, shape)) })
    }

    #[getter]
    fn dtype(&self) -> &'static str {
        self.inner.dtype().name()
    }

    #[getter]
    fn shape<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyTuple>> {
        PyTuple::new(py, self.inner.shape())
    }

    #[getter]
    fn ndim(&self) -> usize {
        self.inner.ndim()
    }

    #[getter]
    fn size(&self) -> usize {
        self.inner.len()
    }

    #[getter]
    fn nbytes(&self) -> usize {
        self.inner.nbytes()
    }

    #[getter]
    fn null_count(&self) -> usize {
        self.inner.null_count()
    }

    /// Whether the memory is someone else's (a NumPy array's, an Arrow
    /// producer's), borrowed rather than copied.
    #[getter]
    fn borrowed(&self) -> bool {
        self.inner.is_borrowed()
    }

    /// The address of the first element.
    #[getter]
    fn address(&self) -> usize {
        self.inner.data_ptr() as usize
    }

    fn __len__(&self) -> usize {
        self.inner.rows()
    }

    fn __repr__(&self) -> String {
        format!("weave_rs.{:?}", self.inner)
    }

    fn __eq__(&self, other: &Bound<'_, PyAny>) -> bool {
        other.cast::<PyArray>().is_ok_and(|o| *o.get().inner == *self.inner)
    }

    /// Nested lists (complex as `[re, im]`, a null row as `None`).
    fn tolist<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        py.import("json")?.call_method1("loads", (self.inner.to_json().to_string(),))
    }

    /// A read-only NumPy view of the memory.
    fn numpy(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let wrapped = Bound::new(py, PyArray { inner: self.inner.clone() })?;
        Ok(py.import("numpy")?.call_method1("asarray", (wrapped,))?.unbind())
    }

    /// NumPy's array interface (version 3).
    #[getter]
    fn __array_interface__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        if self.inner.null_count() > 0 {
            return Err(PyValueError::new_err("an array with null rows has no NumPy view; use pyarrow"));
        }
        let d = PyDict::new(py);
        d.set_item("version", 3)?;
        d.set_item("shape", PyTuple::new(py, self.inner.shape())?)?;
        d.set_item("typestr", self.inner.dtype().typestr())?;
        // An empty array still needs a non-null, aligned address.
        let addr = if self.inner.is_empty() { weave_core::array::ALIGN } else { self.inner.data_ptr() as usize };
        // Writable only while Python holds the only reference to memory
        // Weave allocated (a kernel's fresh output); anything the engine
        // or another value still shares stays read-only.
        let shared = Arc::strong_count(&self.inner) > 1 || self.inner.is_borrowed()
            || Arc::strong_count(self.inner.buffer()) > 1;
        d.set_item("data", (addr, shared))?;
        d.set_item("strides", py.None())?;
        Ok(d)
    }

    /// The Arrow PyCapsule interface: `(schema, array)` capsules.
    #[pyo3(signature = (requested_schema=None))]
    fn __arrow_c_array__<'py>(&self, py: Python<'py>, requested_schema: Option<Bound<'py, PyAny>>)
        -> PyResult<Bound<'py, PyTuple>> {
        let _ = requested_schema; // the array's own type is the only one offered
        let (s, a) = ffi::export(&self.inner);
        let sc = capsule(py, s, SCHEMA, drop_schema_capsule)?;
        let ac = capsule(py, a, ARRAY, drop_array_capsule)?;
        PyTuple::new(py, [sc, ac])
    }

    /// The schema alone (`__arrow_c_schema__`).
    fn __arrow_c_schema__(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let (s, _a) = ffi::export(&self.inner);
        capsule(py, s, SCHEMA, drop_schema_capsule)
    }
}

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Python objects <-> core values.
//!
//! Scalars (`None`, `bool`, `int` within `i64`, `float`, `str`) become
//! native values a Rust kernel can read.  Everything else -- lists,
//! dicts, arrays, frames, any object -- stays the *same Python object*,
//! wrapped as [`Value::Opaque`]: a Python node downstream gets exactly
//! the object upstream produced, as in the Python engine, and nothing is
//! copied on the way.  A Rust kernel that needs such a value as data
//! asks for [`Value::native`], which converts lists, tuples, dicts and
//! NumPy scalars on demand, and NumPy arrays to [`Value::Array`] without a
//! copy (`crate::array`). A [`Value::Array`] a native kernel makes reaches
//! Python as a read-only NumPy view of the kernel's memory.

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use indexmap::IndexMap;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple};
use weave_core::value::{Opaque, Value};

/// A Python object riding through the engine.
pub struct PyOpaque(pub Py<PyAny>);

impl fmt::Debug for PyOpaque {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PyOpaque({})", self.type_name())
    }
}

impl Opaque for PyOpaque {
    fn type_name(&self) -> String {
        Python::attach(|py| {
            self.0.bind(py).get_type().name().map(|n| n.to_string()).unwrap_or_else(|_| "object".into())
        })
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn to_native(&self) -> Option<Value> {
        Python::attach(|py| deep_native(self.0.bind(py)).ok())
    }
}

/// A Python object as a value: scalars native, the rest opaque.
pub fn to_value(obj: &Bound<'_, PyAny>) -> Value {
    if obj.is_none() {
        Value::None
    } else if let Ok(b) = obj.cast::<PyBool>() {
        Value::Bool(b.is_true())
    } else if obj.is_exact_instance_of::<PyInt>() {
        match obj.extract::<i64>() {
            Ok(i) => Value::Int(i),
            Err(_) => opaque(obj),
        }
    } else if obj.is_exact_instance_of::<PyFloat>() {
        Value::Float(obj.extract::<f64>().unwrap_or(f64::NAN))
    } else if obj.is_exact_instance_of::<PyString>() {
        match obj.extract::<String>() {
            Ok(s) => Value::str(s),
            Err(_) => opaque(obj),
        }
    } else if let Ok(a) = obj.cast::<crate::array::PyArray>() {
        Value::Array(a.get().inner.clone())
    } else {
        opaque(obj)
    }
}

/// Whether *obj* is a NumPy array Weave carries as an [`Value::Array`].
fn is_ndarray(obj: &Bound<'_, PyAny>) -> bool {
    let ty = obj.get_type();
    ty.name().is_ok_and(|n| n == "ndarray") && ty.module().is_ok_and(|m| m == "numpy")
}

fn opaque(obj: &Bound<'_, PyAny>) -> Value {
    Value::Opaque(Arc::new(PyOpaque(obj.clone().unbind())))
}

/// A Python object converted all the way down, for a native kernel:
/// lists and tuples to lists, dicts with string keys to maps, bytes to
/// bytes, ints/floats/bools subclasses (NumPy scalars) to numbers.
pub fn deep_native(obj: &Bound<'_, PyAny>) -> PyResult<Value> {
    if obj.is_none() {
        return Ok(Value::None);
    }
    if let Ok(b) = obj.cast::<PyBool>() {
        return Ok(Value::Bool(b.is_true()));
    }
    if let Ok(s) = obj.cast::<PyString>() {
        return Ok(Value::str(s.to_str()?));
    }
    if obj.is_instance_of::<PyInt>() {
        if let Ok(i) = obj.extract::<i64>() {
            return Ok(Value::Int(i));
        }
    }
    if obj.is_instance_of::<PyFloat>() {
        return Ok(Value::Float(obj.extract::<f64>()?));
    }
    if let Ok(b) = obj.cast::<PyBytes>() {
        return Ok(Value::Bytes(Arc::from(b.as_bytes())));
    }
    if let Ok(l) = obj.cast::<PyList>() {
        return Ok(Value::list(l.iter().map(|x| deep_native(&x)).collect::<PyResult<_>>()?));
    }
    if let Ok(t) = obj.cast::<PyTuple>() {
        return Ok(Value::list(t.iter().map(|x| deep_native(&x)).collect::<PyResult<_>>()?));
    }
    if let Ok(a) = obj.cast::<crate::array::PyArray>() {
        return Ok(Value::Array(a.get().inner.clone()));
    }
    if is_ndarray(obj) {
        // Zero-copy where the dtype is one Weave carries; an object or
        // string array stays the Python object it is.
        if let Ok(a) = crate::array::from_numpy(obj) {
            return Ok(Value::Array(Arc::new(a)));
        }
        return Ok(opaque(obj));
    }
    if let Ok(d) = obj.cast::<PyDict>() {
        let mut m = IndexMap::new();
        for (k, v) in d.iter() {
            m.insert(k.extract::<String>()?, deep_native(&v)?);
        }
        return Ok(Value::map(m));
    }
    // NumPy scalars and other numbers: their own int / float.
    if obj.hasattr("__index__")? {
        if let Ok(i) = obj.call_method0("__index__")?.extract::<i64>() {
            return Ok(Value::Int(i));
        }
    }
    if obj.hasattr("__float__")? {
        return Ok(Value::Float(obj.call_method0("__float__")?.extract::<f64>()?));
    }
    Ok(opaque(obj))
}

/// A value as a Python object (an opaque one is the original object).
pub fn to_py(py: Python<'_>, v: &Value) -> PyResult<Py<PyAny>> {
    Ok(match v {
        Value::None => py.None(),
        Value::Bool(b) => PyBool::new(py, *b).to_owned().into_any().unbind(),
        Value::Int(i) => i.into_pyobject(py)?.into_any().unbind(),
        Value::Float(f) => f.into_pyobject(py)?.into_any().unbind(),
        Value::Str(s) => PyString::new(py, s).into_any().unbind(),
        Value::Bytes(b) => PyBytes::new(py, b).into_any().unbind(),
        Value::List(items) => {
            let list = PyList::empty(py);
            for item in items.iter() {
                list.append(to_py(py, item)?)?;
            }
            list.into_any().unbind()
        }
        Value::Map(items) => {
            let dict = PyDict::new(py);
            for (k, item) in items.iter() {
                dict.set_item(k, to_py(py, item)?)?;
            }
            dict.into_any().unbind()
        }
        Value::Array(a) => crate::array::to_numpy(py, a)?,
        Value::Opaque(o) => match o.as_any().downcast_ref::<PyOpaque>() {
            Some(p) => p.0.clone_ref(py),
            None => PyString::new(py, &format!("<{}>", o.type_name())).into_any().unbind(),
        },
    })
}

pub fn map_to_py<'py>(py: Python<'py>, m: &IndexMap<String, Value>) -> PyResult<Bound<'py, PyDict>> {
    let dict = PyDict::new(py);
    for (k, v) in m {
        dict.set_item(k, to_py(py, v)?)?;
    }
    Ok(dict)
}

/// [`to_py`], taking the value: a map or list held nowhere else is taken
/// apart rather than read, so an array in it reaches Python with its only
/// reference (and its NumPy view is writable, see `crate::array`).
pub fn into_py(py: Python<'_>, v: Value) -> PyResult<Py<PyAny>> {
    match v {
        Value::Map(m) => match Arc::try_unwrap(m) {
            Ok(items) => {
                let dict = PyDict::new(py);
                for (k, item) in items {
                    dict.set_item(k, into_py(py, item)?)?;
                }
                Ok(dict.into_any().unbind())
            }
            Err(shared) => to_py(py, &Value::Map(shared)),
        },
        Value::List(l) => match Arc::try_unwrap(l) {
            Ok(items) => {
                let list = PyList::empty(py);
                for item in items {
                    list.append(into_py(py, item)?)?;
                }
                Ok(list.into_any().unbind())
            }
            Err(shared) => to_py(py, &Value::List(shared)),
        },
        Value::Array(a) => crate::array::into_numpy(py, a),
        other => to_py(py, &other),
    }
}

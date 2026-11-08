// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The thread budget for Python (`weave_core::budget`): one budget shared by
//! the engine's pool, library and process kernels, Python's worker
//! processes and Qt's thread pool.

use pyo3::prelude::*;

/// Threads held from the budget until released (``with`` or
/// :meth:`release`).
#[pyclass(name = "ThreadReservation", module = "weave_rs")]
pub struct ThreadReservation {
    held: Option<weave_core::budget::Reservation>,
    threads: usize,
}

#[pymethods]
impl ThreadReservation {
    /// The threads this reservation holds (its request clamped to the budget).
    #[getter]
    fn threads(&self) -> usize {
        self.threads
    }

    /// Whether it still holds them.
    #[getter]
    fn held(&self) -> bool {
        self.held.is_some()
    }

    /// Give the threads back (again is a no-op).
    fn release(&mut self) {
        self.held = None;
    }

    fn __enter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    #[pyo3(signature = (*_args))]
    fn __exit__(&mut self, _args: &Bound<'_, pyo3::types::PyTuple>) -> bool {
        self.release();
        false
    }

    fn __repr__(&self) -> String {
        format!("<ThreadReservation {} thread(s){}>", self.threads, if self.held.is_some() { "" } else { ", released" })
    }
}

/// The budget, in threads (the core count unless ``WEAVE_THREADS`` or
/// :func:`set_thread_budget` says otherwise).
#[pyfunction]
pub fn thread_budget() -> usize {
    weave_core::budget::total()
}

/// Set the budget (a project's setting). The engine's pool is sized at its
/// first use, so set it before evaluating anything.
#[pyfunction]
pub fn set_thread_budget(threads: usize) {
    weave_core::budget::set_total(threads)
}

/// ``{"total", "reserved", "holders", "available"}`` now.
#[pyfunction]
pub fn thread_budget_snapshot(py: Python<'_>) -> PyResult<Bound<'_, pyo3::types::PyDict>> {
    let (total, reserved, holders) = weave_core::budget::snapshot();
    let d = pyo3::types::PyDict::new(py);
    d.set_item("total", total)?;
    d.set_item("reserved", reserved)?;
    d.set_item("holders", holders)?;
    d.set_item("available", total.saturating_sub(reserved))?;
    Ok(d)
}

/// Reserve *threads*, waiting (without the GIL) until they fit; with
/// ``wait=False``, ``None`` when they do not fit now. A request never
/// waits while nothing else is reserved.
#[pyfunction]
#[pyo3(signature = (threads, wait=true))]
pub fn reserve_threads(py: Python<'_>, threads: usize, wait: bool) -> Option<ThreadReservation> {
    let held = if wait {
        Some(py.detach(|| weave_core::budget::reserve(threads)))
    } else {
        weave_core::budget::try_reserve(threads)
    }?;
    let threads = held.threads();
    Some(ThreadReservation { held: Some(held), threads })
}

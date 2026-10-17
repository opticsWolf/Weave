//! `weave_rs.History`: the undo state machine of `weave_core::history`
//! over Python command objects.
//!
//! This is the bridge for R5: the Qt canvas keeps its `UndoCommand`
//! classes (they act on `QGraphicsItem`s), while *when* a macro closes,
//! what merges, what is dropped or deferred during a restore and what the
//! revision is are decided here. A recorded command is both the forward
//! and the inverse operation of its change; the caller knows from the
//! direction whether to call `.undo()` or `.redo()` on what `undo()` /
//! `redo()` hand back.
//!
//! When two changes merge (a slider drag inside the window, a coalescing
//! run), the change keeps the *first* command as its inverse and takes
//! the *latest* one as its forward operation. `entries()` reports both,
//! so a host can show one command per change (`inverse.mergeWith(forward)`
//! is what the Python manager did in place).

use std::sync::{Arc, Mutex, MutexGuard};

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use weave_core::history::{Change, Entry, History as CoreHistory, HistoryConfig, Kind};

use crate::doc::{history_event_py, parse_coalesce, pushed_name};

/// A Python command; `Arc` so the history can clone it without the GIL.
type Op = Arc<Py<PyAny>>;

fn parse_kind(kind: &str, node: Option<String>, name: Option<String>, coalesce: &str) -> PyResult<Kind> {
    match kind {
        "value" => {
            let (Some(node), Some(name)) = (node, name) else {
                return Err(PyValueError::new_err("a 'value' change needs node and name"));
            };
            Ok(Kind::Value { node, name, coalesce: parse_coalesce(coalesce)? })
        }
        "structure" => Ok(Kind::Structure),
        "ui" => Ok(Kind::Ui),
        other => {
            Err(PyValueError::new_err(format!("kind must be 'value', 'structure' or 'ui', not {other:?}")))
        }
    }
}

fn change(cmd: Py<PyAny>, label: String, kind: Kind) -> Change<Op> {
    let op = Arc::new(cmd);
    Change { label, kind, forward: vec![op.clone()], inverse: vec![op] }
}

fn ops_py(py: Python<'_>, ops: Vec<Op>) -> Vec<Py<PyAny>> {
    ops.iter().map(|o| o.clone_ref(py)).collect()
}

type EntryView = (String, Vec<(Py<PyAny>, Py<PyAny>)>);

fn entry_py(py: Python<'_>, e: &Entry<Op>) -> EntryView {
    let pairs = e
        .changes
        .iter()
        .filter_map(|c| Some((c.inverse.first()?.clone_ref(py), c.forward.first()?.clone_ref(py))))
        .collect();
    (e.label.clone(), pairs)
}

/// The undo history of a host that applies its own commands.
#[pyclass(module = "weave_rs")]
pub struct History {
    inner: Mutex<CoreHistory<Op>>,
}

impl History {
    fn h(&self) -> PyResult<MutexGuard<'_, CoreHistory<Op>>> {
        self.inner.lock().map_err(|_| PyRuntimeError::new_err("history poisoned"))
    }
}

#[pymethods]
impl History {
    #[new]
    #[pyo3(signature = (max_steps=100, merge_window_ms=600, stable_ticks=2, fence_budget_ms=10_000,
                        fence_hard_limit_ms=120_000, min_busy_ticks=3))]
    fn new(
        max_steps: usize,
        merge_window_ms: u64,
        stable_ticks: u32,
        fence_budget_ms: u64,
        fence_hard_limit_ms: u64,
        min_busy_ticks: u32,
    ) -> Self {
        let cfg = HistoryConfig {
            max_steps,
            merge_window_ms,
            stable_ticks,
            fence_budget_ms,
            fence_hard_limit_ms,
            min_busy_ticks,
        };
        History { inner: Mutex::new(CoreHistory::new(cfg)) }
    }

    /// Record an applied command. `kind` is `"value"` (with `node`,
    /// `name` and `coalesce`: `"window"`, `"run"` or `"run_break"`),
    /// `"structure"` or `"ui"` (cannot start an evaluation). Returns
    /// `"collected"`, `"merged"`, `"dropped"` or `"deferred"`.
    #[pyo3(signature = (cmd, label, kind="structure", node=None, name=None, coalesce="window", now=0))]
    #[allow(clippy::too_many_arguments)]
    fn push(
        &self,
        cmd: Py<PyAny>,
        label: String,
        kind: &str,
        node: Option<String>,
        name: Option<String>,
        coalesce: &str,
        now: u64,
    ) -> PyResult<&'static str> {
        let kind = parse_kind(kind, node, name, coalesce)?;
        Ok(pushed_name(self.h()?.push(change(cmd, label, kind), now)))
    }

    /// Put an already-applied command on top of the undo stack without a
    /// new revision (seeding a stack; the legacy `_undo_stack.append`).
    #[pyo3(signature = (cmd, label, kind="structure", node=None, name=None, coalesce="window"))]
    fn inject(
        &self,
        cmd: Py<PyAny>,
        label: String,
        kind: &str,
        node: Option<String>,
        name: Option<String>,
        coalesce: &str,
    ) -> PyResult<()> {
        let kind = parse_kind(kind, node, name, coalesce)?;
        let c = change(cmd, label.clone(), kind);
        self.h()?.inject(Entry { label, changes: vec![c] });
        Ok(())
    }

    fn begin_macro(&self, label: &str) -> PyResult<()> {
        self.h()?.begin_macro(label);
        Ok(())
    }

    fn end_macro(&self) -> PyResult<()> {
        self.h()?.end_macro();
        Ok(())
    }

    fn force_close_macro(&self) -> PyResult<()> {
        self.h()?.force_close_macro();
        Ok(())
    }

    fn close_merge_window(&self) -> PyResult<()> {
        self.h()?.close_merge_window();
        Ok(())
    }

    /// One step of the clock: `fence` evaluations are in flight.
    #[pyo3(signature = (now, fence=0))]
    fn tick(&self, now: u64, fence: usize) -> PyResult<()> {
        self.h()?.tick(now, fence);
        Ok(())
    }

    /// The commands to call `.undo()` on, in order; `None` if there is
    /// nothing to undo. Call `undo_failed()` if applying them fails.
    #[pyo3(signature = (now=0))]
    fn undo(&self, py: Python<'_>, now: u64) -> PyResult<Option<Vec<Py<PyAny>>>> {
        Ok(self.h()?.undo(now).map(|ops| ops_py(py, ops)))
    }

    /// The commands to call `.redo()` on, in order.
    #[pyo3(signature = (now=0))]
    fn redo(&self, py: Python<'_>, now: u64) -> PyResult<Option<Vec<Py<PyAny>>>> {
        Ok(self.h()?.redo(now).map(|ops| ops_py(py, ops)))
    }

    fn undo_failed(&self) -> PyResult<()> {
        self.h()?.undo_failed();
        Ok(())
    }

    fn redo_failed(&self) -> PyResult<()> {
        self.h()?.redo_failed();
        Ok(())
    }

    /// Undo (or redo) entries, oldest first: `(label, [(inverse, forward)])`
    /// with one pair per change.
    #[pyo3(signature = (redo=false))]
    fn entries(&self, py: Python<'_>, redo: bool) -> PyResult<Vec<EntryView>> {
        let h = self.h()?;
        Ok(if redo {
            h.redo_entries().map(|e| entry_py(py, e)).collect()
        } else {
            h.undo_entries().map(|e| entry_py(py, e)).collect()
        })
    }

    /// Every command the history is waiting on the fence for: the open
    /// macro's and the one being undone or redone (to scope the fence).
    fn pending_ops(&self, py: Python<'_>) -> PyResult<Vec<Py<PyAny>>> {
        let h = self.h()?;
        let mut out: Vec<Py<PyAny>> = Vec::new();
        for op in h.pending_ops() {
            if !out.iter().any(|o| o.is(&**op)) {
                out.push(op.clone_ref(py));
            }
        }
        Ok(out)
    }

    /// Structural commands waiting for a restore to settle.
    fn deferred(&self, py: Python<'_>) -> PyResult<Vec<Py<PyAny>>> {
        Ok(self.h()?.deferred().iter().filter_map(|c| Some(c.forward.first()?.clone_ref(py))).collect())
    }

    fn mark_clean(&self) -> PyResult<()> {
        self.h()?.mark_clean();
        Ok(())
    }

    fn mark_dirty(&self) -> PyResult<()> {
        self.h()?.mark_dirty();
        Ok(())
    }

    fn clear(&self) -> PyResult<()> {
        self.h()?.clear();
        Ok(())
    }

    /// `[("changed", revision, dirty) | ("macro_closed", label, n, forced)
    /// | ("restore_settled", replayed, forced)]`.
    fn take_events(&self, py: Python<'_>) -> PyResult<Vec<Py<PyAny>>> {
        let events = self.h()?.take_events();
        events.into_iter().map(|e| history_event_py(py, e)).collect()
    }

    #[getter]
    fn fence_budget_ms(&self) -> PyResult<u64> {
        Ok(self.h()?.config().fence_budget_ms)
    }

    #[setter]
    fn set_fence_budget_ms(&self, ms: u64) -> PyResult<()> {
        self.h()?.set_fence_budget_ms(ms);
        Ok(())
    }

    #[getter]
    fn fence_hard_limit_ms(&self) -> PyResult<u64> {
        Ok(self.h()?.config().fence_hard_limit_ms)
    }

    #[getter]
    fn max_steps(&self) -> PyResult<usize> {
        Ok(self.h()?.config().max_steps)
    }

    #[getter]
    fn can_undo(&self) -> PyResult<bool> {
        Ok(self.h()?.can_undo())
    }

    #[getter]
    fn can_redo(&self) -> PyResult<bool> {
        Ok(self.h()?.can_redo())
    }

    #[getter]
    fn undo_len(&self) -> PyResult<usize> {
        Ok(self.h()?.undo_len())
    }

    #[getter]
    fn redo_len(&self) -> PyResult<usize> {
        Ok(self.h()?.redo_len())
    }

    #[getter]
    fn macro_len(&self) -> PyResult<usize> {
        Ok(self.h()?.macro_len())
    }

    #[getter]
    fn next_undo_label(&self) -> PyResult<String> {
        Ok(self.h()?.next_undo_label().unwrap_or("").to_string())
    }

    #[getter]
    fn next_redo_label(&self) -> PyResult<String> {
        Ok(self.h()?.next_redo_label().unwrap_or("").to_string())
    }

    #[getter]
    fn in_macro(&self) -> PyResult<bool> {
        Ok(self.h()?.in_macro())
    }

    /// An explicit macro waits for `end_macro()`; ticking cannot close it.
    #[getter]
    fn awaiting_end_macro(&self) -> PyResult<bool> {
        Ok(self.h()?.awaiting_end_macro())
    }

    #[getter]
    fn restoring(&self) -> PyResult<bool> {
        Ok(self.h()?.restoring())
    }

    #[getter]
    fn merge_window_open(&self) -> PyResult<bool> {
        Ok(self.h()?.merge_window_open())
    }

    #[getter]
    fn revision(&self) -> PyResult<i64> {
        Ok(self.h()?.revision())
    }

    #[getter]
    fn is_dirty(&self) -> PyResult<bool> {
        Ok(self.h()?.is_dirty())
    }
}

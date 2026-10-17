//! The evaluation fence: how many evaluations are in flight.
//!
//! Python keeps this count in `EvaluationContext` and in a per-node
//! `_fence_token`, raised and lowered by hand on every path a compute can
//! take (`_increment_eval_fence` / `_decrement_eval_fence`). A path that
//! forgets the decrement leaks a token, and the undo manager carries an
//! audit (`_audit_fence_holders`) and a circuit breaker for that case.
//!
//! Here a token is a value: [`Fence::acquire`] returns a [`FenceToken`]
//! and dropping it releases it. The engine puts one into every
//! [`crate::engine::Job`], so a job that is finished, dropped, or lost in
//! a panicking worker thread releases its token all the same. A host
//! holds tokens for work the engine does not see (a subprocess, a Qt
//! worker) the same way. The count can be wrong only if a token is
//! leaked on purpose (`std::mem::forget`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// A shared counter of evaluations in flight. Cheap to clone.
#[derive(Clone, Debug, Default)]
pub struct Fence {
    count: Arc<AtomicUsize>,
}

impl Fence {
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluations in flight right now.
    pub fn count(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }

    pub fn is_idle(&self) -> bool {
        self.count() == 0
    }

    /// Hold the fence until the token is dropped.
    pub fn acquire(&self) -> FenceToken {
        self.count.fetch_add(1, Ordering::AcqRel);
        FenceToken { count: Some(self.count.clone()) }
    }
}

/// One evaluation's hold on a [`Fence`]. Released on drop.
#[derive(Debug)]
pub struct FenceToken {
    count: Option<Arc<AtomicUsize>>,
}

impl FenceToken {
    /// Release now instead of at drop (idempotent).
    pub fn release(&mut self) {
        if let Some(c) = self.count.take() {
            c.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

impl Drop for FenceToken {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_count_and_release_on_drop() {
        let f = Fence::new();
        let a = f.acquire();
        let mut b = f.acquire();
        assert_eq!(f.count(), 2);
        b.release();
        b.release(); // idempotent
        assert_eq!(f.count(), 1);
        drop(a);
        assert!(f.is_idle());
    }

    #[test]
    fn a_token_released_in_another_thread() {
        let f = Fence::new();
        let t = f.acquire();
        std::thread::spawn(move || drop(t)).join().unwrap();
        assert!(f.is_idle());
    }

    #[test]
    fn a_panicking_holder_still_releases() {
        let f = Fence::new();
        let t = f.acquire();
        let r = std::thread::spawn(move || {
            let _held = t;
            panic!("worker died");
        })
        .join();
        assert!(r.is_err());
        assert!(f.is_idle());
    }
}

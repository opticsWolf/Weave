// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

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
//!
//! Every token also records who holds it and since when
//! ([`Fence::holders`]), so a wait that runs out can say what it waited
//! for ("held by `Fetch` for 9.8 s") instead of guessing. A token taken
//! for a node ([`Fence::acquire_node`]) carries the node's uid, so a wait
//! can count only the evaluations its own edit set off
//! ([`Fence::count_where`], [`crate::engine::Engine::fence_count_for`]).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// token id -> (node uid if a node's, label, since)
type HolderMap = BTreeMap<u64, (Option<String>, String, Instant)>;

#[derive(Debug, Default)]
struct Inner {
    count: AtomicUsize,
    next_id: AtomicU64,
    holders: Mutex<HolderMap>,
}

/// A shared counter of evaluations in flight. Cheap to clone.
#[derive(Clone, Debug, Default)]
pub struct Fence {
    inner: Arc<Inner>,
}

/// Who holds a fence token, and for how long so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    /// The node whose evaluation holds it, if any.
    pub node: Option<String>,
    pub owner: String,
    pub held_for: Duration,
}

impl Fence {
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluations in flight right now.
    pub fn count(&self) -> usize {
        self.inner.count.load(Ordering::Acquire)
    }

    pub fn is_idle(&self) -> bool {
        self.count() == 0
    }

    /// Hold the fence until the token is dropped.
    pub fn acquire(&self) -> FenceToken {
        self.acquire_for("")
    }

    /// Hold the fence on behalf of `owner` (a host label: a subprocess,
    /// a Qt worker). Not tied to a node, so every scoped count includes it.
    pub fn acquire_for(&self, owner: impl Into<String>) -> FenceToken {
        self.take(None, owner.into())
    }

    /// Hold the fence for an evaluation of node `uid`.
    pub fn acquire_node(&self, uid: impl Into<String>, label: impl Into<String>) -> FenceToken {
        self.take(Some(uid.into()), label.into())
    }

    fn take(&self, node: Option<String>, owner: String) -> FenceToken {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut h) = self.inner.holders.lock() {
            h.insert(id, (node, owner, Instant::now()));
        }
        self.inner.count.fetch_add(1, Ordering::AcqRel);
        FenceToken { fence: Some(self.inner.clone()), id }
    }

    /// Current holders, longest-held first.
    pub fn holders(&self) -> Vec<Holder> {
        let now = Instant::now();
        let Ok(h) = self.inner.holders.lock() else { return Vec::new() };
        let mut out: Vec<Holder> = h
            .values()
            .map(|(node, owner, since)| Holder {
                node: node.clone(),
                owner: owner.clone(),
                held_for: now.saturating_duration_since(*since),
            })
            .collect();
        out.sort_by_key(|h| std::cmp::Reverse(h.held_for));
        out
    }

    /// Tokens whose node satisfies `keep` (`None` for host tokens).
    pub fn count_where(&self, mut keep: impl FnMut(Option<&str>) -> bool) -> usize {
        let Ok(h) = self.inner.holders.lock() else { return self.count() };
        h.values().filter(|(node, _, _)| keep(node.as_deref())).count()
    }
}

/// One evaluation's hold on a [`Fence`]. Released on drop.
#[derive(Debug)]
pub struct FenceToken {
    fence: Option<Arc<Inner>>,
    id: u64,
}

impl FenceToken {
    /// Release now instead of at drop (idempotent).
    pub fn release(&mut self) {
        if let Some(inner) = self.fence.take() {
            if let Ok(mut h) = inner.holders.lock() {
                h.remove(&self.id);
            }
            inner.count.fetch_sub(1, Ordering::AcqRel);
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

    #[test]
    fn tokens_say_who_holds_them() {
        let f = Fence::new();
        let early = f.acquire_for("fetch-a3f2");
        std::thread::sleep(Duration::from_millis(5));
        let late = f.acquire_for("plot-77c1");
        let holders = f.holders();
        assert_eq!(holders.iter().map(|h| h.owner.as_str()).collect::<Vec<_>>(), ["fetch-a3f2", "plot-77c1"]);
        assert!(holders[0].held_for >= Duration::from_millis(5));
        drop(early);
        assert_eq!(f.holders().len(), 1);
        drop(late);
        assert!(f.holders().is_empty() && f.is_idle());
    }

    #[test]
    fn a_count_can_be_scoped_to_nodes() {
        let f = Fence::new();
        let _a = f.acquire_node("a", "A");
        let _b = f.acquire_node("b", "B");
        let _host = f.acquire_for("subprocess");
        let only_a = f.count_where(|n| n.map_or(true, |u| u == "a"));
        assert_eq!(only_a, 2, "a's token and the host token, which every scope counts");
        assert_eq!(f.holders().iter().filter_map(|h| h.node.clone()).count(), 2);
    }
}

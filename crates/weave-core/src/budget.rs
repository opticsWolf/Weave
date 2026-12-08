// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The thread budget (manifest P4, "Execution and threading").
//!
//! Without one budget, the engine's pool, a kernel's own pool and Qt's
//! thread pool each size themselves to the core count, and together start
//! about three times as many threads as there are cores. Here:
//!
//! * **One budget**, the core count unless `WEAVE_THREADS` or
//!   [`set_total`] (a project's setting) says otherwise.
//! * **Compiled-in kernels share the engine's pool** ([`pool`]): the
//!   engine runs every job inside it, so a kernel's own rayon loops nest on
//!   it and work-steal, and two heavy nodes share the cores instead of
//!   each taking all of them.
//! * **Library and child-process kernels get an allowance**: they carry
//!   their own pools, so while one computes it holds a [`Reservation`] of
//!   its allowance, and a second waits until the budget has room (a
//!   reservation never waits while nothing else is reserved, so one kernel
//!   with an allowance larger than the budget still runs).
//! * **Python counts too**: its worker processes reserve a thread each,
//!   and its thread pool is capped to the budget.
//!
//! A thread blocked in [`reserve`] is idle, not computing, so waiting on
//! the budget never oversubscribes the cores.

use std::sync::{Condvar, Mutex, OnceLock};

struct State {
    total: usize,
    reserved: usize,
    /// Reservations held now (for [`snapshot`]).
    holders: usize,
}

struct Budget {
    state: Mutex<State>,
    freed: Condvar,
}

fn cores() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
}

fn budget() -> &'static Budget {
    static B: OnceLock<Budget> = OnceLock::new();
    B.get_or_init(|| {
        let total =
            std::env::var("WEAVE_THREADS").ok().and_then(|t| t.parse::<usize>().ok()).filter(|n| *n > 0);
        Budget {
            state: Mutex::new(State { total: total.unwrap_or_else(cores), reserved: 0, holders: 0 }),
            freed: Condvar::new(),
        }
    })
}

fn lock() -> std::sync::MutexGuard<'static, State> {
    budget().state.lock().unwrap_or_else(|e| e.into_inner())
}

/// The budget, in threads.
pub fn total() -> usize {
    lock().total
}

/// Set the budget. The engine's pool is built once, at its first use, with
/// the budget of that moment; set the budget before evaluating anything.
pub fn set_total(threads: usize) {
    let mut s = lock();
    s.total = threads.max(1);
    budget().freed.notify_all();
}

/// Threads reserved now by allowances.
pub fn reserved() -> usize {
    lock().reserved
}

/// Threads not reserved.
pub fn available() -> usize {
    let s = lock();
    s.total.saturating_sub(s.reserved)
}

/// `(total, reserved, holders)`.
pub fn snapshot() -> (usize, usize, usize) {
    let s = lock();
    (s.total, s.reserved, s.holders)
}

/// Threads held from the budget until dropped.
#[derive(Debug)]
pub struct Reservation {
    threads: usize,
}

impl Reservation {
    pub fn threads(&self) -> usize {
        self.threads
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.threads == 0 {
            return;
        }
        let mut s = lock();
        s.reserved -= self.threads;
        s.holders -= 1;
        budget().freed.notify_all();
    }
}

/// Reserve *threads* (clamped to the budget), waiting until they fit. A
/// request never waits while nothing is reserved.
pub fn reserve(threads: usize) -> Reservation {
    if threads == 0 {
        return Reservation { threads: 0 };
    }
    let b = budget();
    let mut s = lock();
    let n = threads.min(s.total.max(1));
    while s.reserved > 0 && s.reserved + n > s.total {
        s = b.freed.wait(s).unwrap_or_else(|e| e.into_inner());
    }
    s.reserved += n;
    s.holders += 1;
    Reservation { threads: n }
}

/// [`reserve`] without waiting.
pub fn try_reserve(threads: usize) -> Option<Reservation> {
    if threads == 0 {
        return Some(Reservation { threads: 0 });
    }
    let mut s = lock();
    let n = threads.min(s.total.max(1));
    if s.reserved > 0 && s.reserved + n > s.total {
        return None;
    }
    s.reserved += n;
    s.holders += 1;
    Some(Reservation { threads: n })
}

/// The engine's pool: [`total`] threads, built at its first use. The
/// engine runs jobs in it ([`crate::Engine::run_parallel`], a single job
/// too), so a compiled-in kernel's parallel loops share it.
pub fn pool() -> &'static rayon::ThreadPool {
    static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(total())
            .thread_name(|i| format!("weave-engine-{i}"))
            .build()
            .expect("the engine's thread pool")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn reservations_wait_for_room_and_never_for_nothing() {
        let total = total();
        // Larger than the budget, alone: clamped, and granted at once.
        let big = reserve(total * 4);
        assert_eq!(big.threads(), total);
        assert!(try_reserve(1).is_none(), "the budget is spent");
        let granted = Arc::new(AtomicUsize::new(0));
        let g = granted.clone();
        let waiter = std::thread::spawn(move || {
            let r = reserve(1);
            g.store(r.threads(), Ordering::SeqCst);
        });
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(granted.load(Ordering::SeqCst), 0, "it waits while the budget is spent");
        drop(big);
        waiter.join().unwrap();
        assert_eq!(granted.load(Ordering::SeqCst), 1);
        assert_eq!(reserved(), 0);
        assert_eq!(pool().current_num_threads(), total);
    }
}

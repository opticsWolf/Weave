// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A fixed-size worker pool for jobs that must not spawn a thread each:
//! plugin RPC forwarding and cross-plugin control calls wait on a bounded
//! number of workers instead of letting concurrent requests grow threads.
//!
//! Trade-off: the queue is unbounded so submission never blocks the caller
//! (preventing control-loop stalls), but deep re-entrant cross-plugin call
//! chains that saturate all worker threads can deadlock if a queued callee
//! waits on the same pool as its caller.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};

struct State {
    queue: VecDeque<Box<dyn FnOnce() + Send + 'static>>,
}

pub(crate) struct WorkPool {
    shared: Arc<(Mutex<State>, Condvar)>,
    workers: usize,
}

impl WorkPool {
    pub(crate) fn new(name: &str, workers: usize) -> Self {
        let workers = workers.max(1);
        let shared = Arc::new((Mutex::new(State { queue: VecDeque::new() }), Condvar::new()));
        let mut live = 0;
        for index in 0..workers {
            let shared = shared.clone();
            let spawned = std::thread::Builder::new().name(format!("{name}-{index}")).spawn(move || {
                loop {
                    let job = {
                        let (lock, ready) = &*shared;
                        let mut state = lock.lock().unwrap_or_else(|error| error.into_inner());
                        while state.queue.is_empty() {
                            state = ready.wait(state).unwrap_or_else(|error| error.into_inner());
                        }
                        state.queue.pop_front()
                    };
                    if let Some(job) = job {
                        job();
                    }
                }
            });
            if spawned.is_ok() {
                live += 1;
            }
        }
        WorkPool { shared, workers: live }
    }

    /// Queue *job*; with no worker thread at all it runs here.
    pub(crate) fn spawn(&self, job: impl FnOnce() + Send + 'static) {
        if self.workers == 0 {
            job();
            return;
        }
        let (lock, ready) = &*self.shared;
        lock.lock().unwrap_or_else(|error| error.into_inner()).queue.push_back(Box::new(job));
        ready.notify_one();
    }
}

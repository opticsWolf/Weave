// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Demonstration node kinds for the weave-node SDK (P4).
//!
//! * `DemoGain`: an array times a gain.
//! * `DemoCounter`: keeps a running total in its saved state (state api 2;
//!   api 1 saved the bare number, which `migrate` reads).
//! * `DemoSpin`: a parallel workload on the thread allowance, which
//!   reports how many threads took part; it checks for cancellation and
//!   can be slowed down (`delay_ms`) for the reload tests.
//! * `DemoFail`: fails, panics or aborts on request.
//!
//! The same source builds to every provider: `cargo build` (compiled in),
//! `--features library` (a native library), `--features process --bin
//! demo-kernels-process` (a child process), `--target wasm32-wasip2` (a
//! component).

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rayon::prelude::*;
use weave_node::prelude::*;
use weave_node::json;

/// Multiplies a signal by a gain.
#[derive(Default, Node)]
#[node(kind = "DemoGain", class = "Demo", state_api = 1,
       example = r#"{"inputs": {"signal": [1.0, 2.0]}, "params": {"k": 3.0}, "outputs": {"out": [3.0, 6.0]}}"#)]
pub struct Gain {
    #[input(description = "The signal")]
    signal: Array,
    #[param(default = 2.0, min = -100.0, max = 100.0, step = 0.5, decimals = 2, label = "Gain")]
    k: f64,
    #[output]
    out: Array,
}

impl Compute for Gain {
    fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> {
        let x = self.signal.to_f64();
        let y: Vec<f64> = x.iter().map(|v| v * self.k).collect();
        self.out = Array::from_vec(y, self.signal.shape().to_vec()).map_err(|e| e.0)?;
        Ok(())
    }
}

/// A running total, kept in the node's saved state.
#[derive(Default, Node)]
#[node(kind = "DemoCounter", class = "Demo", state_api = 2, migrate = counter_migrate)]
pub struct Counter {
    #[input]
    x: Option<f64>,
    #[output]
    total: f64,
}

/// State api 1 saved the total as a bare number; api 2 saves `{"total": n}`.
fn counter_migrate(from_api: u32, state: &str) -> Result<String, String> {
    match from_api {
        2 => Ok(state.to_string()),
        1 => {
            let total: f64 = state.trim().parse().map_err(|e| format!("api 1 state {state:?}: {e}"))?;
            Ok(json!({"total": total}).to_string())
        }
        other => Err(format!("DemoCounter has no state api {other}")),
    }
}

impl Compute for Counter {
    fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> {
        let before = match ctx.state() {
            Some(s) => serde_total(s)?,
            None => 0.0,
        };
        self.total = before + self.x.unwrap_or(1.0);
        ctx.set_state(json!({"total": self.total}).to_string());
        Ok(())
    }
}

fn serde_total(state: &str) -> Result<f64, String> {
    let j: Json = weave_node::serde_json::from_str(state).map_err(|e| format!("state {state:?}: {e}"))?;
    j["total"].as_f64().ok_or_else(|| format!("state {state:?} has no total"))
}

/// Spreads work over the thread allowance.
#[derive(Default, Node)]
#[node(kind = "DemoSpin", class = "Demo", state_api = 1,
       example = r#"{"params": {"work": 60000000}, "tolerance": 1e-6}"#)]
pub struct Spin {
    #[param(default = 2_000_000, min = 1.0, max = 1.0e9, label = "Work")]
    work: i64,
    #[param(default = 0, min = 0.0, max = 60000.0, label = "Delay (ms)")]
    delay_ms: i64,
    #[param(default = 1, label = "Version")]
    tag: i64,
    #[output]
    sum: f64,
    #[output]
    threads: i64,
    #[output]
    allowance: i64,
    #[output]
    version: i64,
}

impl Compute for Spin {
    fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> {
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(self.delay_ms.max(0) as u64) {
            if ctx.cancelled() {
                return Err("cancelled".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let seen = Mutex::new(HashSet::new());
        let n = self.work.max(1) as u64;
        let chunks = (ctx.threads() as u64 * 8).max(1);
        let sum: f64 = ctx.pool().install(|| {
            (0..chunks)
                .into_par_iter()
                .map(|c| {
                    seen.lock().unwrap().insert(std::thread::current().id());
                    let (lo, hi) = (c * n / chunks, (c + 1) * n / chunks);
                    let mut s = 0.0f64;
                    for i in lo..hi {
                        s += ((i as f64) * 1e-6).sin().abs();
                    }
                    s
                })
                .sum()
        });
        self.sum = sum;
        self.threads = seen.into_inner().unwrap().len() as i64;
        self.allowance = ctx.threads() as i64;
        self.version = self.tag;
        ctx.status(&format!("{} threads", self.threads));
        Ok(())
    }
}

/// Fails on request: an error, a panic, or the whole process aborting
/// (which only a child process survives).
#[derive(Default, Node)]
#[node(kind = "DemoFail", class = "Demo")]
pub struct Fail {
    #[param(default = false)]
    panic: bool,
    #[param(default = false)]
    abort: bool,
    #[output]
    out: f64,
}

impl Compute for Fail {
    fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> {
        if self.abort {
            std::process::abort();
        }
        if self.panic {
            panic!("DemoFail was asked to panic");
        }
        Err("DemoFail was asked to fail".into())
    }
}

weave_node::export!(Gain, Counter, Spin, Fail);

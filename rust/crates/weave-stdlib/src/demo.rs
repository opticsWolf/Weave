// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The demo nodes: the countdown timer (`weave.library.countdown_timer`)
//! and the long task (`weave.library.long_task`).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Ui};
use weave_core::value::{Value, ValueMap};

use crate::{entry, get, out, py};

/// Python's `float(v)`, failing the node as V6's `ValueError` does.
fn float(v: &Value) -> Result<f64, KernelError> {
    py::float(v).map_err(KernelError::new)
}

// --- CountdownTimerNode ---------------------------------------------------

const TICK: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum State {
    #[default]
    Idle,
    Running,
    Paused,
}

struct TimerHooks(Arc<Mutex<State>>);
impl TimerHooks {
    fn get(&self) -> State {
        *self.0.lock().unwrap()
    }
    fn put(&self, s: State) {
        *self.0.lock().unwrap() = s;
    }
    /// `_sync`: the buttons and fields as the state wants them.
    fn sync(&self, ui: &mut Ui) {
        let state = self.get();
        let idle = state == State::Idle;
        ui.set_enabled("btn_stop", !idle);
        ui.set_enabled("duration", idle);
        match state {
            State::Idle => {
                ui.set_label("btn_start_pause", "Start");
                ui.display("progress_bar", Value::Float(0.0));
            }
            State::Running => ui.set_label("btn_start_pause", "Pause"),
            State::Paused => {
                ui.set_label("btn_start_pause", "Play");
                ui.display("status_text", Value::str("Paused"));
            }
        }
    }
}
impl Hooks for TimerHooks {
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        match (name, self.get()) {
            ("btn_start_pause", State::Idle) => {
                self.put(State::Running);
                self.sync(ui);
                ui.execute();
            }
            ("btn_start_pause", State::Running) => {
                self.put(State::Paused);
                self.sync(ui);
                ui.set_busy(false);
            }
            ("btn_start_pause", State::Paused) => {
                self.put(State::Running);
                self.sync(ui);
                ui.set_busy(true);
            }
            ("btn_stop", State::Running | State::Paused) => {
                self.put(State::Idle);
                self.sync(ui);
                ui.set_busy(false);
                ui.execute();
            }
            _ => {}
        }
        Ok(())
    }
    fn on_finished(&self, ui: &mut Ui) -> Result<(), KernelError> {
        if self.get() == State::Running && py::truthy(&ui.cached("finished")) {
            self.put(State::Idle);
            ui.display("status_text", Value::str("Finished ✓"));
            ui.display("progress_bar", Value::Float(1.0));
            self.sync(ui);
        }
        Ok(())
    }
    fn wants_finished(&self) -> bool {
        true
    }
}

/// `_format_time`: `MM:SS.ss left`.
fn format_time(seconds: f64) -> String {
    let mins = (seconds as i64) / 60;
    let secs = seconds.rem_euclid(60.0);
    format!("{mins:02}:{secs:05.2} left")
}

/// `CountdownTimerNode`: start, pause and stop a timer that streams its
/// remaining time and progress while it runs.
#[derive(Default)]
pub struct CountdownTimer {
    state: Arc<Mutex<State>>,
}
impl Kernel for CountdownTimer {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let duration = match inputs.get("duration") {
            Some(v) => float(v)?,
            None => 10.0,
        };
        let mut elapsed = 0.0;
        let mut last = Instant::now();
        loop {
            if ctx.is_cancelled() {
                return Ok(KernelOutput::Map(ValueMap::new()));
            }
            let state = *self.state.lock().unwrap();
            if state == State::Idle {
                ctx.stream("progress", Value::Float(0.0));
                ctx.stream("finished", Value::Bool(false));
                return out([
                    ("remaining", Value::Float(duration)),
                    ("progress", Value::Float(0.0)),
                    ("finished", Value::Bool(false)),
                ]);
            }
            let now = Instant::now();
            let delta = (now - last).as_secs_f64();
            last = now;
            if state == State::Running {
                elapsed += delta;
                let remaining = (duration - elapsed).max(0.0);
                let progress = if duration > 0.0 { (elapsed / duration).min(1.0) } else { 1.0 };
                ctx.stream("remaining", Value::Float(remaining));
                ctx.stream("progress", Value::Float(progress));
                ctx.stream("finished", Value::Bool(false));
                ctx.display("status_text", Value::str(format_time(remaining)));
                ctx.display("progress_bar", Value::Float(progress));
                if elapsed >= duration {
                    ctx.stream("finished", Value::Bool(true));
                    return out([
                        ("remaining", Value::Float(0.0)),
                        ("progress", Value::Float(1.0)),
                        ("finished", Value::Bool(true)),
                    ]);
                }
            }
            std::thread::sleep(TICK);
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(TimerHooks(self.state.clone())))
    }
}

// --- LongRunningTaskNode --------------------------------------------------

/// `LongRunningTaskNode`: sleeps for a while, reporting progress, then
/// passes its input through (or fails on purpose).
#[derive(Default)]
pub struct LongRunningTask;
impl Kernel for LongRunningTask {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let raw = get(inputs, "duration_s");
        let duration = if py::truthy(raw) { float(raw)? } else { 5.0 }.max(0.1);
        let respect_cancel = inputs.get("respect_cancel").is_none_or(py::truthy);
        let fail_at_end = inputs.get("fail_at_end").is_some_and(py::truthy);
        let payload = get(inputs, "in").clone();

        ctx.display("status_text", Value::str("Running…"));
        let start = Instant::now();
        let mut elapsed = 0.0;
        while elapsed < duration {
            if respect_cancel && ctx.is_cancelled() {
                ctx.display("status_text", Value::str("Cancelled ✕"));
                return Ok(KernelOutput::Map(ValueMap::new()));
            }
            std::thread::sleep(TICK);
            elapsed = start.elapsed().as_secs_f64();
            let fraction = (elapsed / duration).min(1.0);
            ctx.progress((fraction * 100.0) as i32);
            ctx.display("progress", Value::Float(fraction));
        }
        ctx.progress(100);
        ctx.display("progress", Value::Float(1.0));
        if fail_at_end {
            ctx.display("status_text", Value::str("Failed ⚠"));
            return Err(KernelError::new(format!(
                "LongRunningTaskNode: intentional failure after {duration:.1}s"
            )));
        }
        ctx.display("status_text", Value::str("Done ✓"));
        let elapsed = (elapsed * 1000.0).round_ties_even() / 1000.0;
        out([("out", payload), ("elapsed", Value::Float(elapsed))])
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![
        entry::<CountdownTimer>("CountdownTimerNode"),
        entry::<LongRunningTask>("LongRunningTaskNode"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_left_reads_as_v6() {
        assert_eq!(format_time(75.5), "01:15.50 left");
        assert_eq!(format_time(3.256), "00:03.26 left");
    }
}

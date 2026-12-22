// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

use super::{Frame, wire};
use crate::kernel::from_sdk;
use std::time::{Duration, Instant};
use weave_core::Value;
use weave_core::node::{DetachedOutcome, KernelError, LiveHandle};
use weave_protocol::Value as SdkValue;

const TEXT_INTERVAL: Duration = Duration::from_nanos(33_333_334);

#[derive(PartialEq, Eq)]
enum Target {
    Display(String),
    Stream(String),
}

impl Target {
    fn send(self, live: &LiveHandle, value: Value) {
        match self {
            Self::Display(name) => live.display(&name, value),
            Self::Stream(port) => live.stream(&port, value),
        };
    }
}

pub(super) struct Detached {
    live: LiveHandle,
    pending: Vec<(Target, SdkValue)>,
    pulses: Vec<(String, Value)>,
    ending: Option<DetachedOutcome>,
    next_text: Instant,
}

impl Detached {
    pub(super) fn new(live: LiveHandle, now: Instant) -> Self {
        Self { live, pending: Vec::new(), pulses: Vec::new(), ending: None, next_text: now + TEXT_INTERVAL }
    }

    pub(super) fn receive(&mut self, (header, bytes): Frame) -> Result<(), String> {
        if self.ending.is_some() {
            return Ok(());
        }
        let name = |field: &str| header[field].as_str().unwrap_or("").to_string();
        match header["op"].as_str() {
            Some("display" | "stream") => {
                let target = if header["op"] == "display" {
                    Target::Display(name("name"))
                } else {
                    Target::Stream(name("port"))
                };
                let value = wire::read_value(&header["value"], &bytes)?;
                self.push(target, value);
            }
            Some("progress") => {
                if let Some(message) = header["message"].as_str() {
                    // Keep older coalesced text ahead of this status: flush
                    // it first so it cannot arrive later and overwrite the
                    // newer progress message.
                    for (target, value) in self.pending.drain(..) {
                        target.send(&self.live, from_sdk(value));
                    }
                    self.live.display("status", Value::str(message));
                }
                let done = header["done"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0);
                self.live.progress((done * 100.0).round() as i32);
            }
            Some("pulse") => self.pulses.push((name("port"), Value::Bool(true))),
            Some("finished") => {
                self.ending =
                    Some(if let Some(error) = header.get("error").filter(|error| !error.is_null()) {
                        let code = error["code"].as_str().unwrap_or("failed");
                        let message = error["message"].as_str().unwrap_or("plugin compute failed");
                        DetachedOutcome::failed(&KernelError::new(format!("{code}: {message}")))
                    } else {
                        DetachedOutcome::Complete {
                            outputs: wire::read_values(&header["outputs"], &bytes)?
                                .into_iter()
                                .map(|(name, value)| (name, from_sdk(value)))
                                .collect(),
                            pulses: std::mem::take(&mut self.pulses),
                            displays: Vec::new(),
                            state: None,
                        }
                    });
            }
            _ => {}
        }
        Ok(())
    }

    fn push(&mut self, target: Target, value: SdkValue) {
        if let SdkValue::Text(text) = &value {
            if let Some((_, SdkValue::Text(previous))) =
                self.pending.iter_mut().rev().find(|(at, _)| *at == target)
            {
                previous.push_str(text);
                return;
            }
        } else if self.pending.is_empty() {
            target.send(&self.live, from_sdk(value));
            return;
        }
        self.pending.push((target, value));
    }

    pub(super) fn fail(&mut self, message: impl Into<String>) {
        self.ending.get_or_insert_with(|| DetachedOutcome::failed(&KernelError::new(message)));
    }

    /// False once this run's terminal effect has been delivered.
    pub(super) fn tick(&mut self, now: Instant) -> bool {
        if !self.pending.is_empty() && now >= self.next_text {
            for (target, value) in self.pending.drain(..) {
                target.send(&self.live, from_sdk(value));
            }
            self.next_text = now + TEXT_INTERVAL;
        }
        if let Some(ending) = self.ending.take_if(|_| self.pending.is_empty()) {
            self.live.finish(ending);
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use weave_core::NodeId;
    use weave_core::node::LiveEffect;

    #[test]
    fn progress_flushes_older_coalesced_text_before_the_new_status() {
        use serde_json::json;
        let (tx, rx) = mpsc::channel();
        let now = Instant::now();
        let mut run = Detached::new(LiveHandle::new(NodeId(1), 1, tx), now);
        run.push(Target::Display("status".into()), SdkValue::Text("old".into()));
        run.receive((json!({"op":"progress","done":0.5,"message":"new"}), Vec::new())).unwrap();
        let frames: Vec<_> = rx.try_iter().collect();
        assert_eq!(frames.len(), 3, "{frames:?}");
        assert_eq!(frames[0].effect, LiveEffect::Display { name: "status".into(), value: Value::str("old") });
        assert_eq!(frames[1].effect, LiveEffect::Display { name: "status".into(), value: Value::str("new") });
        assert_eq!(frames[2].effect, LiveEffect::Progress { percent: 50 });
        assert!(run.pending.is_empty(), "the old text was flushed before the new status");
    }

    #[test]
    fn a_finished_frame_with_a_null_error_is_complete() {
        use serde_json::json;
        let (tx, _rx) = mpsc::channel();
        let now = Instant::now();
        let mut run = Detached::new(LiveHandle::new(NodeId(1), 1, tx), now);
        run.receive((json!({"op":"finished","outputs":[],"error":null}), Vec::new())).unwrap();
        assert!(matches!(run.ending.as_ref(), Some(DetachedOutcome::Complete { .. })), "{:?}", run.ending);
    }

    #[test]
    fn text_flush_respects_the_interval_even_at_completion() {
        let (tx, rx) = mpsc::channel();
        let now = Instant::now();
        let mut run = Detached::new(LiveHandle::new(NodeId(1), 1, tx), now);
        run.push(Target::Stream("text".into()), SdkValue::Text("one".into()));
        assert!(run.tick(now + TEXT_INTERVAL - Duration::from_nanos(1)));
        assert!(rx.try_recv().is_err());
        assert!(run.tick(now + TEXT_INTERVAL));
        assert!(matches!(rx.try_recv().unwrap().effect, LiveEffect::Stream { .. }));
        run.push(Target::Stream("text".into()), SdkValue::Text("two".into()));
        run.fail("done");
        assert!(run.tick(now + TEXT_INTERVAL));
        assert!(rx.try_recv().is_err());
        assert!(!run.tick(now + 2 * TEXT_INTERVAL));
        assert!(matches!(rx.try_recv().unwrap().effect, LiveEffect::Stream { .. }));
        assert!(matches!(rx.try_recv().unwrap().effect, LiveEffect::Complete(_)));
    }
}

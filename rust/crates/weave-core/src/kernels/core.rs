// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Kernels every graph needs.

use crate::kernels::Entry;
use crate::node::{Context, Kernel, KernelError, KernelOutput, NodeSpec, Role};
use crate::value::{Value, ValueMap};

/// A plain `HeadlessNode`'s default compute: emit the values set with
/// `set_output` (saved as `source_values`).  Its ports come from the
/// graph file, so it has no fixed spec.
#[derive(Default)]
pub struct Source {
    pub values: ValueMap,
}

impl Kernel for Source {
    fn compute(&mut self, _inputs: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        Ok(KernelOutput::Map(self.values.clone()))
    }
    fn get_state(&self) -> Value {
        Value::map(self.values.clone())
    }
    fn set_state(&mut self, state: &Value) {
        if let Value::Map(m) = state {
            self.values = (**m).clone();
        }
    }
}

/// Emits its `value` parameter.
pub struct Constant;

impl Kernel for Constant {
    fn compute(&mut self, inputs: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        Ok(KernelOutput::Scalar(inputs.get("value").cloned().unwrap_or_default()))
    }
}

/// CPU-bound work for benchmarks: `sum(sin(x + i * 1e-6) for i in range(n))`.
/// Polls cancellation every 65k steps.
pub struct BusyWork;

impl Kernel for BusyWork {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let x = inputs.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let n = match inputs.get("iterations") {
            Some(Value::Int(n)) => (*n).max(0) as u64,
            Some(v) => v.as_f64().unwrap_or(0.0).max(0.0) as u64,
            None => 0,
        };
        let mut total = 0.0;
        for i in 0..n {
            if i & 0xFFFF == 0 && ctx.is_cancelled() {
                return Err(KernelError::new("cancelled"));
            }
            total += (x + i as f64 * 1e-6).sin();
        }
        Ok(KernelOutput::Scalar(Value::Float(total)))
    }
}

/// A diagnostic node that takes `duration_s` to pass `in` through: for
/// checking background evaluation, cancellation and failures by hand. The
/// native twin of Python's `LongRunningTaskNode` (no live progress: a
/// native kernel's effects land when it finishes).
pub struct SlowTask;

impl Kernel for SlowTask {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let duration = inputs.get("duration_s").and_then(Value::as_f64).unwrap_or(3.0).max(0.0);
        let respect_cancel = inputs.get("respect_cancel") != Some(&Value::Bool(false));
        let fail = inputs.get("fail_at_end") == Some(&Value::Bool(true));
        let start = std::time::Instant::now();
        while start.elapsed().as_secs_f64() < duration {
            if respect_cancel && ctx.is_cancelled() {
                return Err(KernelError::new("cancelled"));
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let elapsed = (start.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
        if fail {
            ctx.display("status_text", Value::str("Failed"));
            return Err(KernelError::new(format!("SlowTask: intentional failure after {duration:.1}s")));
        }
        ctx.display("status_text", Value::str(format!("Done in {elapsed:.2} s")));
        let mut out = ValueMap::new();
        out.insert("out".into(), inputs.get("in").cloned().unwrap_or_default());
        out.insert("elapsed".into(), Value::Float(elapsed));
        Ok(KernelOutput::Map(out))
    }
}

pub fn entries() -> Vec<Entry> {
    vec![
        Entry {
            kind: "weave.core.constant",
            spec: NodeSpec::new("Constant").output("out", "any").param("value", Role::Internal, Value::None),
            make: || Box::new(Constant),
        },
        Entry {
            kind: "weave.demo.busy",
            spec: NodeSpec::new("BusyWork")
                .input("x", "float")
                .output("result", "float")
                .param("x", Role::Bidirectional, 0.0)
                .param("iterations", Role::Internal, Value::Int(1_000_000)),
            make: || Box::new(BusyWork),
        },
        Entry {
            kind: "weave.demo.slow",
            spec: NodeSpec::new("SlowTask")
                .input("in", "any")
                .output("out", "any")
                .output("elapsed", "float")
                .param("duration_s", Role::Internal, Value::Float(3.0))
                .param("respect_cancel", Role::Internal, Value::Bool(true))
                .param("fail_at_end", Role::Internal, Value::Bool(false))
                .param("status_text", Role::Display, Value::str("Idle")),
            make: || Box::new(SlowTask),
        },
    ]
}

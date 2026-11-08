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
    ]
}

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Kernels every graph needs.

use serde_json::json;

use crate::declaration::{ControlDecl, Declaration, Meta, PortDecl, FORMAT};
use crate::kernels::Entry;
use crate::node::{Context, Kernel, KernelError, KernelOutput};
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
/// native twin of Python's `LongRunningTaskNode`, emitting live progress
/// and `status_text` display updates during compute.
pub struct SlowTask;

impl Kernel for SlowTask {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let duration = inputs.get("duration_s").and_then(Value::as_f64).unwrap_or(3.0).max(0.0);
        let respect_cancel = inputs.get("respect_cancel") != Some(&Value::Bool(false));
        let fail = inputs.get("fail_at_end") == Some(&Value::Bool(true));
        let start = std::time::Instant::now();
        if duration > 0.0 {
            ctx.progress(0);
            ctx.display("status_text", Value::str("Running 0%"));
        }
        while start.elapsed().as_secs_f64() < duration {
            if respect_cancel && ctx.is_cancelled() {
                return Err(KernelError::new("cancelled"));
            }
            let elapsed_s = start.elapsed().as_secs_f64();
            let remaining = (duration - elapsed_s).max(0.0);
            let step = std::time::Duration::from_secs_f64(remaining.min(0.015));
            if !step.is_zero() {
                std::thread::sleep(step);
            }
            if respect_cancel && ctx.is_cancelled() {
                return Err(KernelError::new("cancelled"));
            }
            let elapsed_s = start.elapsed().as_secs_f64();
            let pct = ((elapsed_s / duration) * 100.0).clamp(1.0, 99.0).round() as i32;
            ctx.progress(pct);
            ctx.display(
                "status_text",
                Value::str(format!("Running {pct}% ({elapsed_s:.2}/{duration:.2} s)")),
            );
        }
        let elapsed = (start.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
        if fail {
            if duration > 0.0 {
                ctx.progress(99);
            }
            ctx.display("status_text", Value::str("Failed"));
            return Err(KernelError::new(format!("SlowTask: intentional failure after {duration:.1}s")));
        }
        ctx.progress(100);
        ctx.display("status_text", Value::str(format!("Done in {elapsed:.2} s")));
        let mut out = ValueMap::new();
        out.insert("out".into(), inputs.get("in").cloned().unwrap_or_default());
        out.insert("elapsed".into(), Value::Float(elapsed));
        Ok(KernelOutput::Map(out))
    }
}

fn native_decl(
    kind_name: &str,
    catalog_kind: &str,
    meta: Meta,
    inputs: Vec<PortDecl>,
    outputs: Vec<PortDecl>,
    controls: Vec<ControlDecl>,
) -> Declaration {
    Declaration {
        format: FORMAT.into(),
        kind: kind_name.into(),
        module: catalog_kind.into(),
        language: "rust".into(),
        provider: "native".into(),
        source: "native".into(),
        meta,
        execution: "native".into(),
        inputs,
        outputs,
        controls,
        native_kernel: Some(catalog_kind.into()),
        ..Default::default()
    }
}

fn port(name: &str, datatype: &str) -> PortDecl {
    PortDecl { name: name.into(), datatype: datatype.into(), description: String::new() }
}

pub fn entries() -> Vec<Entry> {
    vec![
        Entry::new(
            "weave.core.constant",
            native_decl(
                "Constant",
                "weave.core.constant",
                Meta {
                    name: Some("Constant".into()),
                    title: Some("Constant".into()),
                    class: Some("Basic".into()),
                    subclass: Some("Values".into()),
                    description: Some("Emits a constant value".into()),
                    tags: vec!["core".into(), "constant".into(), "value".into()],
                    ..Default::default()
                },
                vec![],
                vec![port("out", "any")],
                vec![ControlDecl {
                    kind: "widget".into(),
                    name: Some("value".into()),
                    label: Some("Value".into()),
                    description: Some(String::new()),
                    role: Some("INTERNAL".into()),
                    datatype: Some("any".into()),
                    persisted: Some(true),
                    default: Some(serde_json::Value::Null),
                    widget_class: Some("native value".into()),
                    ..Default::default()
                }],
            ),
            || Box::new(Constant),
        ),
        Entry::new(
            "weave.demo.busy",
            native_decl(
                "BusyWork",
                "weave.demo.busy",
                Meta {
                    name: Some("Busy Work".into()),
                    title: Some("BusyWork".into()),
                    class: Some("Demo".into()),
                    subclass: Some("Benchmark".into()),
                    description: Some("CPU-bound benchmark kernel".into()),
                    tags: vec!["demo".into(), "benchmark".into(), "cpu".into()],
                    ..Default::default()
                },
                vec![port("x", "float")],
                vec![port("result", "float")],
                vec![
                    ControlDecl {
                        kind: "float".into(),
                        name: Some("x".into()),
                        label: Some("X".into()),
                        description: Some(String::new()),
                        role: Some("BIDIRECTIONAL".into()),
                        datatype: Some("float".into()),
                        persisted: Some(true),
                        default: Some(json!(0.0)),
                        minimum: Some(-1e12),
                        maximum: Some(1e12),
                        step: Some(1.0),
                        decimals: Some(6),
                        suffix: Some(String::new()),
                        debounce_ms: Some(0),
                        ..Default::default()
                    },
                    ControlDecl {
                        kind: "int".into(),
                        name: Some("iterations".into()),
                        label: Some("Iterations".into()),
                        description: Some(String::new()),
                        role: Some("INTERNAL".into()),
                        datatype: Some("int".into()),
                        persisted: Some(true),
                        default: Some(json!(1_000_000)),
                        minimum: Some(0.0),
                        maximum: Some(2_147_483_647.0),
                        step: Some(1000.0),
                        suffix: Some(String::new()),
                        debounce_ms: Some(0),
                        ..Default::default()
                    },
                ],
            ),
            || Box::new(BusyWork),
        ),
        Entry::new(
            "weave.demo.slow",
            native_decl(
                "SlowTask",
                "weave.demo.slow",
                Meta {
                    name: Some("Slow Task".into()),
                    title: Some("SlowTask".into()),
                    class: Some("Demo".into()),
                    subclass: Some("Utility".into()),
                    description: Some(
                        "Diagnostic node: configurable-duration compute with optional cancel-ignoring and optional failure."
                            .into(),
                    ),
                    tags: vec![
                        "test".into(),
                        "diagnostic".into(),
                        "long".into(),
                        "fence".into(),
                        "cancel".into(),
                    ],
                    icon: Some("stopwatch".into()),
                    ..Default::default()
                },
                vec![port("in", "any")],
                vec![port("out", "any"), port("elapsed", "float")],
                vec![
                    ControlDecl {
                        kind: "float".into(),
                        name: Some("duration_s".into()),
                        label: Some("Duration".into()),
                        description: Some(String::new()),
                        role: Some("INTERNAL".into()),
                        datatype: Some("float".into()),
                        persisted: Some(true),
                        default: Some(json!(3.0)),
                        minimum: Some(0.1),
                        maximum: Some(3600.0),
                        step: Some(1.0),
                        decimals: Some(1),
                        suffix: Some(" s".into()),
                        debounce_ms: Some(300),
                        ..Default::default()
                    },
                    ControlDecl {
                        kind: "bool".into(),
                        name: Some("respect_cancel".into()),
                        label: Some(String::new()),
                        description: Some(
                            "OFF simulates a rude compute that never polls is_cancelled() and holds its fence token for the full duration."
                                .into(),
                        ),
                        role: Some("INTERNAL".into()),
                        datatype: Some("bool".into()),
                        persisted: Some(true),
                        default: Some(json!(true)),
                        text: Some("Respect cancel requests".into()),
                        debounce_ms: Some(0),
                        ..Default::default()
                    },
                    ControlDecl {
                        kind: "bool".into(),
                        name: Some("fail_at_end".into()),
                        label: Some(String::new()),
                        description: Some(
                            "Raise an error when the run completes, to exercise node_error / last_error handling."
                                .into(),
                        ),
                        role: Some("INTERNAL".into()),
                        datatype: Some("bool".into()),
                        persisted: Some(true),
                        default: Some(json!(false)),
                        text: Some("Fail at end".into()),
                        debounce_ms: Some(0),
                        ..Default::default()
                    },
                    ControlDecl { kind: "separator".into(), ..Default::default() },
                    ControlDecl {
                        kind: "display".into(),
                        name: Some("status_text".into()),
                        label: Some("Status".into()),
                        description: Some(String::new()),
                        role: Some("DISPLAY".into()),
                        datatype: Some("string".into()),
                        persisted: Some(false),
                        default: Some(json!("Idle")),
                        muted: Some(false),
                        ..Default::default()
                    },
                    ControlDecl {
                        kind: "progress".into(),
                        name: Some("progress".into()),
                        label: None,
                        description: Some(String::new()),
                        role: Some("DISPLAY".into()),
                        datatype: Some("float".into()),
                        persisted: Some(false),
                        default: Some(json!(0.0)),
                        ..Default::default()
                    },
                ],
            ),
            || Box::new(SlowTask),
        ),
    ]
}

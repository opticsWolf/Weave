// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The conformance lint: `weave-lint` tier 2 (manifest, "The linter in
//! three tiers").
//!
//! It tests the built artefact, not its source, so the source language
//! does not matter: a WASM component, a native library or a child process
//! is started in a harness, and each kind's declared examples
//! (`{"inputs": ..., "params": ..., "outputs": ..., "tolerance": ...}`)
//! are run. A run checks that
//!
//! * the example computes (`WL200`) and gives the outputs it declares, within
//!   the tolerance (`WL201`);
//! * every output is its port's type (`WL202`), and the outputs are the
//!   declared ones (`WL203`);
//! * repeated runs agree within the tolerance (`WL204`; rayon's parallel
//!   sums may differ in the last bits, so the tolerance is a declared
//!   number, not zero);
//! * it stays within the time budget (`WL205`), and a WASM component within
//!   its memory (`WL206`) and fuel (`WL207`) budgets;
//! * it stops once cancelled (`WL208`): a kernel still running a grace
//!   period after the host said so is reported (a WASM component is
//!   stopped by the host's epoch deadline whatever it does);
//! * it uses no capability its set was not granted (`WL209`: a WASM
//!   component's refused network uses are counted; a native library or a
//!   process is not sandboxed, so it is reported as unchecked).
//!
//! Before it starts anything it asks the question a *host* asks of a set:
//! whether the `weave` range the manifest names includes this Weave
//! (`WL305`). A set naming another Weave is refused here, in the same words
//! a host refuses it with, rather than conformed green and then refused on
//! load (N17).
//!
//! Every finding is the shared findings record, as tier 1's.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};
use weave_core::declaration::Declaration;
use weave_lint::{Finding, Severity};
use weave_plugin::Component;
#[cfg(feature = "wasm")]
use weave_plugin::ProviderKind;
use weave_protocol::{FromValue, HookKind, Host, Value};

use crate::backend::Backend;

/// Every rule of tier 2.
pub const RULES: &[(&str, Severity, &str)] = &[
    ("WL200", Severity::Error, "a declared example does not compute"),
    ("WL201", Severity::Error, "an example's output differs from the one it declares"),
    ("WL202", Severity::Error, "an output's value is not its port's type"),
    ("WL203", Severity::Warning, "a declared output is missing, or an output is not declared"),
    ("WL204", Severity::Error, "repeated runs of an example disagree beyond the tolerance"),
    ("WL205", Severity::Error, "an evaluation exceeded the time budget"),
    ("WL206", Severity::Error, "an evaluation exceeded the memory budget"),
    ("WL207", Severity::Error, "an evaluation exceeded the fuel budget"),
    ("WL208", Severity::Error, "an evaluation kept running after it was cancelled"),
    ("WL209", Severity::Error, "a capability used that the set was not granted"),
    ("WL210", Severity::Info, "what an example cost (time; fuel for a WASM component)"),
    ("WL211", Severity::Info, "a kind declares no examples, so nothing of it ran"),
    (
        "WL212",
        Severity::Error,
        "a dynamic node's facts or structure hook failed or returned an invalid shape",
    ),
    ("WL213", Severity::Error, "a node's lifecycle or action hook failed"),
    // `prove` (a candidate set against a reference) and `bench`.
    ("WL214", Severity::Error, "the candidate's output differs from the reference's on a case"),
    ("WL215", Severity::Error, "a case computes on one side and fails on the other"),
    (
        "WL216",
        Severity::Warning,
        "a candidate kind has no counterpart in the reference, or no case to compare",
    ),
    ("WL217", Severity::Info, "what a kind's example costs over repeated runs"),
];

/// The harness's budgets.
#[derive(Clone, Debug)]
pub struct Options {
    /// Runs of each example (the determinism check compares them).
    pub runs: usize,
    /// Tolerance for numbers where an example declares none.
    pub tolerance: f64,
    /// Wall time per evaluation.
    pub time: Duration,
    /// Linear memory per WASM instance, bytes.
    pub memory: usize,
    /// Fuel per WASM evaluation.
    pub fuel: Option<u64>,
    /// The cancellation check: cancel this long into an evaluation, and
    /// allow this long for it to stop.
    pub cancel_after: Duration,
    pub cancel_grace: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            runs: 3,
            tolerance: 1e-12,
            time: Duration::from_secs(10),
            memory: 1 << 30,
            fuel: Some(10_000_000_000),
            cancel_after: Duration::from_millis(100),
            cancel_grace: Duration::from_millis(500),
        }
    }
}

pub(crate) fn finding(rule: &str, plugin: &str, kind: &str, location: &str, message: String) -> Finding {
    let severity = RULES.iter().find(|r| r.0 == rule).map(|r| r.1).unwrap_or(Severity::Error);
    Finding {
        rule: rule.into(),
        severity,
        plugin: plugin.into(),
        kind: kind.into(),
        location: location.into(),
        message,
        fix: None,
    }
}

/// A host for the harness: records cancel flag and 1.3 readout/stream/pulse calls.
struct HarnessHost {
    cancel: Arc<AtomicBool>,
    displays: Vec<(String, Value)>,
    streams: Vec<(String, Value)>,
    pulses: Vec<String>,
}

impl HarnessHost {
    fn new(cancel: Arc<AtomicBool>) -> Self {
        HarnessHost { cancel, displays: Vec::new(), streams: Vec::new(), pulses: Vec::new() }
    }
}

impl Host for HarnessHost {
    fn status(&mut self, text: &str) {
        self.displays.push(("status".into(), Value::Text(text.to_string())));
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    fn display(&mut self, name: &str, value: &Value) {
        self.displays.push((name.to_string(), value.clone()));
    }
    fn progress_labeled(&mut self, _done: f32, message: Option<&str>) {
        if let Some(m) = message.filter(|s| !s.is_empty()) {
            self.displays.push(("status".into(), Value::Text(m.to_string())));
        }
    }
    fn stream(&mut self, port: &str, value: &Value) {
        self.streams.push((port.to_string(), value.clone()));
    }
    fn pulse(&mut self, port: &str) {
        self.pulses.push(port.to_string());
    }
}

pub(crate) enum Ran {
    Done(Result<Vec<(String, Value)>, String>, Duration, Vec<(String, Value)>),
    /// Still running at the deadline (the thread is left to finish).
    Overran,
}

/// One evaluation on a thread of its own, waited for up to *limit*. With
/// *cancel_at*, the host reports a cancellation from then on.
pub(crate) fn run_once(
    backend: &Arc<dyn Backend>,
    kind: &str,
    inputs: &[(String, Value)],
    params: &serde_json::Map<String, Json>,
    limit: Duration,
    cancel_at: Option<Duration>,
) -> (Ran, Option<Instant>) {
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let (b, k, i, p, c) =
        (backend.clone(), kind.to_string(), inputs.to_vec(), params.clone(), cancel.clone());
    let started = Instant::now();
    std::thread::spawn(move || {
        let mut host = HarnessHost::new(c);
        let t = Instant::now();
        let out = b.compute(&k, i, p, None, &mut host);
        let _ = tx.send((out, t.elapsed(), host.displays));
    });
    let mut cancelled_at = None;
    if let Some(after) = cancel_at {
        match rx.recv_timeout(after) {
            Ok((out, took, displays)) => return (Ran::Done(out, took, displays), None),
            Err(_) => {
                cancel.store(true, Ordering::Relaxed);
                cancelled_at = Some(Instant::now());
            }
        }
    }
    let left = limit.saturating_sub(started.elapsed());
    match rx.recv_timeout(left) {
        Ok((out, took, displays)) => (Ran::Done(out, took, displays), cancelled_at),
        Err(_) => (Ran::Overran, cancelled_at),
    }
}

/// An example's input values, by the declaration's ports.
pub(crate) fn example_inputs(decl: &Declaration, example: &Json) -> Vec<(String, Value)> {
    decl.inputs
        .iter()
        .map(|p| {
            let j = example["inputs"].get(&p.name).cloned().unwrap_or(Json::Null);
            let v = Value::from_json(j);
            let v = if p.datatype.eq_ignore_ascii_case("ndarray") {
                weave_array::Array::from_value(&v).map(Value::Array).unwrap_or(v)
            } else {
                v
            };
            (p.name.clone(), v)
        })
        .collect()
}

fn type_ok(datatype: &str, v: &Value) -> bool {
    match (datatype.to_ascii_lowercase().as_str(), v) {
        (_, Value::None) => true,
        ("float" | "number", Value::Float(_) | Value::Int(_)) => true,
        ("int", Value::Int(_)) => true,
        ("bool", Value::Bool(_)) => true,
        ("string" | "str" | "text", Value::Text(_)) => true,
        ("ndarray", Value::Array(_)) => true,
        ("json" | "dict" | "list", Value::Json(_) | Value::Array(_)) => true,
        (
            "float" | "number" | "int" | "bool" | "string" | "str" | "text" | "ndarray" | "json" | "dict"
            | "list",
            _,
        ) => false,
        _ => true,
    }
}

/// Numbers, arrays and lists as flat numbers, for comparing.
pub(crate) fn numbers(v: &Value) -> Option<(Vec<usize>, Vec<f64>)> {
    match v {
        Value::Float(f) => Some((vec![], vec![*f])),
        Value::Int(i) => Some((vec![], vec![*i as f64])),
        Value::Array(a) if !a.dtype().is_complex() => Some((a.shape().to_vec(), a.to_f64())),
        Value::Json(j @ Json::Array(_)) => {
            let a = weave_array::Array::from_value(&Value::Json(j.clone())).ok()?;
            Some((a.shape().to_vec(), a.to_f64()))
        }
        _ => None,
    }
}

/// How far apart two values are (`None`: not comparable as numbers, and
/// unequal).
pub(crate) fn distance(a: &Value, b: &Value) -> Option<f64> {
    match (numbers(a), numbers(b)) {
        (Some((sa, va)), Some((sb, vb))) => {
            let shape_ok = sa == sb
                || (sa.iter().product::<usize>() == sb.iter().product::<usize>() && va.len() == vb.len());
            if !shape_ok {
                return None;
            }
            Some(va.iter().zip(&vb).fold(0.0f64, |m, (x, y)| {
                if x.is_nan() && y.is_nan() {
                    m
                } else {
                    m.max((x - y).abs())
                }
            }))
        }
        _ => (a.to_json() == b.to_json()).then_some(0.0),
    }
}

pub(crate) fn short(v: &Value) -> String {
    let t = v.to_json().to_string();
    if t.len() > 80 {
        format!("{}...", &t[..77])
    } else {
        t
    }
}

fn trap_rule(message: &str) -> Option<&'static str> {
    if message.contains("time budget exceeded") {
        Some("WL205")
    } else if message.contains("memory budget exceeded") {
        Some("WL206")
    } else if message.contains("fuel budget exceeded") {
        Some("WL207")
    } else {
        None
    }
}

fn structure_key_values(decl: &Declaration, example: Option<&Json>) -> Vec<(String, Value)> {
    decl.structure
        .keys
        .iter()
        .map(|key| {
            let from_ex = example.and_then(|ex| {
                ex.get("inputs")
                    .and_then(|m| m.get(key))
                    .or_else(|| ex.get("params").and_then(|m| m.get(key)))
            });
            let json = from_ex.cloned().unwrap_or_else(|| {
                decl.controls
                    .iter()
                    .find(|c| c.name.as_deref() == Some(key.as_str()))
                    .and_then(|c| c.default.clone())
                    .unwrap_or(Json::Null)
            });
            (key.clone(), Value::from_json(json))
        })
        .collect()
}

/// The shape a dynamic kind takes for *example*'s structure keys (`None`
/// for a static kind, or when its hooks fail: the caller falls back).
pub(crate) fn shaped_for(
    backend: &Arc<dyn Backend>,
    decl: &Declaration,
    example: &Json,
) -> Option<Declaration> {
    if !(backend.supports_hooks() && decl.structure.dynamic) {
        return None;
    }
    let key_vals = structure_key_values(decl, Some(example));
    backend
        .facts(&decl.kind, key_vals, None)
        .ok()
        .and_then(|f| backend.structure(&decl.kind, &f, None).ok())
        .and_then(|s| crate::kernel::splice_structure(decl, &s).ok())
}

/// One tier-2 check of a backend's kind.
struct ConformCheck {
    /// The rule its findings are reported under.
    rule: &'static str,
    /// Whether it needs a backend with the 1.3 hooks: a 1.0--1.2 provider
    /// skips it, so a check never reports what its contract cannot have.
    hooks: bool,
    /// What it checks: it reports this rule for what it is the check of.
    run: fn(&mut KindRun<'_>, &'static str),
}

/// The checks of tier 2, in the order one kind goes through them: the
/// dynamic structure of a 1.3 kind, then its examples and the hooks they
/// name, then cancellation. A check reports under the rules of [`RULES`].
const CHECKS: &[ConformCheck] = &[
    ConformCheck { rule: "WL212", hooks: true, run: check_structure },
    ConformCheck { rule: "WL211", hooks: false, run: check_examples_declared },
    ConformCheck { rule: "WL200", hooks: false, run: check_examples },
    ConformCheck { rule: "WL208", hooks: false, run: check_cancellation },
];

/// Tier 2's run over one kind: the backend, the budgets, and the findings
/// every check of [`CHECKS`] adds to.
struct KindRun<'a> {
    backend: &'a Arc<dyn Backend>,
    plugin: &'a str,
    opts: &'a Options,
    /// The declaration the checks work from.
    decl: Declaration,
    /// Wall time one evaluation may take, cancellation grace included.
    limit: Duration,
    /// The declaration with a dynamic kind's structure spliced in, once its
    /// hooks have been checked.
    shaped: Option<Declaration>,
    /// The longest example of the kind: the cancellation check re-runs it.
    longest: Option<Longest>,
    findings: Vec<Finding>,
}

/// The example that took longest: what it ran with, and how long it took.
#[derive(Clone)]
struct Longest {
    inputs: Vec<(String, Value)>,
    params: serde_json::Map<String, Json>,
    took: Duration,
}

impl KindRun<'_> {
    /// Report a finding about this kind at *location*.
    fn report(&mut self, rule: &str, location: &str, message: String) {
        self.findings.push(finding(rule, self.plugin, &self.decl.kind, location, message));
    }
}

/// Run the conformance checks on every kind *backend* provides.
pub fn conform_backend(
    backend: Arc<dyn Backend>,
    plugin: &str,
    sandboxed: bool,
    opts: &Options,
) -> Vec<Finding> {
    let mut out = Vec::new();
    for decl in backend.declarations().to_vec() {
        let mut run = KindRun {
            backend: &backend,
            plugin,
            opts,
            decl,
            limit: opts.time + opts.cancel_grace,
            shaped: None,
            longest: None,
            findings: Vec::new(),
        };
        for check in CHECKS {
            if check.hooks && !backend.supports_hooks() {
                continue;
            }
            (check.run)(&mut run, check.rule);
        }
        out.append(&mut run.findings);
    }
    if !sandboxed {
        out.push(
            finding(
                "WL209",
                plugin,
                "",
                "capabilities",
                format!(
                    "{} is not sandboxed: what it uses is not checked (only a WASM component is)",
                    backend.describe()
                ),
            )
            .with_severity(Severity::Info),
        );
    }
    out
}

/// `WL212`: a dynamic kind's `facts` and `structure` hooks must agree across
/// calls, and splice into the declaration the kind ships.
fn check_structure(run: &mut KindRun<'_>, rule: &'static str) {
    if !run.decl.structure.dynamic {
        return;
    }
    let decl = run.decl.clone();
    let kind = decl.kind.clone();
    let key_vals = structure_key_values(&decl, decl.examples.first());
    let first = run.backend.facts(&kind, key_vals.clone(), None);
    let second = run.backend.facts(&kind, key_vals, None);
    let problem = match (first, second) {
        (Ok(f1), Ok(f2)) if f1 == f2 && f1.is_object() => match run.backend.structure(&kind, &f1, None) {
            Ok(s) => match crate::kernel::splice_structure(&decl, &s) {
                Ok(merged) => {
                    run.shaped = Some(merged);
                    return;
                }
                Err(e) => Some(("structure", format!("{kind} structure() returned an invalid shape: {e}"))),
            },
            Err(e) => Some(("structure", format!("{kind} structure() failed: {e}"))),
        },
        (Ok(f1), Ok(_)) if !f1.is_object() => {
            Some(("facts", format!("{kind} facts() must return a JSON object, got {f1}")))
        }
        (Ok(f1), Ok(f2)) => Some(("facts", format!("{kind} facts() is not deterministic: {f1} != {f2}"))),
        (Err(e), _) | (_, Err(e)) => Some(("facts", format!("{kind} facts() failed: {e}"))),
    };
    if let Some((location, message)) = problem {
        run.report(rule, location, message);
    }
}

/// `WL211`: a kind that declares no example has nothing of it run.
fn check_examples_declared(run: &mut KindRun<'_>, rule: &'static str) {
    if run.decl.examples.is_empty() {
        let kind = run.decl.kind.clone();
        run.report(rule, "examples", format!("{kind} declares no examples"));
    }
}

/// `WL200`--`WL207` and `WL210`: every example computes, within the
/// budgets, giving the outputs its declaration and the example name.
fn check_examples(run: &mut KindRun<'_>, rule: &'static str) {
    let decl = run.decl.clone();
    let examples = decl.examples.clone();
    for (n, example) in examples.iter().enumerate() {
        let at = format!("examples[{n}]");
        let tolerance = example["tolerance"].as_f64().unwrap_or(run.opts.tolerance);
        let ex_shaped = shaped_for(run.backend, &decl, example);
        let active = ex_shaped.as_ref().or(run.shaped.as_ref()).unwrap_or(&decl).clone();
        let inputs = example_inputs(&active, example);
        let params = example["params"].as_object().cloned().unwrap_or_default();
        let mut first: Option<Vec<(String, Value)>> = None;
        for index in 0..run.opts.runs.max(1) {
            let checked =
                Run { at: &at, example, decl: &active, inputs: &inputs, params: &params, tolerance, index };
            let Some(outputs) = run_example(run, &checked, first.as_deref(), rule) else {
                break;
            };
            if index == 0 {
                first = Some(outputs);
            }
        }
    }
}

/// One run of one example: what the checks read while it is checked.
struct Run<'a> {
    /// Where the run sits in the kind's contract (`examples[1]`).
    at: &'a str,
    example: &'a Json,
    /// The declaration the run is held to (a dynamic kind's shaped one).
    decl: &'a Declaration,
    inputs: &'a [(String, Value)],
    params: &'a serde_json::Map<String, Json>,
    tolerance: f64,
    /// Which run of the example this is.
    index: usize,
}

/// Run one example once and check what it gave: `None` when it failed or
/// disagreed with the first run, so the example's remaining runs do not
/// happen.
fn run_example(
    run: &mut KindRun<'_>,
    checked: &Run<'_>,
    first: Option<&[(String, Value)]>,
    rule: &'static str,
) -> Option<Vec<(String, Value)>> {
    let (ran, _) = run_once(run.backend, &run.decl.kind, checked.inputs, checked.params, run.limit, None);
    let (result, took, displays) = match ran {
        Ran::Overran => {
            run.report(
                "WL205",
                checked.at,
                format!(
                    "still running after {:.1} s (the budget is {:.1} s)",
                    run.limit.as_secs_f64(),
                    run.opts.time.as_secs_f64()
                ),
            );
            return None;
        }
        Ran::Done(r, took, d) => (r, took, d),
    };
    let kind = run.decl.kind.clone();
    if took > run.opts.time {
        run.report(
            "WL205",
            checked.at,
            format!("took {:.2} s (the budget is {:.2} s)", took.as_secs_f64(), run.opts.time.as_secs_f64()),
        );
    }
    let outputs = match result {
        Ok(o) => o,
        Err(e) => {
            let rule = trap_rule(&e).unwrap_or(rule);
            run.report(rule, checked.at, format!("{kind} failed on its example: {e}"));
            return None;
        }
    };
    if checked.index == 0 {
        run.longest.get_or_insert(Longest {
            inputs: checked.inputs.to_vec(),
            params: checked.params.clone(),
            took,
        });
        run.report("WL210", checked.at, format!("{:.3} ms", took.as_secs_f64() * 1e3));
        report_output_ports(run, checked, &outputs);
        report_output_values(run, checked, &outputs);
        if run.backend.supports_hooks() {
            report_displays(run, checked, &displays);
            report_hooks(run, checked, &outputs);
        }
    } else if let Some(first) = first {
        if !report_determinism(run, checked, first, &outputs) {
            return None;
        }
    }
    Some(outputs)
}

/// `WL202`/`WL203`: the outputs are the declared ones, each its port's type.
fn report_output_ports(run: &mut KindRun<'_>, checked: &Run<'_>, outputs: &[(String, Value)]) {
    let kind = run.decl.kind.clone();
    for p in &checked.decl.outputs {
        let at = format!("{}.outputs.{}", checked.at, p.name);
        match outputs.iter().find(|(name, _)| *name == p.name) {
            None => run.report("WL203", &at, format!("{kind} gave no output {:?}", p.name)),
            Some((_, v)) if !type_ok(&p.datatype, v) => run.report(
                "WL202",
                &at,
                format!("{:?} is declared {}, and the kernel gave {}", p.name, p.datatype, short(v)),
            ),
            _ => {}
        }
    }
    for (name, _) in outputs {
        if !checked.decl.outputs.iter().any(|p| &p.name == name) {
            run.report(
                "WL203",
                &format!("{}.outputs.{name}", checked.at),
                format!("{kind} gave {name:?}, which it does not declare"),
            );
        }
    }
}

/// `WL201` for one of an example's declared maps of readouts: `map` names the
/// example's key (`outputs`, `displays`), `label` prefixes a value's name in the
/// message (`""`, `"display "`), and `last` reads the *last* value the run
/// showed under a name rather than the first — a display is a log, so its
/// newest entry is the readout.
fn report_expected_values(
    run: &mut KindRun<'_>,
    checked: &Run<'_>,
    readouts: &[(String, Value)],
    map: &str,
    label: &str,
    last: bool,
) {
    let Some(want) = checked.example[map].as_object() else {
        return;
    };
    for (name, expected) in want {
        let found = match last {
            true => readouts.iter().rev().find(|(n, _)| n == name),
            false => readouts.iter().find(|(n, _)| n == name),
        };
        let got = found.map(|(_, v)| v.clone()).unwrap_or_default();
        let expected = Value::from_json(expected.clone());
        let at = format!("{}.{map}.{name}", checked.at);
        let message = match distance(&got, &expected) {
            Some(d) if d <= checked.tolerance => continue,
            Some(d) => format!(
                "{label}{name:?} is {} and the example says {} (off by {d:e}, tolerance {:e})",
                short(&got),
                short(&expected),
                checked.tolerance
            ),
            None => {
                format!("{label}{name:?} is {} and the example says {}", short(&got), short(&expected))
            }
        };
        run.report("WL201", &at, message);
    }
}

/// `WL201`: the outputs are the ones the example declares, within its
/// tolerance.
fn report_output_values(run: &mut KindRun<'_>, checked: &Run<'_>, outputs: &[(String, Value)]) {
    report_expected_values(run, checked, outputs, "outputs", "", false);
}

/// `WL201`: the readouts an example declares, from the run's displays.
fn report_displays(run: &mut KindRun<'_>, checked: &Run<'_>, displays: &[(String, Value)]) {
    report_expected_values(run, checked, displays, "displays", "display ", true);
}

/// `WL213`: the hooks an example names run, with what it just computed.
fn report_hooks(run: &mut KindRun<'_>, checked: &Run<'_>, outputs: &[(String, Value)]) {
    let kind = run.decl.kind.clone();
    let wanted = [
        checked.example["action"].as_str().map(|action| {
            (HookKind::Action(action), format!("{}.action", checked.at), format!("action {action:?}"))
        }),
        (checked.example["on_finished"].as_bool() == Some(true)).then(|| {
            (HookKind::Finished, format!("{}.on_finished", checked.at), "on_finished()".to_string())
        }),
    ];
    for (hook, location, what) in wanted.into_iter().flatten() {
        let outcome = run.backend.on_hook(&kind, None, hook, checked.params.clone(), outputs.to_vec(), None);
        if let Err(e) = outcome {
            run.report("WL213", &location, format!("{kind} {what} failed: {e}"));
        }
    }
}

/// `WL204`: repeated runs of an example agree, within its tolerance
/// (`false`: they did not, and the example's runs end here).
fn report_determinism(
    run: &mut KindRun<'_>,
    checked: &Run<'_>,
    first: &[(String, Value)],
    outputs: &[(String, Value)],
) -> bool {
    for (name, v) in outputs {
        let Some((_, w)) = first.iter().find(|(n, _)| n == name) else { continue };
        let other = match distance(v, w) {
            Some(d) if d <= checked.tolerance => continue,
            other => other,
        };
        let off_by =
            other.map(|d| format!(" (off by {d:e}, tolerance {:e})", checked.tolerance)).unwrap_or_default();
        run.report(
            "WL204",
            &format!("{}.outputs.{name}", checked.at),
            format!("run {} gave {} and run 1 gave {}{off_by}", checked.index + 1, short(v), short(w)),
        );
        return false;
    }
    true
}

/// `WL208`: the longest example, cancelled part way through, stops within
/// the grace period.
fn check_cancellation(run: &mut KindRun<'_>, rule: &'static str) {
    let Some(longest) = run.longest.clone() else {
        return;
    };
    if longest.took <= run.opts.cancel_after * 2 {
        return;
    }
    let (ran, cancelled_at) = run_once(
        run.backend,
        &run.decl.kind,
        &longest.inputs,
        &longest.params,
        run.limit,
        Some(run.opts.cancel_after),
    );
    let Some(at) = cancelled_at else {
        return;
    };
    let stopped = match ran {
        Ran::Done(..) => at.elapsed(),
        Ran::Overran => run.limit,
    };
    if stopped > run.opts.cancel_grace {
        let kind = run.decl.kind.clone();
        run.report(
            rule,
            "compute",
            format!(
                "{kind} ran {:.2} s after it was cancelled (it has {:.2} s to stop; a kernel checks \
                 cancelled() between iterations)",
                stopped.as_secs_f64(),
                run.opts.cancel_grace.as_secs_f64()
            ),
        );
    }
}

trait WithSeverity {
    fn with_severity(self, s: Severity) -> Self;
}

impl WithSeverity for Finding {
    fn with_severity(mut self, s: Severity) -> Self {
        self.severity = s;
        self
    }
}

/// One served component of a set, started by [`open_set`].
pub struct Opened {
    pub component: Component,
    pub backend: Arc<dyn Backend>,
    /// A WASM component's count of refused network uses (`None`: the
    /// component is not sandboxed).
    pub refused_net: Option<Arc<std::sync::atomic::AtomicUsize>>,
}

/// The `weave` range a set must name to run here, which is also the range
/// every manifest `weave-dev` writes names: this build's major.minor, open to
/// the next minor (`0.2.5` writes `">=0.2, <0.3"`).
///
/// Derived, never written out, and the workspace's crates version together
/// with it: one release bump moves the range a set must name and the range a
/// scaffold writes at once, so neither can leave a generated set naming the
/// Weave before last (`WL305`, N13).
pub fn weave_version_range() -> String {
    let mut parts = env!("CARGO_PKG_VERSION").split('.');
    let major = parts.next().unwrap_or("0");
    let minor: u64 = parts.next().and_then(|m| m.parse().ok()).unwrap_or(0);
    format!(">={major}.{minor}, <{major}.{}", minor + 1)
}

/// `WL305` for a set whose `weave` range does not name this Weave -- the
/// finding a host refuses the set with -- or nothing when it does.
pub fn weave_version_findings(manifest: &weave_plugin::Manifest) -> Vec<Finding> {
    let here = env!("CARGO_PKG_VERSION");
    // `host_info` parses the version, so this crate needs no `semver` of its
    // own; the providers and crates are empty because only the version is
    // asked about.
    let host = weave_plugin::host_info(here, &[], &[], weave_contracts::Policy::default())
        .expect("CARGO_PKG_VERSION is a version");
    if manifest.weave.matches(&host.weave) {
        return Vec::new();
    }
    vec![Finding {
        rule: "WL305".into(),
        severity: Severity::Error,
        plugin: manifest.full_id(),
        kind: String::new(),
        location: "plugin.weave".into(),
        message: format!(
            "{} {} runs on Weave {}, and this is Weave {here}",
            manifest.id, manifest.version, manifest.weave
        ),
        fix: None,
    }]
}

/// The set manifest in *set_dir*, or what is wrong with it (`WL3xx`) joined.
fn read_manifest(
    set_dir: &std::path::Path,
    policy: weave_contracts::Policy,
) -> Result<weave_plugin::Manifest, String> {
    let text = std::fs::read_to_string(set_dir.join(weave_plugin::FILE_NAME))
        .map_err(|e| format!("{}: {e}", set_dir.display()))?;
    let (manifest, findings) = weave_plugin::parse(&text, policy);
    manifest.ok_or_else(|| {
        findings.iter().map(|f| format!("{} {}", f.rule, f.message)).collect::<Vec<_>>().join("; ")
    })
}

/// Start *manifest*'s WASM, library and process components (only *component*
/// when given), a WASM one under *opts*' budgets. No such component, or one
/// that does not start, is an error.
fn start_components(
    set_dir: &std::path::Path,
    manifest: &weave_plugin::Manifest,
    component: Option<&str>,
    opts: &Options,
) -> Result<Vec<Opened>, String> {
    let chosen: Vec<&Component> = manifest
        .components
        .iter()
        .filter(|c| crate::serves(c) && component.is_none_or(|id| id == c.id))
        .collect();
    if chosen.is_empty() {
        return Err(format!(
            "{} has no WASM, library or process component{}",
            manifest.id,
            component.map(|c| format!(" {c}")).unwrap_or_default()
        ));
    }
    let mut opened = Vec::new();
    for c in chosen {
        let place = crate::Place {
            set_dir: set_dir.to_path_buf(),
            set_id: manifest.id.clone(),
            capabilities: manifest.capabilities.clone(),
            project: None,
        };
        let (backend, refused_net): (Arc<dyn Backend>, Option<Arc<std::sync::atomic::AtomicUsize>>) = match c
            .provider
        {
            #[cfg(feature = "wasm")]
            ProviderKind::Wasm => {
                let path = set_dir.join(c.path.as_deref().unwrap_or(""));
                let sandbox = crate::wasm::Sandbox::from_capabilities(&manifest.capabilities, None, None);
                let limits =
                    crate::wasm::Limits { time: Some(opts.time), memory: opts.memory, fuel: opts.fuel };
                let b = crate::wasm::WasmBackend::open_with(&path, &c.contract.to_string(), limits, sandbox)?;
                let refused = b.refused_net.clone();
                (Arc::new(b), Some(refused))
            }
            _ => (crate::open(&place, c, weave_core::budget::total())?, None),
        };
        opened.push(Opened { component: c.clone(), backend, refused_net });
    }
    Ok(opened)
}

/// Read the set in *set_dir* and start its WASM, library and process
/// components (only *component* when given), a WASM one under *opts*'
/// budgets. An unreadable manifest, no such component, or one that does
/// not start is an error.
pub fn open_set(
    set_dir: &std::path::Path,
    component: Option<&str>,
    opts: &Options,
    policy: weave_contracts::Policy,
) -> Result<(weave_plugin::Manifest, Vec<Opened>), String> {
    let manifest = read_manifest(set_dir, policy)?;
    let opened = start_components(set_dir, &manifest, component, opts)?;
    Ok((manifest, opened))
}

/// Tier 2 for one component of the set in *set_dir* (every WASM, library
/// and process component when *component* is `None`). A set whose `weave`
/// range does not name this Weave is refused with `WL305` before anything
/// of it starts, as a host refuses it.
pub fn conform_set(
    set_dir: &std::path::Path,
    component: Option<&str>,
    opts: &Options,
    policy: weave_contracts::Policy,
) -> Result<Vec<Finding>, String> {
    let manifest = read_manifest(set_dir, policy)?;
    let mut out = weave_version_findings(&manifest);
    if out.iter().any(|f| f.severity == Severity::Error) {
        // A host refuses an out-of-range set before it starts anything, so
        // running the set's examples here would prove nothing.
        return Ok(out);
    }
    let opened = start_components(set_dir, &manifest, component, opts)?;
    for Opened { component: c, backend, refused_net: refused } in opened {
        let mut found = conform_backend(backend, &manifest.id, refused.is_some(), opts);
        if let Some(r) = refused {
            let n = r.load(Ordering::Relaxed);
            if n > 0 {
                found.push(finding(
                    "WL209",
                    &manifest.id,
                    "",
                    &c.id,
                    format!(
                        "{} tried the network {n} time(s); {} is granted no net capability",
                        c.id, manifest.id
                    ),
                ));
            }
        }
        for f in &mut found {
            if f.location.is_empty() {
                f.location = c.id.clone();
            }
        }
        out.extend(found);
    }
    Ok(out)
}

/// A summary line per finding, as `weave-lint` prints tier 1.
pub fn lines(findings: &[Finding]) -> Vec<String> {
    findings
        .iter()
        .map(|f| {
            let kind = if f.kind.is_empty() { String::new() } else { format!(" {}", f.kind) };
            format!("{} {}{kind} {}: {}", f.severity.name(), f.rule, f.location, f.message)
        })
        .collect()
}

/// The findings as JSON (the shared record).
pub fn to_json(findings: &[Finding]) -> Json {
    json!({"tier": 2, "findings": findings})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A set manifest in *dir* naming *range*, as `weave-dev scaffold`
    /// writes one, with a component nothing built.
    fn set_manifest(dir: &std::path::Path, range: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join(weave_plugin::FILE_NAME),
            format!(
                r#"[plugin]
id = "acme"
version = "0.1.0"
weave = "{range}"

[capabilities]
threads = true

[[component]]
id = "acme.kernels"
provider = "native"
path = "bin/acme.dll"
contract = "weave-node 1.1"
nodes = ["AcmeGainNode"]
"#
            ),
        )
        .unwrap();
    }

    #[test]
    fn a_set_naming_another_weave_is_refused_before_anything_runs() {
        let tmp = std::env::temp_dir().join(format!("weave-provider-wl305-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        // What every set used to be written with, and what a host refuses.
        let stale = tmp.join("stale");
        set_manifest(&stale, ">=0.1, <0.2");
        let found = conform_set(&stale, None, &Options::default(), weave_contracts::Policy::default())
            .expect("a refusal is a finding, not a set that cannot be read");
        assert!(found.iter().any(|f| f.rule == "WL305" && f.severity == Severity::Error), "{found:?}");
        // `bin/acme.dll` is not there either: a check that started the
        // component would have failed instead of reporting WL305, so having
        // that finding alone says nothing of the set was started.
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.contains("runs on Weave"), "{found:?}");

        // The range this build names is the one it accepts, so the run gets
        // past the check and on to the set's (unbuilt) component.
        let mine = tmp.join("mine");
        set_manifest(&mine, &weave_version_range());
        match conform_set(&mine, None, &Options::default(), weave_contracts::Policy::default()) {
            Ok(found) => assert!(found.iter().all(|f| f.rule != "WL305"), "{found:?}"),
            Err(e) => assert!(!e.contains("WL305"), "{e}"),
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }
}

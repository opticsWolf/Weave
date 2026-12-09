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
use weave_protocol::{FromValue, Host, Value};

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

/// Run the conformance checks on every kind *backend* provides.
pub fn conform_backend(
    backend: Arc<dyn Backend>,
    plugin: &str,
    sandboxed: bool,
    opts: &Options,
) -> Vec<Finding> {
    let mut out = Vec::new();
    let limit = opts.time + opts.cancel_grace;
    for decl in backend.declarations().to_vec() {
        let kind = decl.kind.as_str();
        let mut default_shaped: Option<Declaration> = None;
        if backend.supports_hooks() && decl.structure.dynamic {
            let key_vals = structure_key_values(&decl, decl.examples.first());
            match (backend.facts(kind, key_vals.clone(), None), backend.facts(kind, key_vals, None)) {
                (Ok(f1), Ok(f2)) if f1 == f2 && f1.is_object() => match backend.structure(kind, &f1, None) {
                    Ok(s) => match crate::kernel::splice_structure(&decl, &s) {
                        Ok(merged) => default_shaped = Some(merged),
                        Err(e) => out.push(finding(
                            "WL212",
                            plugin,
                            kind,
                            "structure",
                            format!("{kind} structure() returned an invalid shape: {e}"),
                        )),
                    },
                    Err(e) => out.push(finding(
                        "WL212",
                        plugin,
                        kind,
                        "structure",
                        format!("{kind} structure() failed: {e}"),
                    )),
                },
                (Ok(f1), Ok(f2)) if !f1.is_object() => {
                    let _ = f2;
                    out.push(finding(
                        "WL212",
                        plugin,
                        kind,
                        "facts",
                        format!("{kind} facts() must return a JSON object, got {f1}"),
                    ));
                }
                (Ok(f1), Ok(f2)) => out.push(finding(
                    "WL212",
                    plugin,
                    kind,
                    "facts",
                    format!("{kind} facts() is not deterministic: {f1} != {f2}"),
                )),
                (Err(e), _) | (_, Err(e)) => {
                    out.push(finding("WL212", plugin, kind, "facts", format!("{kind} facts() failed: {e}")))
                }
            }
        }
        if decl.examples.is_empty() {
            out.push(finding("WL211", plugin, kind, "examples", format!("{kind} declares no examples")));
        }
        let mut long = None;
        for (n, example) in decl.examples.iter().enumerate() {
            let at = format!("examples[{n}]");
            let tolerance = example["tolerance"].as_f64().unwrap_or(opts.tolerance);
            let ex_shaped = shaped_for(&backend, &decl, example);
            let active_decl = ex_shaped.as_ref().or(default_shaped.as_ref()).unwrap_or(&decl);
            let inputs = example_inputs(active_decl, example);
            let params = example["params"].as_object().cloned().unwrap_or_default();
            let mut first: Option<Vec<(String, Value)>> = None;
            for run in 0..opts.runs.max(1) {
                let (ran, _) = run_once(&backend, kind, &inputs, &params, limit, None);
                let (result, took, displays) = match ran {
                    Ran::Overran => {
                        out.push(finding(
                            "WL205",
                            plugin,
                            kind,
                            &at,
                            format!(
                                "still running after {:.1} s (the budget is {:.1} s)",
                                limit.as_secs_f64(),
                                opts.time.as_secs_f64()
                            ),
                        ));
                        break;
                    }
                    Ran::Done(r, took, d) => (r, took, d),
                };
                if took > opts.time {
                    out.push(finding(
                        "WL205",
                        plugin,
                        kind,
                        &at,
                        format!(
                            "took {:.2} s (the budget is {:.2} s)",
                            took.as_secs_f64(),
                            opts.time.as_secs_f64()
                        ),
                    ));
                }
                let outputs = match result {
                    Ok(o) => o,
                    Err(e) => {
                        let rule = trap_rule(&e).unwrap_or("WL200");
                        out.push(finding(
                            rule,
                            plugin,
                            kind,
                            &at,
                            format!("{kind} failed on its example: {e}"),
                        ));
                        break;
                    }
                };
                if run == 0 {
                    long = long.or(Some((inputs.clone(), params.clone(), took)));
                    out.push(finding(
                        "WL210",
                        plugin,
                        kind,
                        &at,
                        format!("{:.3} ms", took.as_secs_f64() * 1e3),
                    ));
                    for p in &active_decl.outputs {
                        match outputs.iter().find(|(name, _)| *name == p.name) {
                            None => out.push(finding(
                                "WL203",
                                plugin,
                                kind,
                                &format!("{at}.outputs.{}", p.name),
                                format!("{kind} gave no output {:?}", p.name),
                            )),
                            Some((_, v)) if !type_ok(&p.datatype, v) => out.push(finding(
                                "WL202",
                                plugin,
                                kind,
                                &format!("{at}.outputs.{}", p.name),
                                format!(
                                    "{:?} is declared {}, and the kernel gave {}",
                                    p.name,
                                    p.datatype,
                                    short(v)
                                ),
                            )),
                            _ => {}
                        }
                    }
                    for (name, _) in &outputs {
                        if !active_decl.outputs.iter().any(|p| &p.name == name) {
                            out.push(finding(
                                "WL203",
                                plugin,
                                kind,
                                &format!("{at}.outputs.{name}"),
                                format!("{kind} gave {name:?}, which it does not declare"),
                            ));
                        }
                    }
                    if let Some(want) = example["outputs"].as_object() {
                        for (name, expected) in want {
                            let got = outputs
                                .iter()
                                .find(|(n, _)| n == name)
                                .map(|(_, v)| v.clone())
                                .unwrap_or_default();
                            let expected = Value::from_json(expected.clone());
                            match distance(&got, &expected) {
                                Some(d) if d <= tolerance => {}
                                Some(d) => out.push(finding("WL201", plugin, kind, &format!("{at}.outputs.{name}"),
                                    format!("{name:?} is {} and the example says {} (off by {d:e}, tolerance {tolerance:e})",
                                            short(&got), short(&expected)))),
                                None => out.push(finding("WL201", plugin, kind, &format!("{at}.outputs.{name}"),
                                    format!("{name:?} is {} and the example says {}", short(&got), short(&expected)))),
                            }
                        }
                    }
                    if backend.supports_hooks() {
                        if let Some(want_displays) = example["displays"].as_object() {
                            for (name, expected) in want_displays {
                                let got = displays
                                    .iter()
                                    .rev()
                                    .find(|(n, _)| n == name)
                                    .map(|(_, v)| v.clone())
                                    .unwrap_or_default();
                                let expected = Value::from_json(expected.clone());
                                match distance(&got, &expected) {
                                    Some(d) if d <= tolerance => {}
                                    Some(d) => out.push(finding("WL201", plugin, kind, &format!("{at}.displays.{name}"),
                                        format!("display {name:?} is {} and the example says {} (off by {d:e}, tolerance {tolerance:e})",
                                                short(&got), short(&expected)))),
                                    None => out.push(finding("WL201", plugin, kind, &format!("{at}.displays.{name}"),
                                        format!("display {name:?} is {} and the example says {}", short(&got), short(&expected)))),
                                }
                            }
                        }
                        if let Some(action) = example["action"].as_str() {
                            if let Err(e) =
                                backend.on_action(kind, None, action, params.clone(), outputs.clone(), None)
                            {
                                out.push(finding(
                                    "WL213",
                                    plugin,
                                    kind,
                                    &format!("{at}.action"),
                                    format!("{kind} action {action:?} failed: {e}"),
                                ));
                            }
                        }
                        if example["on_finished"].as_bool() == Some(true) {
                            if let Err(e) =
                                backend.on_finished(kind, None, params.clone(), outputs.clone(), None)
                            {
                                out.push(finding(
                                    "WL213",
                                    plugin,
                                    kind,
                                    &format!("{at}.on_finished"),
                                    format!("{kind} on_finished() failed: {e}"),
                                ));
                            }
                        }
                    }
                    first = Some(outputs);
                } else if let Some(first) = &first {
                    for (name, v) in &outputs {
                        let Some((_, w)) = first.iter().find(|(n, _)| n == name) else { continue };
                        match distance(v, w) {
                            Some(d) if d <= tolerance => {}
                            other => {
                                out.push(finding(
                                    "WL204",
                                    plugin,
                                    kind,
                                    &format!("{at}.outputs.{name}"),
                                    format!(
                                        "run {} gave {} and run 1 gave {}{}",
                                        run + 1,
                                        short(v),
                                        short(w),
                                        other
                                            .map(|d| format!(" (off by {d:e}, tolerance {tolerance:e})"))
                                            .unwrap_or_default()
                                    ),
                                ));
                                break;
                            }
                        }
                    }
                }
            }
        }
        // Cancellation: the longest example, cancelled part way through.
        if let Some((inputs, params, took)) = long {
            if took > opts.cancel_after * 2 {
                let (ran, cancelled_at) =
                    run_once(&backend, kind, &inputs, &params, limit, Some(opts.cancel_after));
                if let Some(at) = cancelled_at {
                    let stopped = match ran {
                        Ran::Done(..) => at.elapsed(),
                        Ran::Overran => limit,
                    };
                    if stopped > opts.cancel_grace {
                        out.push(finding("WL208", plugin, kind, "compute", format!(
                            "{kind} ran {:.2} s after it was cancelled (it has {:.2} s to stop; a kernel checks \
                             cancelled() between iterations)", stopped.as_secs_f64(), opts.cancel_grace.as_secs_f64())));
                    }
                }
            }
        }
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
    let text = std::fs::read_to_string(set_dir.join(weave_plugin::FILE_NAME))
        .map_err(|e| format!("{}: {e}", set_dir.display()))?;
    let (manifest, findings) = weave_plugin::parse(&text, policy);
    let manifest = manifest.ok_or_else(|| {
        findings.iter().map(|f| format!("{} {}", f.rule, f.message)).collect::<Vec<_>>().join("; ")
    })?;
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
    Ok((manifest, opened))
}

/// Tier 2 for one component of the set in *set_dir* (every WASM, library
/// and process component when *component* is `None`).
pub fn conform_set(
    set_dir: &std::path::Path,
    component: Option<&str>,
    opts: &Options,
    policy: weave_contracts::Policy,
) -> Result<Vec<Finding>, String> {
    let (manifest, opened) = open_set(set_dir, component, opts, policy)?;
    let mut out = Vec::new();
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

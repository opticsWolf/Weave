// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `prove` and `bench`, on built sets (what `weave-dev prove` and
//! `weave-dev bench` run).
//!
//! *Prove* holds a candidate set to a reference one: each kind the
//! candidate provides is run on both, over the cases its examples give
//! (the declared example and, for each, variants with its numbers scaled),
//! and every output must agree within the example's tolerance (relative to
//! the reference value's size, for a scaled case). The reference is the
//! oracle, so a candidate is proved against what an earlier build or
//! another language's port computes, not against the numbers its own
//! examples state (that is `conform`'s `WL201`).
//!
//! *Bench* times each example of each kind over repeated runs, after one
//! warm-up run.
//!
//! The findings are tier 2's record (`WL214`..`WL217`, with `WL200` and
//! `WL205` for a case that fails or overruns).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value as Json};
use weave_core::declaration::Declaration;
use weave_lint::Finding;
use weave_protocol::Value;

use crate::backend::Backend;
use crate::conform::{
    Options, Ran, distance, example_inputs, finding, numbers, open_set, run_once, shaped_for, short,
};

/// What scaled variants multiply an example's numbers by.
const FACTORS: [f64; 6] = [-1.5, 0.5, 2.0, 0.0, 3.25, -0.25];

/// What `prove` and `bench` run.
#[derive(Clone, Debug)]
pub struct ProveOptions {
    /// The harness budgets and the default tolerance.
    pub harness: Options,
    /// Scaled variants per example (0: the examples only).
    pub variants: usize,
    /// Timed runs per example, for `bench`.
    pub runs: usize,
}

impl Default for ProveOptions {
    fn default() -> Self {
        ProveOptions { harness: Options::default(), variants: 4, runs: 20 }
    }
}

/// One evaluation to compare.
struct Case {
    label: String,
    inputs: Vec<(String, Value)>,
    params: Map<String, Json>,
    tolerance: f64,
    relative: bool,
}

fn scale_value(v: &Value, f: f64) -> Value {
    match v {
        Value::Float(x) => Value::Float(x * f),
        Value::Int(i) => Value::Int((*i as f64 * f).round() as i64),
        other => other.clone(),
    }
}

fn scale_json(j: &Json, f: f64) -> Json {
    match j {
        Json::Number(n) if n.is_i64() || n.is_u64() => {
            Json::from((n.as_f64().unwrap_or(0.0) * f).round() as i64)
        }
        Json::Number(n) => serde_json::Number::from_f64(n.as_f64().unwrap_or(0.0) * f)
            .map(Json::Number)
            .unwrap_or(Json::Null),
        other => other.clone(),
    }
}

/// The cases *decl*'s examples give: each example, then *variants* of it
/// with its numbers scaled (a structure key is left as it is, so the case
/// keeps the example's shape).
fn cases(backend: &Arc<dyn Backend>, decl: &Declaration, variants: usize, tolerance: f64) -> Vec<Case> {
    let keys = &decl.structure.keys;
    let mut out = Vec::new();
    for (n, example) in decl.examples.iter().enumerate() {
        let shaped = shaped_for(backend, decl, example);
        let active = shaped.as_ref().unwrap_or(decl);
        let inputs = example_inputs(active, example);
        let params = example["params"].as_object().cloned().unwrap_or_default();
        let tol = example["tolerance"].as_f64().unwrap_or(tolerance);
        for v in 0..=variants {
            let (label, inputs, params) = if v == 0 {
                (format!("examples[{n}]"), inputs.clone(), params.clone())
            } else {
                let f = FACTORS[(v - 1) % FACTORS.len()];
                let ins = inputs
                    .iter()
                    .map(|(k, x)| (k.clone(), if keys.contains(k) { x.clone() } else { scale_value(x, f) }))
                    .collect();
                let ps = params
                    .iter()
                    .map(|(k, x)| (k.clone(), if keys.contains(k) { x.clone() } else { scale_json(x, f) }))
                    .collect();
                (format!("examples[{n}]*{f}"), ins, ps)
            };
            out.push(Case { label, inputs, params, tolerance: tol, relative: v > 0 });
        }
    }
    out
}

/// A set's kinds, each with the backend that runs it.
type Kinds = BTreeMap<String, (Arc<dyn Backend>, Declaration)>;

/// Each kind the set's components provide, with the backend that runs it
/// (the first component to provide a kind wins), and the set's id.
fn kinds(set_dir: &Path, opts: &Options, policy: weave_contracts::Policy) -> Result<(String, Kinds), String> {
    let (manifest, opened) = open_set(set_dir, None, opts, policy)?;
    let mut out = BTreeMap::new();
    for o in opened {
        for d in o.backend.declarations() {
            out.entry(d.kind.clone()).or_insert_with(|| (o.backend.clone(), d.clone()));
        }
    }
    Ok((manifest.id, out))
}

/// One evaluation's outputs, or why there are none.
fn evaluate(
    backend: &Arc<dyn Backend>,
    kind: &str,
    case: &Case,
    limit: Duration,
) -> Result<Vec<(String, Value)>, String> {
    match run_once(backend, kind, &case.inputs, &case.params, limit, None).0 {
        Ran::Done(out, _, _) => out,
        Ran::Overran => Err(format!("still running after {:.1} s", limit.as_secs_f64())),
    }
}

/// What `prove` found, and how many cases agreed.
pub struct Proof {
    pub findings: Vec<Finding>,
    pub cases: usize,
    pub agreed: usize,
}

/// Hold the set in *candidate* to the one in *reference*.
pub fn prove_sets(
    candidate: &Path,
    reference: &Path,
    opts: &ProveOptions,
    policy: weave_contracts::Policy,
) -> Result<Proof, String> {
    let (plugin, cand) = kinds(candidate, &opts.harness, policy)?;
    let (_, refr) = kinds(reference, &opts.harness, policy)?;
    if cand.is_empty() {
        return Err(format!("{} provides no kinds", candidate.display()));
    }
    let limit = opts.harness.time + opts.harness.cancel_grace;
    let mut proof = Proof { findings: Vec::new(), cases: 0, agreed: 0 };
    for (kind, (cb, decl)) in &cand {
        let Some((rb, _)) = refr.get(kind) else {
            proof.findings.push(finding(
                "WL216",
                &plugin,
                kind,
                "kind",
                format!("{kind} is not in the reference {}", reference.display()),
            ));
            continue;
        };
        let cases = cases(cb, decl, opts.variants, opts.harness.tolerance);
        if cases.is_empty() {
            proof.findings.push(finding(
                "WL216",
                &plugin,
                kind,
                "examples",
                format!("{kind} declares no examples, so there is no case to compare"),
            ));
            continue;
        }
        for case in &cases {
            proof.cases += 1;
            let got = evaluate(cb, kind, case, limit);
            let want = evaluate(rb, kind, case, limit);
            let (got, want) = match (got, want) {
                (Ok(g), Ok(w)) => (g, w),
                (Err(_), Err(_)) => {
                    proof.agreed += 1;
                    continue;
                }
                (Err(e), Ok(_)) => {
                    proof.findings.push(finding(
                        "WL215",
                        &plugin,
                        kind,
                        &case.label,
                        format!("the candidate failed where the reference computes: {e}"),
                    ));
                    continue;
                }
                (Ok(_), Err(e)) => {
                    proof.findings.push(finding(
                        "WL215",
                        &plugin,
                        kind,
                        &case.label,
                        format!("the candidate computes where the reference fails: {e}"),
                    ));
                    continue;
                }
            };
            let mut names: Vec<&str> = want.iter().map(|(n, _)| n.as_str()).collect();
            for (n, _) in &got {
                if !names.contains(&n.as_str()) {
                    names.push(n);
                }
            }
            let mut agrees = true;
            for name in names {
                let g = got.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone()).unwrap_or_default();
                let w = want.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone()).unwrap_or_default();
                let size = if case.relative {
                    numbers(&w).map(|(_, xs)| xs.iter().fold(0.0f64, |m, x| m.max(x.abs()))).unwrap_or(0.0)
                } else {
                    0.0
                };
                let allowed = case.tolerance * (1.0 + size);
                let off = distance(&g, &w);
                if !matches!(off, Some(d) if d <= allowed) {
                    agrees = false;
                    proof.findings.push(finding(
                        "WL214",
                        &plugin,
                        kind,
                        &format!("{}.outputs.{name}", case.label),
                        format!(
                            "{name:?} is {} and the reference gives {}{}",
                            short(&g),
                            short(&w),
                            off.map(|d| format!(" (off by {d:e}, tolerance {allowed:e})"))
                                .unwrap_or_default()
                        ),
                    ));
                }
            }
            if agrees {
                proof.agreed += 1;
            }
        }
    }
    Ok(proof)
}

/// Time each example of each kind the set in *set_dir* provides.
pub fn bench_set(
    set_dir: &Path,
    opts: &ProveOptions,
    policy: weave_contracts::Policy,
) -> Result<Vec<Finding>, String> {
    let (plugin, all) = kinds(set_dir, &opts.harness, policy)?;
    let limit = opts.harness.time + opts.harness.cancel_grace;
    let mut out = Vec::new();
    for (kind, (backend, decl)) in &all {
        let cases = cases(backend, decl, 0, opts.harness.tolerance);
        if cases.is_empty() {
            out.push(finding(
                "WL216",
                &plugin,
                kind,
                "examples",
                format!("{kind} declares no examples, so there is nothing to time"),
            ));
            continue;
        }
        'case: for case in &cases {
            let mut times = Vec::with_capacity(opts.runs);
            for run in 0..=opts.runs.max(1) {
                match run_once(backend, kind, &case.inputs, &case.params, limit, None).0 {
                    Ran::Overran => {
                        out.push(finding(
                            "WL205",
                            &plugin,
                            kind,
                            &case.label,
                            format!("still running after {:.1} s", limit.as_secs_f64()),
                        ));
                        continue 'case;
                    }
                    Ran::Done(Err(e), _, _) => {
                        out.push(finding(
                            "WL200",
                            &plugin,
                            kind,
                            &case.label,
                            format!("{kind} failed on its example: {e}"),
                        ));
                        continue 'case;
                    }
                    // Run 0 warms up (a first call loads and caches).
                    Ran::Done(Ok(_), took, _) if run > 0 => times.push(took),
                    Ran::Done(Ok(_), ..) => {}
                }
            }
            times.sort();
            let ms = |d: Duration| d.as_secs_f64() * 1e3;
            out.push(finding(
                "WL217",
                &plugin,
                kind,
                &case.label,
                format!(
                    "median {:.3} ms, min {:.3} ms, max {:.3} ms over {} runs",
                    ms(times[times.len() / 2]),
                    ms(times[0]),
                    ms(times[times.len() - 1]),
                    times.len()
                ),
            ));
        }
    }
    Ok(out)
}

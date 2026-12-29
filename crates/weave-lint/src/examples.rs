// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Tier 2 of the declaration lint: run every example through the bundled
//! native engine/kernel and compare the outputs with the example's expected
//! values, within its `tolerance` (or confirm its expected `error` message).
//!
//! A dynamic kind's example `facts` are applied first: its structure is
//! computed for those facts and spliced into the declaration, giving the
//! generated controls and their defaults. The example's `params` and
//! `inputs` then override the declaration's defaults, and the kernel runs.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value as J};
use weave_core::array::{Array, Complex32, Complex64, DType};
use weave_core::chart::ChartData;
use weave_core::declaration::Declaration;
use weave_core::engine::convert_input_value;
use weave_core::kernels::{Catalog, Entry};
use weave_core::node::{Context, KernelOutput, Role};
use weave_core::types::TypeRegistry;
use weave_core::value::{Value, ValueMap};

use crate::{Finding, Options, Severity};

/// A catalog with all bundled native kernels: the standard library, the
/// array, table, and search suites.
pub fn bundled_catalog() -> Catalog {
    let mut catalog = weave_stdlib::catalog();
    weave_nodes_array::register(&mut catalog);
    weave_nodes_table::register(&mut catalog);
    #[cfg(feature = "search-nodes")]
    weave_nodes_search::register(&mut catalog);
    catalog
}

const MAX_ERROR_CHARS: usize = 300;
const LONG_INPUT_CHARS: usize = 50;

fn check_error_text(
    err: &str,
    example: &Map<String, J>,
    decl: &Declaration,
    at: &str,
    opts: &Options,
    out: &mut Vec<Finding>,
) {
    let err_len = err.chars().count();
    if err_len > MAX_ERROR_CHARS {
        out.push(Finding {
            rule: "WL205".into(),
            severity: Severity::Warning,
            plugin: opts.plugin.clone(),
            kind: decl.kind.clone(),
            location: at.to_string(),
            message: format!("error text is {err_len} characters long (limit: {MAX_ERROR_CHARS})"),
            fix: Some("shorten the error message and summarize or truncate long values".into()),
        });
    }
    for section in ["inputs", "params"] {
        let Some(map) = example.get(section).and_then(J::as_object) else { continue };
        for (key, val) in map {
            let Some(text) = val.as_str() else { continue };
            let len = text.chars().count();
            if len >= LONG_INPUT_CHARS && err.contains(text) {
                out.push(Finding {
                    rule: "WL205".into(),
                    severity: Severity::Warning,
                    plugin: opts.plugin.clone(),
                    kind: decl.kind.clone(),
                    location: at.to_string(),
                    message: format!("error text repeats long {section} value {key:?} ({len} characters)"),
                    fix: Some(
                        "truncate or describe the input instead of echoing it verbatim in errors".into(),
                    ),
                });
            }
        }
    }
}

fn facility_finding(
    opts: &Options,
    kind: &str,
    location: String,
    rule: &str,
    message: String,
    fix: Option<&str>,
) -> Finding {
    Finding {
        rule: rule.into(),
        severity: Severity::Error,
        plugin: opts.plugin.clone(),
        kind: kind.into(),
        location,
        message,
        fix: fix.map(str::to_string),
    }
}

/// A type registry with the built-in types plus the bundled suites' casts.
fn bundled_types() -> TypeRegistry {
    let mut types = TypeRegistry::builtin();
    weave_stdlib::register_types(&mut types);
    weave_nodes_table::register_types(&mut types);
    types
}

/// Run every example of every declaration in *decls* against the bundled
/// native kernels.
pub fn run_examples(decls: &[Declaration], opts: &Options) -> Vec<Finding> {
    let catalog = bundled_catalog();
    run_examples_with(decls, &catalog, opts)
}

/// The same, with an explicit catalog (a test can supply its own kernels).
pub fn run_examples_with(decls: &[Declaration], catalog: &Catalog, opts: &Options) -> Vec<Finding> {
    let types = bundled_types();
    let mut out = Vec::new();
    let needs_temp = decls.iter().any(|d| {
        matches!(d.kind.as_str(), "ExcelWriter" | "CsvWriter" | "WriteChart") && !d.examples.is_empty()
    });
    let _guard = if needs_temp { TempCwd::enter() } else { None };
    for decl in decls {
        let Some(entry) = catalog.get(&decl.kind).or_else(|| catalog.for_class(&decl.kind)) else {
            for (i, _) in decl.examples.iter().enumerate() {
                out.push(facility_finding(
                    opts,
                    &decl.kind,
                    format!("examples[{i}]"),
                    "WL203",
                    format!(
                        "{} has examples, but no native kernel of that kind is in the catalog",
                        decl.kind
                    ),
                    Some("register the kernel in the bundled catalog, or omit --run-examples for external plugins"),
                ));
            }
            continue;
        };
        for (i, example) in decl.examples.iter().enumerate() {
            out.extend(run_one(decl, entry, &types, i, example, opts));
        }
    }
    out
}

static CWD_LOCK: Mutex<()> = Mutex::new(());
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn cwd_lock() -> std::sync::MutexGuard<'static, ()> {
    CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// A temporary working directory for an example that writes a relative
/// path (the Excel writer), removed on drop. The process working directory
/// is restored whatever happens.
struct TempCwd {
    old: PathBuf,
    dir: PathBuf,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl TempCwd {
    fn enter() -> Option<TempCwd> {
        let lock = cwd_lock();
        let old = std::env::current_dir().ok()?;
        let n = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("weave-lint-examples-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).ok()?;
        std::env::set_current_dir(&dir).ok()?;
        Some(TempCwd { old, dir, _lock: lock })
    }
}

impl Drop for TempCwd {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.old);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn run_one(
    decl: &Declaration,
    entry: &Entry,
    types: &TypeRegistry,
    index: usize,
    example: &J,
    opts: &Options,
) -> Vec<Finding> {
    let mut out = Vec::new();
    let at = format!("examples[{index}]");
    let Some(example_obj) = example.as_object() else {
        out.push(facility_finding(
            opts,
            &decl.kind,
            at,
            "WL201",
            "an example is an object".into(),
            Some("write the example as a JSON object with inputs, params, and outputs or error"),
        ));
        return out;
    };
    let tolerance = match example_obj.get("tolerance") {
        None | Some(J::Null) => 1e-9,
        Some(v) => match v.as_f64() {
            Some(t) if t >= 0.0 && t.is_finite() => t,
            _ => {
                out.push(facility_finding(
                    opts,
                    &decl.kind,
                    format!("{at}.tolerance"),
                    "WL201",
                    format!("tolerance {v} is not a non-negative number"),
                    Some("set tolerance to a finite number >= 0, or remove it"),
                ));
                return out;
            }
        },
    };
    let expected_error = match example_obj.get("error") {
        None | Some(J::Null) => None,
        Some(J::String(s)) => Some(s.as_str()),
        Some(other) => {
            out.push(facility_finding(
                opts,
                &decl.kind,
                format!("{at}.error"),
                "WL201",
                format!("error {other} is not a string"),
                Some("set error to the expected error message string"),
            ));
            return out;
        }
    };
    if let Some(want_err) = expected_error {
        match compute_example(decl, entry, types, example_obj) {
            Ok(outputs) => {
                out.push(facility_finding(
                    opts,
                    &decl.kind,
                    at,
                    "WL202",
                    format!("expected error {want_err:?}, got outputs {outputs:?}"),
                    Some("fix the node to return that error, or update the example to expect outputs"),
                ));
            }
            Err(why) => {
                let got = why.strip_prefix("kernel error: ").unwrap_or(&why);
                check_error_text(got, example_obj, decl, &at, opts, &mut out);
                if got != want_err {
                    out.push(facility_finding(
                        opts,
                        &decl.kind,
                        at,
                        "WL202",
                        format!("expected error {want_err:?}, got {got:?}"),
                        Some("update the example's expected error text, or fix the node's error message"),
                    ));
                }
            }
        }
        return out;
    }
    let outputs = match compute_example(decl, entry, types, example_obj) {
        Ok(outputs) => outputs,
        Err(why) => {
            let got = why.strip_prefix("kernel error: ").unwrap_or(&why);
            check_error_text(got, example_obj, decl, &at, opts, &mut out);
            out.push(facility_finding(
                opts,
                &decl.kind,
                at,
                "WL201",
                why,
                Some("fix the node error or add \"error\" to the example if failing is expected"),
            ));
            return out;
        }
    };
    let Some(expected) = example_obj.get("outputs") else {
        out.push(facility_finding(
            opts,
            &decl.kind,
            format!("{at}.outputs"),
            "WL201",
            "an example needs an outputs object".into(),
            Some("add an \"outputs\" object, or an \"error\" string for an error example"),
        ));
        return out;
    };
    let Some(expected) = expected.as_object() else {
        out.push(facility_finding(
            opts,
            &decl.kind,
            format!("{at}.outputs"),
            "WL201",
            "an example's outputs is an object".into(),
            Some("set \"outputs\" to a JSON object keyed by output port name"),
        ));
        return out;
    };
    let has_chart_display =
        decl.controls.iter().any(|c| c.kind == "display" && c.format.as_deref() == Some("chart"));
    for (name, want) in expected {
        let got = outputs.get(name).cloned().unwrap_or(Value::None);
        if let Some(why) = differ(want, &got, tolerance) {
            out.push(facility_finding(
                opts,
                &decl.kind,
                format!("{at}.outputs.{name}"),
                "WL202",
                format!("output {name:?} differs: {why}"),
                Some("fix the node's calculation or update the example's expected output"),
            ));
        }
        if has_chart_display && name == "chart" {
            if !want.is_null()
                && let Err(why) = ChartData::parse(want)
            {
                out.push(Finding {
                    rule: "WL204".into(),
                    severity: Severity::Warning,
                    plugin: opts.plugin.clone(),
                    kind: decl.kind.clone(),
                    location: format!("{at}.outputs.{name}"),
                    message: format!("expected chart output is invalid: {why}"),
                    fix: Some("fix the example's chart object to match ChartData::parse".into()),
                });
            }
            if !got.is_none()
                && let Some(got_json) = got.to_json()
                && let Err(why) = ChartData::parse(&got_json)
            {
                out.push(Finding {
                    rule: "WL204".into(),
                    severity: Severity::Warning,
                    plugin: opts.plugin.clone(),
                    kind: decl.kind.clone(),
                    location: format!("{at}.outputs.{name}"),
                    message: format!("actual chart output from node is invalid: {why}"),
                    fix: Some(
                        "fix the node to emit a valid chart dictionary accepted by ChartData::parse".into(),
                    ),
                });
            }
        }
    }
    out
}

/// Return the active declaration for *example*: for a dynamic bundled kind,
/// its structure is computed from the example's `facts` and spliced into *decl*.
pub(crate) fn active_declaration(
    decl: &Declaration,
    example: &Map<String, J>,
) -> Result<Declaration, String> {
    if !decl.structure.dynamic {
        return Ok(decl.clone());
    }
    let facts = facts_json(decl, example);
    let structure = structure_json(&decl.kind, &facts)?;
    weave_stdlib::splice(decl, &structure).map_err(|e| format!("structure splice: {e}"))
}

fn compute_example(
    decl: &Declaration,
    entry: &Entry,
    types: &TypeRegistry,
    example: &Map<String, J>,
) -> Result<ValueMap, String> {
    let active = active_declaration(decl, example)?;
    let spec = active.to_spec();
    let mut inputs = ValueMap::new();
    for param in &spec.params {
        if matches!(param.role, Role::Display | Role::Output | Role::Action) {
            continue;
        }
        inputs.insert(param.name.clone(), param.default.clone());
    }
    if let Some(params) = example.get("params").and_then(J::as_object) {
        for (name, value) in params {
            inputs.insert(name.clone(), decode(value));
        }
    }
    let mut wired = Vec::new();
    if let Some(ports) = example.get("inputs").and_then(J::as_object) {
        for (name, value) in ports {
            let mut decoded = decode(value);
            if !decoded.is_none() {
                wired.push(name.clone());
                if let Some(port) = spec.inputs.iter().find(|p| p.name == *name) {
                    let target = types.resolve(&port.datatype);
                    decoded = convert_input_value(types, decoded, target, &port.name)
                        .map_err(|e| format!("kernel error: {e}"))?;
                }
            }
            inputs.insert(name.clone(), decoded);
        }
    }
    let mut kernel = (entry.make)();
    let output_names: Vec<String> = active.outputs.iter().map(|p| p.name.clone()).collect();
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), output_names).with_wired_inputs(wired);
    let output = kernel.compute(&inputs, &mut ctx).map_err(|e| format!("kernel error: {e}"))?;
    match output {
        KernelOutput::Map(map) => Ok(map),
        KernelOutput::Scalar(value) => {
            let name = active
                .outputs
                .first()
                .map(|p| p.name.clone())
                .or_else(|| entry.spec.outputs.first().map(|p| p.name.clone()))
                .unwrap_or_else(|| "result".into());
            Ok([(name, value)].into_iter().collect())
        }
        KernelOutput::Nothing => Ok(ValueMap::new()),
        KernelOutput::Detached { .. } => Err("the kernel detached instead of computing".into()),
    }
}

fn facts_json(decl: &Declaration, example: &Map<String, J>) -> J {
    let mut facts = Map::new();
    for fact in &decl.structure.facts {
        if let Some(default) = &fact.default
            && !default.is_null()
        {
            facts.insert(fact.name.clone(), default.clone());
        }
    }
    if let Some(given) = example.get("facts").and_then(J::as_object) {
        for (name, value) in given {
            facts.insert(name.clone(), value.clone());
        }
    }
    J::Object(facts)
}

fn structure_json(kind: &str, facts: &J) -> Result<J, String> {
    if weave_nodes_array::kinds().contains(&kind) {
        return Ok(weave_nodes_array::structure(kind, facts));
    }
    if weave_nodes_table::kinds().contains(&kind) {
        return Ok(weave_nodes_table::structure(kind, facts));
    }
    if weave_stdlib::kinds().contains(&kind) {
        return Ok(weave_stdlib::structure(kind, facts));
    }
    Err(format!("{kind} is dynamic, but no bundled suite gives its structure for facts"))
}

// --- values from JSON ------------------------------------------------------

fn json_float(v: &J) -> Option<f64> {
    match v {
        J::String(s) if s == "__nan__" => Some(f64::NAN),
        J::String(s) if s == "__inf__" => Some(f64::INFINITY),
        J::String(s) if s == "__-inf__" => Some(f64::NEG_INFINITY),
        J::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        other => other.as_f64(),
    }
}

/// Complex numbers as (real, imaginary) pairs.
type Pairs = Vec<(f64, f64)>;

fn decode_array(spec: &J) -> Option<Array> {
    let shape: Vec<usize> = spec
        .get("shape")?
        .as_array()?
        .iter()
        .map(|d| usize::try_from(d.as_u64()?).ok())
        .collect::<Option<Vec<usize>>>()?;
    let data = spec.get("data")?.as_array()?;
    let dtype = DType::from_name(spec.get("dtype")?.as_str()?)?;
    let floats = || data.iter().map(json_float).collect::<Option<Vec<f64>>>();
    let ints = || {
        data.iter().map(|x| x.as_i64().or_else(|| x.as_u64().map(|n| n as i64))).collect::<Option<Vec<i64>>>()
    };
    let complex = || {
        data.iter()
            .map(|z| {
                let pair = z.as_array()?;
                Some((json_float(pair.first()?)?, json_float(pair.get(1)?)?))
            })
            .collect::<Option<Vec<(f64, f64)>>>()
    };
    let array = match dtype {
        DType::Bool => {
            Array::from_vec(data.iter().map(|x| x.as_bool()).collect::<Option<Vec<bool>>>()?, shape)
        }
        DType::I8 => Array::from_vec(ints()?.into_iter().map(|x| x as i8).collect::<Vec<_>>(), shape),
        DType::I16 => Array::from_vec(ints()?.into_iter().map(|x| x as i16).collect::<Vec<_>>(), shape),
        DType::I32 => Array::from_vec(ints()?.into_iter().map(|x| x as i32).collect::<Vec<_>>(), shape),
        DType::I64 => Array::from_vec(ints()?, shape),
        DType::U8 => Array::from_vec(ints()?.into_iter().map(|x| x as u8).collect::<Vec<_>>(), shape),
        DType::U16 => Array::from_vec(ints()?.into_iter().map(|x| x as u16).collect::<Vec<_>>(), shape),
        DType::U32 => Array::from_vec(ints()?.into_iter().map(|x| x as u32).collect::<Vec<_>>(), shape),
        DType::U64 => Array::from_vec(ints()?.into_iter().map(|x| x as u64).collect::<Vec<_>>(), shape),
        DType::F32 => Array::from_vec(floats()?.into_iter().map(|x| x as f32).collect::<Vec<_>>(), shape),
        DType::F64 => Array::from_vec(floats()?, shape),
        DType::C64 => Array::from_vec(
            complex()?
                .into_iter()
                .map(|(re, im)| Complex32 { re: re as f32, im: im as f32 })
                .collect::<Vec<_>>(),
            shape,
        ),
        DType::C128 => Array::from_vec(
            complex()?.into_iter().map(|(re, im)| Complex64 { re, im }).collect::<Vec<_>>(),
            shape,
        ),
    };
    array.ok()
}

fn decode(v: &J) -> Value {
    match v {
        J::String(s) => match s.as_str() {
            "__nan__" => Value::Float(f64::NAN),
            "__inf__" => Value::Float(f64::INFINITY),
            "__-inf__" => Value::Float(f64::NEG_INFINITY),
            _ => Value::str(s),
        },
        J::Array(items) => Value::list(items.iter().map(decode).collect()),
        J::Object(o) if o.contains_key("__array__") => match decode_array(&o["__array__"]) {
            Some(array) => Value::from(array),
            None => Value::from_json(v),
        },
        J::Object(o) => Value::Map(Arc::new(o.iter().map(|(k, v)| (k.clone(), decode(v))).collect())),
        other => Value::from_json(other),
    }
}

// --- comparison ------------------------------------------------------------

fn close(a: f64, b: f64, tol: f64) -> bool {
    if a.is_nan() || b.is_nan() {
        return a.is_nan() && b.is_nan();
    }
    if a == b {
        return true;
    }
    (a - b).abs() <= tol * a.abs().max(b.abs()).max(1e-3)
}

fn differ_array(spec: &J, got: &Array, tol: f64) -> Option<String> {
    let Some(want) = decode_array(spec) else {
        return Some(format!("the expected array {spec} cannot be decoded"));
    };
    if want.dtype() != got.dtype() || want.shape() != got.shape() {
        return Some(format!(
            "want {}{:?}, got {}{:?}",
            want.dtype().name(),
            want.shape(),
            got.dtype().name(),
            got.shape()
        ));
    }
    if want.is_empty() {
        return None;
    }
    let tol = if matches!(want.dtype(), DType::F32 | DType::C64) { tol.max(2e-6) } else { tol };
    let bad = if want.dtype().is_complex() {
        let (a, b): (Pairs, Pairs) = if matches!(want.dtype(), DType::C64) {
            (
                want.as_slice::<Complex32>()
                    .unwrap_or(&[])
                    .iter()
                    .map(|c| (f64::from(c.re), f64::from(c.im)))
                    .collect(),
                got.as_slice::<Complex32>()
                    .unwrap_or(&[])
                    .iter()
                    .map(|c| (f64::from(c.re), f64::from(c.im)))
                    .collect(),
            )
        } else {
            (
                want.as_slice::<Complex64>().unwrap_or(&[]).iter().map(|c| (c.re, c.im)).collect(),
                got.as_slice::<Complex64>().unwrap_or(&[]).iter().map(|c| (c.re, c.im)).collect(),
            )
        };
        (0..a.len()).find(|&i| !close(a[i].0, b[i].0, tol) || !close(a[i].1, b[i].1, tol))
    } else {
        let a = want.to_f64();
        let b = got.to_f64();
        (0..a.len()).find(|&i| !close(a[i], b[i], tol))
    };
    bad.map(|i| format!("element {i} differs"))
}

fn short(v: &Value) -> String {
    let text = match v.to_json() {
        Some(j) => j.to_string(),
        None => format!("{v:?}"),
    };
    if text.chars().count() > 120 {
        format!("{}...", text.chars().take(117).collect::<String>())
    } else {
        text
    }
}

fn differ(want: &J, got: &Value, tol: f64) -> Option<String> {
    match want {
        J::Object(o) if o.contains_key("__array__") => match got {
            Value::Array(a) => differ_array(&o["__array__"], a, tol),
            other => Some(format!("want an array {}, got {}", o["__array__"]["dtype"], short(other))),
        },
        J::Object(o) if o.contains_key("__complex__") => {
            let z = &o["__complex__"];
            let (Some(re), Some(im)) = (z.get(0).and_then(json_float), z.get(1).and_then(json_float)) else {
                return Some(format!("the expected complex {z} is malformed"));
            };
            match got {
                Value::Array(a) if a.dtype().is_complex() && a.len() == 1 => {
                    let (gr, gi) = if matches!(a.dtype(), DType::C64) {
                        let c = a.as_slice::<Complex32>().unwrap_or(&[])[0];
                        (f64::from(c.re), f64::from(c.im))
                    } else {
                        let c = a.as_slice::<Complex64>().unwrap_or(&[])[0];
                        (c.re, c.im)
                    };
                    (!close(gr, re, tol) || !close(gi, im, tol)).then(|| format!("want {z}, got {gr}+{gi}j"))
                }
                other => Some(format!("want complex {z}, got {}", short(other))),
            }
        }
        J::Object(o) => match got {
            Value::Map(map) => o.iter().find_map(|(k, v)| {
                let got_v = map.get(k).cloned().unwrap_or(Value::None);
                differ(v, &got_v, tol).map(|why| format!("{k:?}: {why}"))
            }),
            Value::Opaque(op) => match op.to_native() {
                Some(Value::Map(map)) if map.len() == o.len() => o.iter().find_map(|(k, v)| {
                    let got_v = map.get(k).cloned().unwrap_or(Value::None);
                    differ(v, &got_v, tol).map(|why| format!("{k:?}: {why}"))
                }),
                Some(Value::Map(map)) => Some(format!(
                    "want {} columns {:?}, got {} columns {:?}",
                    o.len(),
                    o.keys().collect::<Vec<_>>(),
                    map.len(),
                    map.keys().collect::<Vec<_>>()
                )),
                _ => Some(format!("want an object, got {}", short(got))),
            },
            other => Some(format!("want an object, got {}", short(other))),
        },
        J::Array(items) => match got {
            Value::List(values) if values.len() == items.len() => items
                .iter()
                .zip(values.iter())
                .enumerate()
                .find_map(|(i, (w, g))| differ(w, g, tol).map(|why| format!("[{i}]: {why}"))),
            other => Some(format!("want a list of {}, got {}", items.len(), short(other))),
        },
        J::Bool(b) => (got != &Value::Bool(*b)).then(|| format!("want {b}, got {}", short(got))),
        J::Number(n) => {
            if n.is_i64() || n.is_u64() {
                match got {
                    Value::Int(i) if Some(*i) == n.as_i64() || (*i >= 0 && Some(*i as u64) == n.as_u64()) => {
                        None
                    }
                    Value::Int(i) => Some(format!("want {n}, got {i}")),
                    Value::Float(f) if close(*f, n.as_f64().unwrap_or(f64::NAN), tol) => None,
                    other => Some(format!("want {n}, got {}", short(other))),
                }
            } else {
                let want = n.as_f64().unwrap_or(f64::NAN);
                match got {
                    Value::Float(f) if close(*f, want, tol) => None,
                    Value::Int(i) if close(*i as f64, want, tol) => None,
                    other => Some(format!("want {n}, got {}", short(other))),
                }
            }
        }
        J::String(s) if matches!(s.as_str(), "__nan__" | "__inf__" | "__-inf__") => {
            let want = json_float(want).unwrap_or(f64::NAN);
            match got {
                Value::Float(f) if close(*f, want, tol) => None,
                other => Some(format!("want {s}, got {}", short(other))),
            }
        }
        J::String(s) => match got {
            Value::Str(g) if &**g == s => None,
            other => Some(format!("want {s:?}, got {}", short(other))),
        },
        J::Null => (!matches!(got, Value::None)).then(|| format!("want null, got {}", short(got))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn differ_preserves_double_underscore_strings_and_rejects_negative_u64_wrap() {
        assert!(differ(&json!("__init__"), &Value::str("__init__"), 1e-9).is_none());
        assert!(differ(&json!("__main__"), &Value::Float(f64::NAN), 1e-9).is_some());
        assert!(differ(&json!("__nan__"), &Value::Float(f64::NAN), 1e-9).is_none());
        assert!(differ(&json!("__inf__"), &Value::Float(f64::INFINITY), 1e-9).is_none());
        assert!(differ(&json!("__-inf__"), &Value::Float(f64::NEG_INFINITY), 1e-9).is_none());
        assert!(differ(&json!(u64::MAX), &Value::Int(-1), 1e-9).is_some());
        assert!(differ(&json!(42u64), &Value::Int(42), 1e-9).is_none());
    }

    #[test]
    fn decode_array_rejects_negative_or_non_integer_dimensions() {
        assert!(decode_array(&json!({"dtype": "int64", "shape": [-1], "data": []})).is_none());
        assert!(decode_array(&json!({"dtype": "int64", "shape": [1.5], "data": []})).is_none());
        assert!(decode_array(&json!({"dtype": "int64", "shape": ["2"], "data": []})).is_none());
        assert!(decode_array(&json!({"dtype": "int64", "shape": [2], "data": [1, 2]})).is_some());
    }

    #[test]
    fn core_native_kernels_run_examples_by_class_and_mark_wired_inputs() {
        let catalog = bundled_catalog();
        let math_entry = catalog.for_class("ScalarMath").expect("ScalarMath is bundled");
        let decl = math_entry.declaration.clone();
        let findings = run_examples_with(std::slice::from_ref(&decl), &catalog, &Options::default());
        assert!(findings.is_empty(), "{findings:#?}");

        // Wired B = 2.0 must keep its float type (not coerce to A's integer type).
        let types = bundled_types();
        let outputs = compute_example(
            &decl,
            math_entry,
            &types,
            json!({"inputs": {"A": 5, "B": 2.0}, "params": {"op": "add"}}).as_object().unwrap(),
        )
        .unwrap();
        assert!(matches!(outputs["result"], Value::Float(x) if x == 7.0), "{outputs:?}");

        // Unwired B = 2.0 takes A's integer type.
        let outputs = compute_example(
            &decl,
            math_entry,
            &types,
            json!({"inputs": {"A": 5}, "params": {"B": 2.0, "op": "add"}}).as_object().unwrap(),
        )
        .unwrap();
        assert!(matches!(outputs["result"], Value::Int(7)), "{outputs:?}");

        // Wired wrong-typed input is rejected by the wire conversion before compute.
        let heatmap = catalog.get("HeatmapChart").expect("HeatmapChart is bundled");
        let err = compute_example(
            &heatmap.declaration,
            heatmap,
            &types,
            json!({"inputs": {"values": "hello"}}).as_object().unwrap(),
        )
        .unwrap_err();
        assert_eq!(err, "kernel error: Values needs an array, got text.");
    }

    #[test]
    fn wl204_validates_chart_display_outputs_with_strict_chart_reader() {
        use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
        struct BadChart;
        impl Kernel for BadChart {
            fn compute(&mut self, _: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
                Ok(KernelOutput::Map(
                    [(
                        "chart".to_string(),
                        Value::from_json(
                            &json!({"type": "line", "series": [{"name": "a", "x": [1], "y": [1, 2]}]}),
                        ),
                    )]
                    .into_iter()
                    .collect(),
                ))
            }
        }
        let decl: Declaration = serde_json::from_value(json!({
            "format": weave_core::declaration::FORMAT,
            "kind": "BadChart",
            "language": "rust",
            "provider": "native",
            "controls": [{"kind": "display", "name": "chart_view", "role": "DISPLAY", "format": "chart"}],
            "ports": {"inputs": [], "outputs": [{"name": "chart", "type": "dict", "description": ""}]},
            "examples": [{
                "title": "invalid chart",
                "outputs": {"chart": {"type": "line", "series": [{"name": "a", "x": [1], "y": [1, 2]}]}}
            }]
        }))
        .unwrap();
        let mut catalog = Catalog::builtin();
        catalog.add(Entry::new("BadChart", decl.clone(), || Box::new(BadChart)));
        let found = run_examples_with(&[decl], &catalog, &Options::default());
        let wl204: Vec<_> = found.iter().filter(|f| f.rule == "WL204").collect();
        assert_eq!(wl204.len(), 2, "{found:#?}");
        assert!(wl204.iter().all(|f| f.severity == Severity::Warning));
        assert!(wl204.iter().any(|f| f.message.contains("expected chart output")));
        assert!(wl204.iter().any(|f| f.message.contains("actual chart output")));

        // Valid bundled charts pass with zero WL204 findings.
        let bundled = bundled_catalog();
        let line = bundled.get("LineChart").expect("LineChart is bundled").declaration.clone();
        let ok = run_examples_with(&[line], &bundled, &Options::default());
        assert!(ok.iter().all(|f| f.rule != "WL204"), "{ok:#?}");
    }

    #[test]
    fn wl205_flags_long_or_echoed_error_texts_and_allows_short_ones() {
        use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
        struct EchoErr;
        impl Kernel for EchoErr {
            fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
                let s = inputs.get("text").and_then(|v| v.as_str()).unwrap_or("");
                Err(KernelError::new(format!("Bad value: {s}")))
            }
        }
        let long_input = "x".repeat(60);
        let decl: Declaration = serde_json::from_value(json!({
            "format": weave_core::declaration::FORMAT,
            "kind": "EchoErr",
            "language": "rust",
            "provider": "native",
            "ports": {"inputs": [{"name": "text", "type": "string", "description": ""}], "outputs": []},
            "examples": [
                {"title": "echoed", "inputs": {"text": long_input}, "error": format!("Bad value: {long_input}")},
                {"title": "short", "inputs": {"text": "abc"}, "error": "Bad value: abc"}
            ]
        }))
        .unwrap();
        let mut catalog = Catalog::builtin();
        catalog.add(Entry::new("EchoErr", decl.clone(), || Box::new(EchoErr)));
        let found = run_examples_with(&[decl], &catalog, &Options::default());
        let wl205: Vec<_> = found.iter().filter(|f| f.rule == "WL205").collect();
        assert_eq!(wl205.len(), 1, "{found:#?}");
        assert!(wl205[0].message.contains("repeats long inputs value \"text\""), "{wl205:?}");

        let mut too_long = Vec::new();
        let dummy: Declaration = serde_json::from_value(json!({
            "format": weave_core::declaration::FORMAT,
            "kind": "LongErr",
            "language": "rust",
            "provider": "native"
        }))
        .unwrap();
        check_error_text(
            &"e".repeat(301),
            &Map::new(),
            &dummy,
            "examples[0]",
            &Options::default(),
            &mut too_long,
        );
        assert_eq!(too_long.len(), 1);
        assert!(too_long[0].message.contains("301 characters"), "{too_long:?}");
    }
}

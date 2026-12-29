// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The native NumPy suite against V6: saved state (the state manifest),
//! the registered kinds, the dynamic nodes' facts and structures
//! (`declarations/structures.json`), and every sample V6 computed
//! (`declarations/samples.json`, recorded by `export_declarations.py
//! --samples`): the same outputs (dtype, shape, values to rounding) and the
//! same status texts. Random samples are held to dtype and shape.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::Value as Json;
use weave_array::{Array, DType};
use weave_core::node::{Context, KernelOutput};
use weave_core::value::{Value, ValueMap};
use weave_lint::{Options, Severity, check_manifest};
use weave_nodes_array::nd::Nd;

const MANIFEST: &str = include_str!("../../../weave_lint/node_state_manifest.json");
const SAMPLES: &str = include_str!("../declarations/samples.json");

#[test]
fn saved_state_matches_the_v6_manifest() {
    let manifest: Json = serde_json::from_str(MANIFEST).unwrap();
    let decls: Vec<_> =
        weave_nodes_array::kinds().iter().map(|k| (*weave_nodes_array::declaration(k)).clone()).collect();
    for d in &decls {
        let recorded = manifest["classes"][&d.kind]["declaration_signature"].as_str();
        assert_eq!(recorded, Some(d.signature().as_str()), "{}: declaration signature", d.kind);
        assert_eq!(d.state.signature, d.signature(), "{}: the exported signature is V6's", d.kind);
    }
    let findings = check_manifest(&manifest, &decls, &Options::default()).unwrap();
    let ours: Vec<_> = findings
        .iter()
        .filter(|f| decls.iter().any(|d| d.kind == f.kind) && f.severity != Severity::Info)
        .collect();
    assert!(ours.is_empty(), "{ours:#?}");
}

#[test]
fn every_kind_is_in_the_catalog() {
    let catalog = weave_nodes_array::catalog();
    let kinds = weave_nodes_array::kinds();
    assert_eq!(kinds.len(), 45, "{kinds:?}");
    for kind in kinds {
        let e = catalog.get(kind).unwrap_or_else(|| panic!("{kind} is not in the catalog"));
        assert_eq!(e.spec.class_name, kind);
        assert_eq!(e.declaration.provider, "native");
        assert!(e.declaration.validate().is_ok(), "{kind}: {:?}", e.declaration.validate());
        if !e.declaration.structure.keys.is_empty() {
            assert!((e.make)().hooks().is_some(), "{kind} is dynamic but has no hooks");
        }
    }
    // The standard library is there too.
    assert!(catalog.get("IntegerInput").is_some());
}

/// A recorded value: arrays as `{"__array__": ...}`, non-finite floats
/// as `"__nan__"` / `"__inf__"` / `"__-inf__"`.
fn decode(v: &Json) -> Value {
    match v {
        Json::String(s) => match s.as_str() {
            "__nan__" => Value::Float(f64::NAN),
            "__inf__" => Value::Float(f64::INFINITY),
            "__-inf__" => Value::Float(f64::NEG_INFINITY),
            _ => Value::str(s),
        },
        Json::Array(items) => Value::list(items.iter().map(decode).collect()),
        Json::Object(o) if o.contains_key("__array__") => Value::from(array(&o["__array__"])),
        Json::Object(o) => Value::Map(Arc::new(o.iter().map(|(k, v)| (k.clone(), decode(v))).collect())),
        other => Value::from_json(other),
    }
}

fn float(v: &Json) -> f64 {
    match v {
        Json::String(s) if s == "__nan__" => f64::NAN,
        Json::String(s) if s == "__inf__" => f64::INFINITY,
        Json::String(s) if s == "__-inf__" => f64::NEG_INFINITY,
        Json::Bool(b) => f64::from(u8::from(*b)),
        other => other.as_f64().unwrap_or_else(|| panic!("not a number: {other}")),
    }
}

fn array(spec: &Json) -> Array {
    use weave_array::array::{Complex32, Complex64};
    let shape: Vec<usize> =
        spec["shape"].as_array().unwrap().iter().map(|d| d.as_u64().unwrap() as usize).collect();
    let data = spec["data"].as_array().unwrap();
    let f = || data.iter().map(float);
    let i = || data.iter().map(|x| x.as_i64().unwrap_or_else(|| x.as_u64().unwrap() as i64));
    let c = || data.iter().map(|z| (float(&z[0]), float(&z[1])));
    let dtype = DType::from_name(spec["dtype"].as_str().unwrap())
        .unwrap_or_else(|| panic!("dtype {}", spec["dtype"]));
    match dtype {
        DType::Bool => Array::from_vec(data.iter().map(|x| x.as_bool().unwrap()).collect::<Vec<_>>(), shape),
        DType::I8 => Array::from_vec(i().map(|x| x as i8).collect::<Vec<_>>(), shape),
        DType::I16 => Array::from_vec(i().map(|x| x as i16).collect::<Vec<_>>(), shape),
        DType::I32 => Array::from_vec(i().map(|x| x as i32).collect::<Vec<_>>(), shape),
        DType::I64 => Array::from_vec(i().collect::<Vec<_>>(), shape),
        DType::U8 => Array::from_vec(i().map(|x| x as u8).collect::<Vec<_>>(), shape),
        DType::U16 => Array::from_vec(i().map(|x| x as u16).collect::<Vec<_>>(), shape),
        DType::U32 => Array::from_vec(i().map(|x| x as u32).collect::<Vec<_>>(), shape),
        DType::U64 => Array::from_vec(i().map(|x| x as u64).collect::<Vec<_>>(), shape),
        DType::F32 => Array::from_vec(f().map(|x| x as f32).collect::<Vec<_>>(), shape),
        DType::F64 => Array::from_vec(f().collect::<Vec<_>>(), shape),
        DType::C64 => Array::from_vec(
            c().map(|(re, im)| Complex32 { re: re as f32, im: im as f32 }).collect::<Vec<_>>(),
            shape,
        ),
        DType::C128 => Array::from_vec(c().map(|(re, im)| Complex64 { re, im }).collect::<Vec<_>>(), shape),
    }
    .unwrap()
}

fn close(a: f64, b: f64, tol: f64) -> bool {
    if a.is_nan() || b.is_nan() {
        return a.is_nan() && b.is_nan();
    }
    if a == b {
        return true;
    }
    (a - b).abs() <= tol * a.abs().max(b.abs()).max(1e-3)
}

/// Whether *a* and *b* hold the same words, numbers equal to *tol*.
fn same_words(a: &str, b: &str, tol: f64) -> bool {
    let (p, q): (Vec<&str>, Vec<&str>) = (a.split_whitespace().collect(), b.split_whitespace().collect());
    p.len() == q.len()
        && p.iter().zip(&q).all(|(x, y)| {
            x == y || matches!((x.parse::<f64>(), y.parse::<f64>()), (Ok(u), Ok(v)) if close(u, v, tol))
        })
}

/// Why *got* is not *want* (`None`: it is, to *tol*).
fn differ(want: &Json, got: &Value, tol: f64, shape_only: bool) -> Option<String> {
    let describe = |v: &Value| match v {
        Value::Array(a) => format!("{}{:?}", a.dtype().name(), a.shape()),
        other => format!("{other:?}").chars().take(200).collect(),
    };
    match want {
        Json::Object(o) if o.contains_key("__array__") => {
            let spec = &o["__array__"];
            let Value::Array(a) = got else {
                return Some(format!("want an array {}, got {}", spec["dtype"], describe(got)));
            };
            let w = array(spec);
            if w.dtype() != a.dtype() || w.shape() != a.shape() {
                return Some(format!(
                    "want {}{:?}, got {}{:?}",
                    w.dtype().name(),
                    w.shape(),
                    a.dtype().name(),
                    a.shape()
                ));
            }
            if shape_only {
                return None;
            }
            let (x, y) = (Nd::from_array(&w), Nd::from_array(a));
            let tol = if matches!(w.dtype(), DType::F32 | DType::C64) { tol.max(2e-6) } else { tol };
            let bad = match (&x.data, &y.data) {
                (weave_nodes_array::nd::Data::Complex(p), weave_nodes_array::nd::Data::Complex(q)) => {
                    p.iter().zip(q).position(|(p, q)| !close(p.re, q.re, tol) || !close(p.im, q.im, tol))
                }
                _ => {
                    let (p, q) = (x.to_f64(), y.to_f64());
                    let (pi, qi) = (x.to_i64(), y.to_i64());
                    let ints = matches!(x.data, weave_nodes_array::nd::Data::Int(_));
                    (0..p.len()).position(|k| if ints { pi[k] != qi[k] } else { !close(p[k], q[k], tol) })
                }
            };
            bad.map(|k| {
                let show = |n: &Nd| match &n.data {
                    weave_nodes_array::nd::Data::Complex(v) => format!("{:?}", v[k]),
                    weave_nodes_array::nd::Data::Int(v) => v[k].to_string(),
                    _ => format!("{:?}", n.to_f64()[k]),
                };
                format!("element {k}: want {}, got {}", show(&x), show(&y))
            })
        }
        Json::Object(o) if o.contains_key("__complex__") => {
            let z = &o["__complex__"];
            match got.as_array() {
                Some(a) if a.dtype().is_complex() && a.shape().iter().product::<usize>() == 1 => {
                    let n = Nd::from_array(&a);
                    let g = n.to_c()[0];
                    (!close(g.re, float(&z[0]), tol) || !close(g.im, float(&z[1]), tol))
                        .then(|| format!("want {z}, got {g}"))
                }
                _ => Some(format!("want complex {z}, got {}", describe(got))),
            }
        }
        Json::Bool(b) => (got != &Value::Bool(*b)).then(|| format!("want {b}, got {}", describe(got))),
        Json::Number(n) if n.is_i64() || n.is_u64() => match got {
            Value::Int(i) if Some(*i) == n.as_i64() || shape_only => None,
            _ => Some(format!("want int {n}, got {}", describe(got))),
        },
        Json::Number(_) | Json::String(_) if !matches!(want.as_str(), Some(s) if !s.starts_with("__")) => {
            match got {
                Value::Float(f) if shape_only || close(*f, float(want), tol) => None,
                _ => Some(format!("want float {want}, got {}", describe(got))),
            }
        }
        Json::String(s) => match got {
            Value::Str(g) if &**g == s => None,
            // A status that prints a SciPy port's number: the same text,
            // its numbers to the kind's tolerance.
            Value::Str(g) if tol > 1e-12 && same_words(s, g, tol) => None,
            _ => Some(format!("want {s:?}, got {}", describe(got))),
        },
        Json::Array(items) => match got {
            Value::List(g) if g.len() == items.len() => {
                items.iter().zip(g.iter()).find_map(|(w, g)| differ(w, g, tol, shape_only))
            }
            _ => Some(format!("want a list of {}, got {}", items.len(), describe(got))),
        },
        Json::Null => (!got.is_none()).then(|| format!("want None, got {}", describe(got))),
        other => Some(format!("unhandled {other}")),
    }
}

/// The relative tolerance of class *kind*'s numbers: the SciPy ports agree
/// to about 1e-9 (their special functions are not SciPy's Cephes).
fn tolerance(kind: &str) -> f64 {
    match kind {
        "Correlation" | "TTest" | "NormalityTest" | "OneWayAnova" => 1e-9,
        _ => 1e-12,
    }
}

#[test]
fn every_node_computes_what_v6_computed() {
    let rows: Json = serde_json::from_str(SAMPLES).unwrap();
    let catalog = weave_nodes_array::catalog();
    let mut failures: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut checked: BTreeMap<String, usize> = BTreeMap::new();
    for row in rows.as_array().unwrap() {
        let kind = row["kind"].as_str().unwrap();
        let Some(entry) = catalog.get(kind) else { continue };
        let random = row["random"].as_bool().unwrap_or(false);
        let inputs: ValueMap =
            row["inputs"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), decode(v))).collect();
        let mut kernel = (entry.make)();
        let mut ctx = Context::new(
            Arc::new(AtomicBool::new(false)),
            entry.spec.outputs.iter().map(|p| p.name.clone()).collect(),
        );
        if let Some(want_err) = row.get("error").and_then(Json::as_str) {
            match kernel.compute(&inputs, &mut ctx) {
                Err(e) if e.message == want_err => {
                    if let Some((_, got)) = ctx.displays().iter().find(|(k, _)| k == "status") {
                        failures.entry(kind.into()).or_default().push(format!(
                            "{}: expected no status display on error, got {got:?}",
                            row["inputs"]
                        ));
                    }
                }
                Err(e) => failures
                    .entry(kind.into())
                    .or_default()
                    .push(format!("{}: want error {want_err:?}, got {:?}", row["inputs"], e.message)),
                Ok(other) => failures
                    .entry(kind.into())
                    .or_default()
                    .push(format!("{}: want error {want_err:?}, got ok {other:?}", row["inputs"])),
            }
            *checked.entry(kind.into()).or_default() += 1;
            continue;
        }
        let outputs = match kernel.compute(&inputs, &mut ctx) {
            Ok(KernelOutput::Map(m)) => m,
            Ok(other) => panic!("{kind}: {other:?}"),
            Err(e) => {
                failures
                    .entry(kind.into())
                    .or_default()
                    .push(format!("{}: kernel error {e:?}", row["inputs"]));
                continue;
            }
        };
        let displays: BTreeMap<String, Value> = ctx.displays().iter().cloned().collect();
        let mut problems = Vec::new();
        let tol = tolerance(kind);
        for (name, want) in row["outputs"].as_object().unwrap() {
            match outputs.get(name) {
                None => problems.push(format!("no output {name}")),
                Some(got) => {
                    if let Some(why) = differ(want, got, tol, random) {
                        problems.push(format!("output {name}: {why}"));
                    }
                }
            }
        }
        for (name, want) in row["displays"].as_object().unwrap() {
            match displays.get(name) {
                None => problems.push(format!("no display {name}")),
                Some(got) => {
                    if let Some(why) = differ(want, got, tol, false) {
                        problems.push(format!("display {name}: {why}"));
                    }
                }
            }
        }
        *checked.entry(kind.into()).or_default() += 1;
        if !problems.is_empty() {
            let shown: String = row["inputs"].to_string().chars().take(400).collect();
            failures
                .entry(kind.into())
                .or_default()
                .push(format!("{shown}\n      {}", problems.join("\n      ")));
        }
    }
    let total: usize = failures.values().map(Vec::len).sum();
    let mut report = String::new();
    for (kind, list) in &failures {
        report +=
            &format!("\n== {kind}: {} of {} failed\n", list.len(), checked.get(kind).copied().unwrap_or(0));
        for f in list.iter().take(12) {
            report += &format!("  - {f}\n");
        }
    }
    eprintln!("checked: {checked:?}");
    assert!(total == 0, "{total} sample(s) differ from V6:{report}");
    assert_eq!(checked.len(), 32, "kinds checked: {:?}", checked.keys());
}

#[test]
fn dynamic_nodes_build_the_v6_facts_and_structures() {
    let samples: Json = serde_json::from_str(weave_nodes_array::STRUCTURES).unwrap();
    let catalog = weave_nodes_array::catalog();
    let mut checked = 0;
    for (kind, rows) in samples.as_object().unwrap() {
        let entry = catalog.get(kind).unwrap_or_else(|| panic!("{kind} is not in the catalog"));
        let hooks = (entry.make)().hooks().unwrap_or_else(|| panic!("{kind} has no hooks"));
        for row in rows.as_array().unwrap() {
            let values: ValueMap =
                row["values"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), decode(v))).collect();
            let facts = hooks.facts(&values).unwrap();
            assert_eq!(facts.to_json(), Some(row["facts"].clone()), "{kind} facts of {}", row["values"]);
            assert_eq!(
                weave_nodes_array::structure(kind, &row["facts"]),
                row["structure"],
                "{kind} structure of {}",
                row["facts"]
            );
            hooks.shape(&facts).unwrap();
            checked += 1;
        }
        assert!(!entry.spec.facts.is_none(), "{kind} has no initial facts");
    }
    assert_eq!(samples.as_object().unwrap().len(), 13);
    assert!(checked > 0);
}

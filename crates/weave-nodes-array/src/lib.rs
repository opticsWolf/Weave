// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-nodes-array`: Weave's array, statistics and signal nodes as native kernels.
//!
//! Each node is a port of a V6 `weave.plugins.numpy` node: the same class
//! name, ports, controls and saved state, so a `.weave` file saved by V6
//! loads onto it, and the same results, dtypes and status texts. The
//! declarations are V6's own (`declarations/*.json`, written by
//! `export_declarations.py`); `tests/parity.rs` holds every node to what V6
//! computed for the inputs in `samples.py` (`declarations/samples.json`),
//! to the state manifest, and each dynamic node to the facts and structure
//! V6 builds (`declarations/structures.json`).
//!
//! The arithmetic is NumPy's, ported: [`nd`] is the array and NumPy's type
//! resolution, [`ufunc`] the element-wise functions, [`reduce`] the
//! reductions (pairwise summation, NaN variants, percentiles) and
//! [`stats`] the SciPy tests the analysis nodes call.

use std::sync::{Arc, OnceLock};

use serde_json::Value as Json;
use weave_core::declaration::Declaration;
use weave_core::kernels::{Catalog, Entry};
use weave_core::node::{Hooks, Kernel, KernelError, KernelOutput, Shape, Ui};
use weave_core::value::{Value, ValueMap};

pub mod analysis;
pub mod arrange;
pub mod charts;
pub mod create;
pub mod math;
pub mod nd;
pub mod reduce;
pub mod science;
pub mod stats;
pub mod tests_nodes;
pub mod ufunc;
pub mod views;
pub mod write_chart;

/// The V6 declarations, by file (one per `weave.plugins.numpy.nodes` module).
const DECLARATIONS: &[&str] = &[
    include_str!("../declarations/arithmetic.json"),
    include_str!("../declarations/arrange.json"),
    include_str!("../declarations/array.json"),
    include_str!("../declarations/array_ops.json"),
    include_str!("../declarations/charts.json"),
    include_str!("../declarations/complex_combiner.json"),
    include_str!("../declarations/constant.json"),
    include_str!("../declarations/correlation.json"),
    include_str!("../declarations/histogram.json"),
    include_str!("../declarations/hypothesis.json"),
    include_str!("../declarations/linalg.json"),
    include_str!("../declarations/list_to_array.json"),
    include_str!("../declarations/logic.json"),
    include_str!("../declarations/outlier.json"),
    include_str!("../declarations/range.json"),
    include_str!("../declarations/range_nd.json"),
    include_str!("../declarations/reduction.json"),
    include_str!("../declarations/rolling.json"),
    include_str!("../declarations/science.json"),
    include_str!("../declarations/signal_generator.json"),
    include_str!("../declarations/slicer.json"),
    include_str!("../declarations/statistics.json"),
    include_str!("../declarations/unary_math.json"),
    include_str!("../declarations/write_chart.json"),
];

/// V6's facts and structures of the dynamic nodes, for the parity tests.
pub const STRUCTURES: &str = include_str!("../declarations/structures.json");

/// This suite's declarations, read once by [`weave_stdlib::Suite`].
fn table() -> &'static weave_stdlib::Suite {
    static TABLE: OnceLock<weave_stdlib::Suite> = OnceLock::new();
    TABLE.get_or_init(|| weave_stdlib::Suite::new("weave-nodes-array", DECLARATIONS))
}

/// The declaration of class *kind*. Panics on a kind this crate does not
/// carry: a kernel only asks for its own.
pub fn declaration(kind: &str) -> Arc<Declaration> {
    table().declaration(kind)
}

/// Every class this crate ports, sorted.
pub fn kinds() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = entries().iter().map(|e| e.kind).collect();
    out.sort_unstable();
    out
}

fn make<K: Kernel + Default + 'static>() -> Box<dyn Kernel> {
    Box::<K>::default()
}

fn canonical_ports(ports: &mut [weave_core::node::PortSpec]) {
    for p in ports {
        p.datatype = weave_stdlib::canonical_type(&p.datatype);
    }
}

/// The catalog entry of class *kind* (its catalog kind is the class name).
pub(crate) fn entry<K: Kernel + Default + 'static>(kind: &'static str) -> Entry {
    let mut e = Entry::new(kind, (*declaration(kind)).clone(), make::<K>);
    canonical_ports(&mut e.spec.inputs);
    canonical_ports(&mut e.spec.outputs);
    if declaration(kind).structure.keys.is_empty() {
        return e;
    }
    let facts = initial_facts(kind);
    let shape = shape_of(kind, &facts).expect("the initial shape builds");
    e.spec.inputs = shape.inputs;
    e.spec.outputs = shape.outputs;
    e.spec.params = shape.params;
    e.spec.facts = Value::from_json(&facts);
    e
}

/// The facts a dynamic class starts with (its facts for no values).
fn initial_facts(kind: &str) -> Json {
    views::facts(kind, &ValueMap::new())
}

/// The V6 `structure()` of dynamic class *kind* for *facts*, as JSON
/// (`{"inputs", "outputs", "controls"}`, as V6 serializes them).
pub fn structure(kind: &str, facts: &Json) -> Json {
    views::structure(kind, facts)
}

fn shape_of(kind: &str, facts: &Json) -> Result<Shape, KernelError> {
    weave_stdlib::shape(&declaration(kind), &structure(kind, facts))
}

/// The hooks of a dynamic class: its facts and shape (no actions).
pub(crate) struct DynamicHooks(pub &'static str);
impl Hooks for DynamicHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        Ok(Value::from_json(&views::facts(self.0, values)))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        shape_of(self.0, &facts.to_json().unwrap_or(Json::Null))
    }
}

/// Every native kernel of the NumPy suite.
pub fn entries() -> Vec<Entry> {
    let mut out = math::entries();
    out.extend(create::entries());
    out.extend(analysis::entries());
    out.extend(charts::entries());
    out.extend(write_chart::entries());
    out.extend(stats::entries());
    out.extend(tests_nodes::entries());
    out.extend(views::entries());
    out.extend(arrange::entries());
    out.extend(science::entries());
    out
}

/// The NumPy suite's kernels added to *catalog*.
pub fn register(catalog: &mut Catalog) {
    for e in entries() {
        catalog.add(e);
    }
}

/// The core's catalog with the standard library and the NumPy suite.
pub fn catalog() -> Catalog {
    let mut c = weave_stdlib::catalog();
    register(&mut c);
    c
}

// --- kernel helpers ---------------------------------------------------------

/// `{port: value}` as a kernel's result.
pub(crate) fn out<const N: usize>(items: [(&str, Value); N]) -> Result<KernelOutput, KernelError> {
    Ok(KernelOutput::Map(items.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<ValueMap>()))
}

/// The value of *name* in *inputs*, else `Value::None`.
pub(crate) fn get<'a>(inputs: &'a ValueMap, name: &str) -> &'a Value {
    static NONE: Value = Value::None;
    inputs.get(name).unwrap_or(&NONE)
}

/// `inputs.get(name, default)`.
pub(crate) fn get_or(inputs: &ValueMap, name: &str, default: Value) -> Value {
    inputs.get(name).cloned().unwrap_or(default)
}

/// `str(inputs.get(name, default))`.
pub(crate) fn get_str(inputs: &ValueMap, name: &str, default: &str) -> String {
    match inputs.get(name) {
        Some(v) => weave_stdlib::py::str(v),
        None => default.to_string(),
    }
}

/// Convert `inputs.get(name, default)` to a float, using the control's visible *label* on error.
pub(crate) fn get_f64(inputs: &ValueMap, name: &str, label: &str, default: f64) -> Result<f64, String> {
    weave_stdlib::py::float_for(label, &get_or(inputs, name, Value::Float(default)))
}

/// Convert `inputs.get(name, default)` to a 64-bit integer, using the control's visible *label* on error.
pub(crate) fn get_i64(inputs: &ValueMap, name: &str, label: &str, default: i64) -> Result<i64, String> {
    weave_stdlib::py::int_for(label, &get_or(inputs, name, Value::Int(default)))
}

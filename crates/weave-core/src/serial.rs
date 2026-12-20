// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Graph files: `weave.engine.serializer`'s `weave-headless-1.0` format.
//!
//! The same JSON both ways, so a graph saved by the Python headless
//! engine loads here (for classes the [`Catalog`] has) and a graph saved
//! here loads in Python:
//!
//! ```json
//! {"format": "weave-headless-1.0",
//!  "nodes": [{"id": "...", "class": "PythonArithmeticNode", "title": "...",
//!             "inputs": [["A", "float"], ...], "outputs": [...],
//!             "state": {"widget_data": {"op": "Add (A + B)", "B": 1.0}}}],
//!  "connections": [{"source": ["<id>", "out"], "target": ["<id>", "A"]}]}
//! ```
//!
//! Node state follows the Python hosts: a plain `HeadlessNode` saves
//! `source_values`; a definition-backed node saves its persisted
//! parameters as `widget_data` and its kernel state as `logic_state`.

use std::collections::HashMap;

use serde_json::{json, Map, Value as J};

use crate::engine::{Engine, NodeId};
use crate::kernels::{core::Source, Catalog};
use crate::node::{NodeSpec, PortSpec};
use crate::value::Value;

pub const FORMAT: &str = "weave-headless-1.0";

/// The class name Python uses for a plain headless node.
pub const PLAIN: &str = "HeadlessNode";

#[derive(Debug, thiserror::Error)]
pub enum SerialError {
    #[error("unsupported graph format {0:?} (expected {FORMAT:?})")]
    Format(String),
    #[error("malformed graph file: {0}")]
    Malformed(String),
    #[error("node {0:?}: parameter {1:?} holds a value with no JSON form")]
    Opaque(String, String),
}

/// A node's recent paths as saved (`path_history`: `{control: [paths]}`),
/// or `None` when no path control has any.
pub fn path_history_json(engine: &Engine, id: NodeId) -> Option<J> {
    let params = engine.node(id).map(|n| n.params()).ok()?;
    let saved: Map<String, J> = params
        .iter()
        .filter(|(_, p)| p.history > 0 && !p.recent.is_empty())
        .map(|(name, p)| (name.clone(), json!(p.recent)))
        .collect();
    (!saved.is_empty()).then_some(J::Object(saved))
}

/// Put a saved `path_history` back. Reads `{control: [paths]}` and the
/// plain list the hand-written Excel nodes saved, which goes to the node's
/// first path control that keeps a history. Unknown controls are skipped.
pub fn restore_path_history(engine: &mut Engine, id: NodeId, saved: &J) {
    let first = || -> Option<String> {
        engine.node(id).map(|n| n.params()).ok()?.iter().find(|(_, p)| p.history > 0).map(|(n, _)| n.clone())
    };
    let pairs: Vec<(String, &Vec<J>)> = match saved {
        J::Object(m) => m.iter().filter_map(|(n, v)| Some((n.clone(), v.as_array()?))).collect(),
        J::Array(list) => first().map(|n| vec![(n, list)]).unwrap_or_default(),
        _ => Vec::new(),
    };
    for (name, paths) in pairs {
        let paths = paths.iter().filter_map(J::as_str).map(str::to_string).collect();
        engine.node_mut(id).and_then(|mut n| n.set_recent(&name, paths)).ok();
    }
}

fn port_list(ports: Vec<(String, String)>) -> J {
    J::Array(ports.into_iter().map(|(n, t)| json!([n, t])).collect())
}

/// Serialize `nodes` (all if `None`) and the wires among them.
pub fn save(engine: &Engine, nodes: Option<&[NodeId]>) -> Result<J, SerialError> {
    let ids: Vec<NodeId> = match nodes {
        Some(n) => n.to_vec(),
        None => engine.graph().node_ids(),
    };
    let included: HashMap<NodeId, String> =
        ids.iter().filter_map(|&id| Some((id, engine.node(id).map(|n| n.uid()).ok()?.to_string()))).collect();
    let mut entries = Vec::new();
    for &id in &ids {
        let Ok(class) = engine.node(id).map(|n| n.class_name()) else { continue };
        let mut state = Map::new();
        let kernel_state = engine.node(id).map(|n| n.kernel_state()).unwrap_or_default();
        if class == PLAIN {
            if let Value::Map(m) = &kernel_state {
                if !m.is_empty() {
                    state.insert("source_values".into(), kernel_state.to_json().unwrap_or(J::Null));
                }
            }
        } else {
            let mut data = Map::new();
            for (name, param) in engine.node(id).expect("live").params() {
                if !param.persist {
                    continue;
                }
                let v = param
                    .value
                    .to_json()
                    .ok_or_else(|| SerialError::Opaque(included[&id].clone(), name.clone()))?;
                data.insert(name.clone(), v);
            }
            state.insert("widget_data".into(), J::Object(data));
            if let Some(recent) = path_history_json(engine, id) {
                state.insert("path_history".into(), recent);
            }
            if !kernel_state.is_none() {
                if let Some(j) = kernel_state.to_json() {
                    state.insert("logic_state".into(), j);
                }
            }
        }
        entries.push(json!({
            "id": included[&id],
            "class": class,
            "title": engine.node(id).map(|n| n.title()).unwrap_or_default(),
            "inputs": port_list(engine.node(id).map(|n| n.inputs()).unwrap_or_default()),
            "outputs": port_list(engine.node(id).map(|n| n.outputs()).unwrap_or_default()),
            "state": J::Object(state),
        }));
    }
    let mut connections = Vec::new();
    for (src, out, dst, input) in engine.graph().connections() {
        if let (Some(s), Some(d)) = (included.get(&src), included.get(&dst)) {
            connections.push(json!({"source": [s, out], "target": [d, input]}));
        }
    }
    Ok(json!({"format": FORMAT, "nodes": entries, "connections": connections}))
}

fn ports_of(entry: &J, key: &str) -> Vec<PortSpec> {
    entry
        .get(key)
        .and_then(J::as_array)
        .map(|ports| {
            ports
                .iter()
                .filter_map(|p| {
                    let pair = p.as_array()?;
                    Some(PortSpec {
                        name: pair.first()?.as_str()?.to_string(),
                        datatype: pair.get(1).and_then(J::as_str).unwrap_or("any").to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Rebuild a graph saved by [`save`] (or by Python's `save_graph`).
///
/// Classes the catalog does not know become plain source nodes with the
/// saved ports (structure kept, logic not), as in Python; each such
/// fallback, and each wire that cannot be restored, is reported in the
/// returned warnings.
pub fn load(
    engine: &mut Engine,
    data: &J,
    catalog: &Catalog,
) -> Result<(Vec<NodeId>, Vec<String>), SerialError> {
    let format = data.get("format").and_then(J::as_str).unwrap_or_default();
    if format != FORMAT {
        return Err(SerialError::Format(format.to_string()));
    }
    let mut warnings = Vec::new();
    let mut by_uid: HashMap<String, NodeId> = HashMap::new();
    let mut ids = Vec::new();
    let empty = Vec::new();
    let nodes = data.get("nodes").and_then(J::as_array).unwrap_or(&empty);
    for entry in nodes {
        let class = entry.get("class").and_then(J::as_str).unwrap_or(PLAIN);
        let state = entry.get("state").cloned().unwrap_or(J::Null);
        let id = match catalog.for_class(class) {
            Some(known) => {
                let id = engine.add_node(&known.spec, (known.make)());
                let saved_in: Vec<String> = ports_of(entry, "inputs").into_iter().map(|p| p.name).collect();
                let saved_out: Vec<String> = ports_of(entry, "outputs").into_iter().map(|p| p.name).collect();
                for name in saved_in.iter().chain(&saved_out) {
                    let known_port =
                        known.spec.inputs.iter().chain(&known.spec.outputs).any(|p| &p.name == name);
                    if !known_port {
                        warnings
                            .push(format!("{class}: saved port {name:?} is not in the native kernel's spec"));
                    }
                }
                if let Some(J::Object(data)) = state.get("widget_data") {
                    for (name, v) in data {
                        if engine
                            .node_mut(id)
                            .and_then(|mut n| n.set_param_quiet(name, Value::from_json(v)))
                            .is_err()
                        {
                            warnings.push(format!("{class}: no parameter {name:?}"));
                        }
                    }
                }
                if let Some(logic) = state.get("logic_state") {
                    engine.node_mut(id).and_then(|mut n| n.set_kernel_state(&Value::from_json(logic))).ok();
                }
                if let Some(recent) = state.get("path_history") {
                    restore_path_history(engine, id, recent);
                }
                id
            }
            None => {
                if class != PLAIN {
                    warnings.push(format!(
                        "class {class:?} has no native kernel -- rebuilt as a plain node (structure only)"
                    ));
                }
                let mut spec = NodeSpec::new(PLAIN);
                spec.inputs = ports_of(entry, "inputs");
                spec.outputs = ports_of(entry, "outputs");
                let mut source = Source::default();
                if let Some(J::Object(values)) = state.get("source_values") {
                    for (k, v) in values {
                        source.values.insert(k.clone(), Value::from_json(v));
                    }
                }
                // Saved again as "HeadlessNode", as Python's fallback is.
                engine.add_node(&spec, Box::new(source))
            }
        };
        if let Some(title) = entry.get("title").and_then(J::as_str) {
            engine.set_title(id, title).ok();
        }
        if let Some(uid) = entry.get("id").and_then(J::as_str) {
            engine.node_mut(id).and_then(|mut n| n.set_uid(uid)).ok();
            by_uid.insert(uid.to_string(), id);
        }
        ids.push(id);
    }
    let conns = data.get("connections").and_then(J::as_array).unwrap_or(&empty);
    for conn in conns {
        let end = |key: &str| -> Option<(String, String)> {
            let pair = conn.get(key)?.as_array()?;
            Some((pair.first()?.as_str()?.to_string(), pair.get(1)?.as_str()?.to_string()))
        };
        let (Some((s_uid, s_port)), Some((d_uid, d_port))) = (end("source"), end("target")) else {
            return Err(SerialError::Malformed("connection without source/target".into()));
        };
        match (by_uid.get(&s_uid), by_uid.get(&d_uid)) {
            (Some(&src), Some(&dst)) => {
                if let Err(e) = engine.connect(src, &s_port, dst, &d_port, false) {
                    warnings.push(format!("dropping connection: {e}"));
                }
            }
            _ => warnings.push(format!("dropping connection with unknown node ({s_uid} -> {d_uid})")),
        }
    }
    Ok((ids, warnings))
}

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The op schema (`weave-ops 1`): every document op as JSON.
//!
//! The one way a client says "change the graph". Each op is an object
//! with an `"op"` tag; nodes are addressed by uid:
//!
//! ```json
//! {"op": "add_node", "uid": "…", "kind": "PythonArithmeticNode", "title": "Math",
//!  "pos": [0, 0], "size": null, "minimized": false, "color": null,
//!  "state": "NORMAL", "params": {"B": 2.0}, "record": null, "facts": null}
//! {"op": "remove_node", "uid": "…"}
//! {"op": "connect", "src": "…", "output": "result", "dst": "…", "input": "A"}
//! {"op": "disconnect", "dst": "…", "input": "A"}
//! {"op": "set_param", "uid": "…", "name": "B", "value": 3.0}
//! {"op": "set_title", "uid": "…", "title": "Mixer"}
//! {"op": "set_state", "uid": "…", "state": "DISABLED"}
//! {"op": "set_meta", "uid": "…", "pos": [10, 20], "size": [180, 100], "minimized": false}
//! {"op": "set_color", "uid": "…", "color": 3}
//! {"op": "add_port", "uid": "…", "name": "x", "datatype": "float", "output": false, "description": ""}
//! {"op": "remove_port", "uid": "…", "name": "x", "output": false}
//! {"op": "add_group", "spec": {"uuid": "…", "members": ["…", "…"], …}}
//! {"op": "remove_group", "uid": "…"}
//! ```
//!
//! An op's inverse comes back in the same form. A host op (a command only
//! its host can apply, R5d-1) has no JSON form: `{"op": "host"}`.

use serde_json::{Map, Value as J, json};
use weave_core::document::{Group, NodeMeta, NodeSnapshot, Op};
use weave_core::node::NodeState;
use weave_core::value::Value;

use crate::RpcError;

/// The op kinds, in the order the schema lists them.
pub const OP_KINDS: [&str; 13] = [
    "add_node",
    "remove_node",
    "connect",
    "disconnect",
    "set_param",
    "set_title",
    "set_state",
    "set_meta",
    "set_color",
    "add_port",
    "remove_port",
    "add_group",
    "remove_group",
];

/// Read a JSON object's fields, with errors that name the op and field.
pub(crate) struct Fields<'a> {
    pub(crate) what: &'a str,
    pub(crate) obj: &'a Map<String, J>,
}

impl<'a> Fields<'a> {
    pub(crate) fn of(what: &'a str, value: &'a J) -> Result<Self, RpcError> {
        value
            .as_object()
            .map(|obj| Fields { what, obj })
            .ok_or_else(|| RpcError::params(format!("{what}: expected an object, got {value}")))
    }
    pub(crate) fn get(&self, key: &str) -> Option<&'a J> {
        self.obj.get(key).filter(|v| !v.is_null())
    }
    pub(crate) fn str(&self, key: &str) -> Result<String, RpcError> {
        self.get(key)
            .and_then(J::as_str)
            .map(str::to_string)
            .ok_or_else(|| RpcError::params(format!("{}: \"{key}\" must be a string", self.what)))
    }
    pub(crate) fn opt_str(&self, key: &str) -> Result<Option<String>, RpcError> {
        match self.get(key) {
            None => Ok(None),
            Some(J::String(s)) => Ok(Some(s.clone())),
            Some(other) => {
                Err(RpcError::params(format!("{}: \"{key}\" must be a string, got {other}", self.what)))
            }
        }
    }
    pub(crate) fn bool_or(&self, key: &str, default: bool) -> Result<bool, RpcError> {
        match self.get(key) {
            None => Ok(default),
            Some(J::Bool(b)) => Ok(*b),
            Some(other) => {
                Err(RpcError::params(format!("{}: \"{key}\" must be true or false, got {other}", self.what)))
            }
        }
    }
    pub(crate) fn pair(&self, key: &str) -> Result<Option<(f64, f64)>, RpcError> {
        match self.get(key) {
            None => Ok(None),
            Some(v) => match v.as_array().map(Vec::as_slice) {
                Some([a, b]) if a.is_number() && b.is_number() => {
                    Ok(Some((a.as_f64().unwrap_or(0.0), b.as_f64().unwrap_or(0.0))))
                }
                _ => Err(RpcError::params(format!("{}: \"{key}\" must be [x, y], got {v}", self.what))),
            },
        }
    }
    pub(crate) fn int(&self, key: &str) -> Result<Option<i64>, RpcError> {
        match self.get(key) {
            None => Ok(None),
            Some(v) => v.as_i64().map(Some).ok_or_else(|| {
                RpcError::params(format!("{}: \"{key}\" must be an integer, got {v}", self.what))
            }),
        }
    }
    pub(crate) fn state(&self, key: &str) -> Result<Option<NodeState>, RpcError> {
        match self.opt_str(key)? {
            None => Ok(None),
            Some(name) => NodeState::parse(&name).map(Some).ok_or_else(|| {
                RpcError::params(format!(
                    "{}: unknown state {name:?} (NORMAL, PASSTHROUGH, DISABLED)",
                    self.what
                ))
            }),
        }
    }
    pub(crate) fn value(&self, key: &str) -> Result<Value, RpcError> {
        self.obj
            .get(key)
            .map(Value::from_json)
            .ok_or_else(|| RpcError::params(format!("{}: \"{key}\" is missing", self.what)))
    }
}

fn pair_json(p: (f64, f64)) -> J {
    json!([p.0, p.1])
}

/// An op from its JSON form. `add_node` without a uid gets a new one.
pub fn op_from_json(value: &J) -> Result<Op, RpcError> {
    let f = Fields::of("op", value)?;
    let kind = f.str("op")?;
    let f = Fields { what: kind.as_str(), obj: f.obj };
    Ok(match kind.as_str() {
        "add_node" => {
            let params = match f.get("params") {
                None => Vec::new(),
                Some(J::Object(m)) => m.iter().map(|(k, v)| (k.clone(), Value::from_json(v))).collect(),
                Some(other) => {
                    return Err(RpcError::params(format!(
                        "add_node: \"params\" must be an object, got {other}"
                    )));
                }
            };
            let class_name = f.str("kind")?;
            Op::AddNode(Box::new(NodeSnapshot {
                uid: f.opt_str("uid")?.unwrap_or_else(weave_core::engine::new_uid),
                title: f.opt_str("title")?.unwrap_or_else(|| class_name.clone()),
                class_name,
                params,
                kernel_state: f.get("record").map(Value::from_json).unwrap_or_default(),
                state: f.state("state")?.unwrap_or(NodeState::Normal),
                meta: NodeMeta {
                    pos: f.pair("pos")?.unwrap_or_default(),
                    size: f.pair("size")?,
                    minimized: f.bool_or("minimized", false)?,
                    ports_collapsed: f.bool_or("ports_collapsed", false)?,
                    color: f.int("color")?,
                },
                facts: f.get("facts").map(Value::from_json).unwrap_or_default(),
            }))
        }
        "remove_node" => Op::RemoveNode { uid: f.str("uid")? },
        "connect" => Op::Connect {
            src: f.str("src")?,
            output: f.str("output")?,
            dst: f.str("dst")?,
            input: f.str("input")?,
        },
        "disconnect" => Op::Disconnect { dst: f.str("dst")?, input: f.str("input")? },
        "set_param" => Op::SetParam { uid: f.str("uid")?, name: f.str("name")?, value: f.value("value")? },
        "set_title" => Op::SetTitle { uid: f.str("uid")?, title: f.str("title")? },
        "set_state" => Op::SetState {
            uid: f.str("uid")?,
            state: f.state("state")?.ok_or_else(|| RpcError::params("set_state: \"state\" is missing"))?,
        },
        "set_meta" => Op::SetMeta {
            uid: f.str("uid")?,
            meta: NodeMeta {
                pos: f.pair("pos")?.ok_or_else(|| RpcError::params("set_meta: \"pos\" is missing"))?,
                size: f.pair("size")?,
                minimized: f.bool_or("minimized", false)?,
                ports_collapsed: f.bool_or("ports_collapsed", false)?,
                color: None,
            },
        },
        "set_color" => Op::SetColor { uid: f.str("uid")?, color: f.int("color")? },
        "add_port" => Op::AddPort {
            uid: f.str("uid")?,
            name: f.str("name")?,
            datatype: f.opt_str("datatype")?.unwrap_or_else(|| "any".into()),
            output: f.bool_or("output", false)?,
            description: f.opt_str("description")?.unwrap_or_default(),
        },
        "remove_port" => Op::RemovePort {
            uid: f.str("uid")?,
            name: f.str("name")?,
            output: f.bool_or("output", false)?,
            description: f.opt_str("description")?.unwrap_or_default(),
        },
        "add_group" => {
            let spec =
                f.get("spec").cloned().ok_or_else(|| RpcError::params("add_group: \"spec\" is missing"))?;
            Op::AddGroup(Box::new(Group::from_spec(spec).map_err(RpcError::doc)?))
        }
        "remove_group" => Op::RemoveGroup { uid: f.str("uid")? },
        "host" => return Err(RpcError::params("a host op has no JSON form: only its host applies it")),
        other => {
            return Err(RpcError::params(format!("unknown op {other:?} (one of {})", OP_KINDS.join(", "))));
        }
    })
}

/// An op as JSON; `value` turns a parameter value into JSON (an opaque
/// host value has no JSON form of its own).
pub fn op_to_json(op: &Op, value: &mut dyn FnMut(&Value) -> J) -> J {
    match op {
        Op::AddNode(s) => {
            let params: Map<String, J> = s.params.iter().map(|(k, v)| (k.clone(), value(v))).collect();
            json!({"op": "add_node", "uid": s.uid, "kind": s.class_name, "title": s.title,
                   "pos": pair_json(s.meta.pos), "size": s.meta.size.map(pair_json),
                   "minimized": s.meta.minimized, "ports_collapsed": s.meta.ports_collapsed,
                   "color": s.meta.color,
                   "state": s.state.name(), "params": params,
                   "record": if s.kernel_state.is_none() { J::Null } else { value(&s.kernel_state) },
                   "facts": s.facts.to_json()})
        }
        Op::RemoveNode { uid } => json!({"op": "remove_node", "uid": uid}),
        Op::Connect { src, output, dst, input } => {
            json!({"op": "connect", "src": src, "output": output, "dst": dst, "input": input})
        }
        Op::Disconnect { dst, input } => json!({"op": "disconnect", "dst": dst, "input": input}),
        Op::SetParam { uid, name, value: v } => {
            json!({"op": "set_param", "uid": uid, "name": name, "value": value(v)})
        }
        Op::SetTitle { uid, title } => json!({"op": "set_title", "uid": uid, "title": title}),
        Op::SetState { uid, state } => json!({"op": "set_state", "uid": uid, "state": state.name()}),
        Op::SetMeta { uid, meta } => json!({"op": "set_meta", "uid": uid, "pos": pair_json(meta.pos),
                                            "size": meta.size.map(pair_json), "minimized": meta.minimized,
                                            "ports_collapsed": meta.ports_collapsed}),
        Op::SetColor { uid, color } => json!({"op": "set_color", "uid": uid, "color": color}),
        Op::AddPort { uid, name, datatype, output, description } => json!({"op": "add_port", "uid": uid,
            "name": name, "datatype": datatype, "output": output, "description": description}),
        Op::RemovePort { uid, name, output, description } => json!({"op": "remove_port", "uid": uid,
            "name": name, "output": output, "description": description}),
        Op::AddGroup(g) => json!({"op": "add_group", "spec": g.spec}),
        Op::RemoveGroup { uid } => json!({"op": "remove_group", "uid": uid}),
        Op::Host(h) => json!({"op": "host", "uids": h.uids}),
    }
}

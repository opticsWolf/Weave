// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Sessions: the document saved and loaded (C1, `docs/RUST_UNTANGLE_PLAN.md` R8).
//!
//! A session file is the document as the core holds it -- every node in
//! engine order with its layout, parameters and ports, and every wire --
//! laid out as the canvas graph file Weave has always written, so every
//! reader of those files (older Weave builds, tools, scripts) reads this
//! one too:
//!
//! ```json
//! {"format": "weave-document-1",
//!  "meta": {"version": "4.3"}, "canvas": {},            <- the host's sections
//!  "nodes": [{"id": "…", "class": "PythonArithmeticNode", "state": {…},  <- the host's record
//!             "document": {"uid": "…", "class": "PythonArithmeticNode", "title": "Math",
//!                          "state": "NORMAL", "recorded": true,
//!                          "meta": {"pos": [200.0, 0.0], "size": null, "minimized": false,
//!                                   "color": null},
//!                          "inputs": [["A", "float"]], "outputs": [["result", "float"]],
//!                          "params": {"op": "Add (A + B)", "B": 2.0}}}],
//!  "connections": [{"source_node_id": "…", "target_node_id": "…",
//!                   "source_port_name": "out", "target_port_name": "A", "type": "NodeTrace"}],
//!  "groups": [{"uuid": "…", "members": ["…", "…"], …}],  <- the document's groups (C2)
//!  "panels": {…}, "view": {…}}                           <- the host's sections
//! ```
//!
//! * **A node entry** is the host's record of the node -- its kernel state;
//!   for a Qt canvas node the record `GraphSerializer` writes (class,
//!   version, `get_state()`) -- with the document's own fields under
//!   `"document"`. A node with no record is `{"id", "class", "document"}`
//!   (`"recorded": false`). A parameter with no JSON form is left to the
//!   record; with no record it is an error, never a silent loss.
//! * **Groups** are the document's ([`super::Group`], C2): each group's
//!   spec as the host gave it, in the order they were made, under the
//!   canvas file's `groups` key. A group whose members did not all load is
//!   dropped at load, and reported.
//! * **Sections** are the host's own top-level keys (panels, the view),
//!   written as given. `format`, `nodes`, `connections` and `groups` are
//!   the document's.
//! * **Byte-stable.** Saving a loaded session gives the same bytes: nodes in
//!   engine order (a load adds them in file order), wires sorted, keys in a
//!   fixed order, and no timestamp. [`to_text`] is the one text form.
//!
//! **Loading** builds the engine nodes first, through the factory, as undo
//! of a delete does (R5d-6): a canvas then builds its views from the
//! records and binds them by uid. A class the factory cannot build becomes
//! a *placeholder*: an opaque node with the saved ports, so its wires
//! survive. The document keeps its saved entry and writes it back as it
//! came -- only the position (the user may move it) and the record (the
//! host's, when a view has bound the node) are current -- so nothing of a
//! node whose plugin is missing is lost. The history starts empty and clean.
//!
//! A class the factory *refuses* ([`super::NodeFactory::reject_class`], a
//! retired legacy node class) is the other case: the session is refused as a
//! whole, before a node is added, so nothing of it loads as a ghost or as the
//! kind that would alias it.

use serde_json::{json, Map, Value as J};

use super::{Document, Group, NodeMeta};
use crate::engine::{Engine, EngineError, Event, NodeId};
use crate::node::{
    Context, Kernel, KernelError, KernelOutput, NodeSpec, NodeState, ParamSpec, PortSpec, Role,
};
use crate::value::{Value, ValueMap};

/// The session format this module writes and reads.
pub const FORMAT: &str = "weave-document-1";

/// Top-level keys the document writes itself; a host section may not use them.
const RESERVED: [&str; 4] = ["format", "nodes", "connections", "groups"];

#[derive(Debug, thiserror::Error)]
pub enum PersistError {
    #[error("unsupported session format {0:?} (expected {FORMAT:?})")]
    Format(String),
    #[error("malformed session file: {0}")]
    Malformed(String),
    #[error("node {0:?}: {1} holds a value with no JSON form")]
    Opaque(String, String),
    #[error("a node with uid {0:?} already exists")]
    Duplicate(String),
    /// A class the factory refuses to build (a retired legacy V6 class): the
    /// session is not loaded at all, rather than half loaded with ghosts.
    #[error("{0}")]
    UnsupportedLegacy(String),
    #[error(transparent)]
    Engine(#[from] EngineError),
}

/// One node a load made.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedNode {
    pub uid: String,
    pub class_name: String,
    /// The factory could not build the class: an opaque stand-in holding
    /// the saved ports and record.
    pub placeholder: bool,
}

/// What a load made, and what it could not.
#[derive(Clone, Debug, Default)]
pub struct Loaded {
    pub nodes: Vec<LoadedNode>,
    /// Wires that could not be made, as `"src.output -> dst.input: why"`.
    pub dropped_wires: Vec<String>,
    /// The groups made, by uid, in file order.
    pub groups: Vec<String>,
    /// Groups that could not be made, as `"uid: why"`.
    pub dropped_groups: Vec<String>,
    /// The host's sections (every other top-level key), as saved.
    pub sections: J,
}

/// What a [`Document::reconcile`] did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reconciled {
    /// Placeholders bound to their kind, by uid.
    pub bound: Vec<String>,
    /// Placeholders whose kind is still missing: they stay ghosts.
    pub missing: Vec<String>,
    /// Placeholders that could not be bound now (a job holds the node), or
    /// failed to (`"uid: why"`); they stay ghosts.
    pub failed: Vec<String>,
}

/// The stand-in for a class the factory cannot build: computes nothing,
/// keeps the saved record for the next save.
struct Placeholder {
    class_name: String,
    record: Value,
}

impl Kernel for Placeholder {
    fn compute(&mut self, _inputs: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        Err(KernelError::new(format!("class {:?} is not available in this session", self.class_name)))
    }
    fn get_state(&self) -> Value {
        self.record.clone()
    }
    fn set_state(&mut self, state: &Value) {
        self.record = state.clone();
    }
}

/// The session as text: two-space indent, a final newline.
pub fn to_text(session: &J) -> String {
    let mut text = serde_json::to_string_pretty(session).unwrap_or_else(|_| "{}".into());
    text.push('\n');
    text
}

/// A value as JSON, converting a host object to its native form first.
fn json_of(value: &Value) -> Option<J> {
    match value {
        Value::Opaque(_) => match value.native() {
            Value::Opaque(_) => None,
            native => native.to_json(),
        },
        other => other.to_json(),
    }
}

fn ports_json(ports: Vec<(String, String)>) -> J {
    J::Array(ports.into_iter().map(|(n, t)| json!([n, t])).collect())
}

fn ports_of(doc: &J, key: &str) -> Result<Vec<(String, String)>, PersistError> {
    let Some(list) = doc.get(key) else { return Ok(vec![]) };
    let list = list.as_array().ok_or_else(|| PersistError::Malformed(format!("{key:?} is not a list")))?;
    list.iter()
        .map(|p| match p.as_array().map(Vec::as_slice) {
            Some([J::String(n), J::String(t)]) => Ok((n.clone(), t.clone())),
            _ => Err(PersistError::Malformed(format!("bad port {p} in {key:?}"))),
        })
        .collect()
}

fn pair(v: &J) -> Option<(f64, f64)> {
    match v.as_array().map(Vec::as_slice) {
        Some([a, b]) => Some((a.as_f64()?, b.as_f64()?)),
        _ => None,
    }
}

fn meta_json(meta: &NodeMeta) -> J {
    let mut out = json!({
        "pos": [meta.pos.0, meta.pos.1],
        "size": meta.size.map(|(w, h)| json!([w, h])).unwrap_or(J::Null),
        "minimized": meta.minimized,
        "color": meta.color.map(J::from).unwrap_or(J::Null),
    });
    // Only when set, as Qt keeps it: files without it read the same.
    if meta.ports_collapsed {
        out["ports_collapsed"] = J::Bool(true);
    }
    out
}

fn meta_of(doc: &J) -> NodeMeta {
    let Some(m) = doc.get("meta") else { return NodeMeta::default() };
    NodeMeta {
        pos: m.get("pos").and_then(pair).unwrap_or_default(),
        size: m.get("size").and_then(pair),
        minimized: m.get("minimized").and_then(J::as_bool).unwrap_or(false),
        ports_collapsed: m.get("ports_collapsed").and_then(J::as_bool).unwrap_or(false),
        color: m.get("color").and_then(J::as_i64),
    }
}

/// One node entry, read: its uid and class, its document part and its
/// record (`None`: the node had none).
struct Entry<'a> {
    uid: String,
    class_name: String,
    doc: &'a J,
    record: Option<J>,
}

fn entry_of(entry: &J) -> Result<Entry<'_>, PersistError> {
    static EMPTY: J = J::Null;
    let obj = entry
        .as_object()
        .ok_or_else(|| PersistError::Malformed(format!("a node that is not an object: {entry}")))?;
    let doc = obj.get("document").unwrap_or(&EMPTY);
    let field = |k: &str| {
        doc.get(k)
            .and_then(J::as_str)
            .or_else(|| obj.get(if k == "uid" { "id" } else { k }).and_then(J::as_str))
    };
    let uid =
        field("uid").ok_or_else(|| PersistError::Malformed(format!("a node without an id: {entry}")))?;
    let class_name =
        field("class").ok_or_else(|| PersistError::Malformed(format!("a node without a class: {entry}")))?;
    let recorded = doc.get("recorded").and_then(J::as_bool).unwrap_or(true);
    let record = recorded.then(|| {
        let mut rec = obj.clone();
        rec.remove("document");
        J::Object(rec)
    });
    ports_of(doc, "inputs")?;
    ports_of(doc, "outputs")?;
    Ok(Entry { uid: uid.to_string(), class_name: class_name.to_string(), doc, record })
}

/// The load's refusal of retired classes, in file order: one class's reason,
/// or every class with its own -- the classes that share a reason grouped, so
/// the guidance is said once -- every class name quoted exactly once.
fn unsupported_legacy(refused: &[(String, String)]) -> String {
    if let [(class, reason)] = refused {
        return format!("unsupported legacy node class {class:?}: {reason}");
    }
    let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
    for (class, reason) in refused {
        match groups.iter_mut().find(|(r, _)| *r == reason.as_str()) {
            Some((_, classes)) => classes.push(class.as_str()),
            None => groups.push((reason.as_str(), vec![class.as_str()])),
        }
    }
    let listed: Vec<String> = groups
        .into_iter()
        .map(|(reason, classes)| {
            let names: Vec<String> = classes.iter().map(|c| format!("{c:?}")).collect();
            format!("{}: {reason}", names.join(", "))
        })
        .collect();
    format!("unsupported legacy node classes {}", listed.join("; "))
}

impl Document {
    /// The document as a session (see the module docs). `sections` is the
    /// host's own part: an object whose keys go at the top level (or null).
    pub fn save(&mut self, eng: &Engine, sections: J) -> Result<J, PersistError> {
        let sections = match sections {
            J::Null => Map::new(),
            J::Object(map) => map,
            other => return Err(PersistError::Malformed(format!("sections must be an object, not {other}"))),
        };
        if let Some(key) = RESERVED.iter().find(|k| sections.contains_key(**k)) {
            return Err(PersistError::Malformed(format!("{key:?} is the document's, not a section")));
        }
        let mut nodes = Vec::new();
        let mut uid_of = std::collections::HashMap::new();
        for id in eng.graph().node_ids() {
            let Ok(uid) = eng.node(id).map(|n| n.uid()).map(str::to_string) else { continue };
            uid_of.insert(id, uid.clone());
            nodes.push(self.save_node(eng, id, &uid)?);
        }
        let mut wires: Vec<(String, String, String, String)> = eng
            .graph()
            .connections()
            .into_iter()
            .filter_map(|(s, out, d, input)| {
                Some((uid_of.get(&s)?.clone(), out, uid_of.get(&d)?.clone(), input))
            })
            .collect();
        wires.sort();
        let connections = wires
            .into_iter()
            .map(|(src, output, dst, input)| {
                json!({"source_node_id": src, "target_node_id": dst,
                       "source_port_name": output, "target_port_name": input, "type": "NodeTrace"})
            })
            .collect();
        let mut out = Map::new();
        out.insert("format".into(), J::String(FORMAT.into()));
        out.extend(sections);
        out.insert("groups".into(), J::Array(self.groups().map(|g| g.spec.clone()).collect()));
        out.insert("nodes".into(), J::Array(nodes));
        out.insert("connections".into(), J::Array(connections));
        Ok(J::Object(out))
    }

    fn save_node(&mut self, eng: &Engine, id: NodeId, uid: &str) -> Result<J, PersistError> {
        let record = eng.node(id)?.kernel_state();
        let record = if record.is_none() {
            None
        } else {
            Some(json_of(&record).ok_or_else(|| PersistError::Opaque(uid.into(), "its record".into()))?)
        };
        // A placeholder: its saved entry, with the current position and record.
        if let Some(saved) = self.placeholders.get(uid) {
            if entry_of(saved)
                .is_ok_and(|e| e.class_name == eng.node(id).map(|n| n.class_name()).unwrap_or(""))
            {
                let mut entry = match &record {
                    Some(J::Object(rec)) => rec.clone(),
                    _ => saved.as_object().cloned().unwrap_or_default(),
                };
                let mut doc = saved.get("document").cloned().unwrap_or_else(|| J::Object(Map::new()));
                let pos = self.meta(uid).pos;
                if let Some(J::Object(meta)) = doc.get_mut("meta") {
                    meta.insert("pos".into(), json!([pos.0, pos.1]));
                }
                entry.remove("document");
                entry.insert("document".into(), doc);
                return Ok(J::Object(entry));
            }
        }
        let mut params = Map::new();
        for (name, p) in eng.node(id)?.params() {
            if matches!(p.role, Role::Display | Role::Output | Role::Action) {
                continue;
            }
            match json_of(&p.value) {
                Some(v) => {
                    params.insert(name.clone(), v);
                }
                // The host's record carries what JSON cannot.
                None if record.is_some() => {}
                None => return Err(PersistError::Opaque(uid.into(), format!("parameter {name:?}"))),
            }
        }
        let class_name = eng.node(id)?.class_name().to_string();
        let mut doc = Map::new();
        doc.insert("uid".into(), J::String(uid.into()));
        doc.insert("class".into(), J::String(class_name.clone()));
        doc.insert("title".into(), J::String(eng.node(id)?.title().to_string()));
        doc.insert("state".into(), J::String(eng.node(id)?.state().name().into()));
        doc.insert("recorded".into(), J::Bool(record.is_some()));
        doc.insert("meta".into(), meta_json(&self.meta(uid)));
        doc.insert("inputs".into(), ports_json(eng.node(id)?.inputs()));
        doc.insert("outputs".into(), ports_json(eng.node(id)?.outputs()));
        doc.insert("params".into(), J::Object(params));
        if let Some(recent) = crate::serial::path_history_json(eng, id) {
            doc.insert("path_history".into(), recent);
        }
        // A dynamic node's facts (R6): a load rebuilds its shape from them
        // before its values are put back. A static node writes none.
        let facts = eng.node(id)?.facts();
        if !facts.is_none() {
            let facts = json_of(facts).ok_or_else(|| PersistError::Opaque(uid.into(), "its facts".into()))?;
            doc.insert("facts".into(), facts);
        }
        let mut entry = match record {
            Some(J::Object(rec)) => rec,
            Some(other) => {
                return Err(PersistError::Malformed(format!(
                    "node {uid:?}: a record must be an object, not {other}"
                )))
            }
            None => {
                let mut bare = Map::new();
                bare.insert("id".into(), J::String(uid.into()));
                bare.insert("class".into(), J::String(class_name));
                bare
            }
        };
        entry.remove("document");
        entry.insert("document".into(), J::Object(doc));
        Ok(J::Object(entry))
    }

    /// Load a session into `eng` (see the module docs). The nodes are
    /// added to what the engine holds; a uid it already holds is refused,
    /// and a refused load leaves the engine as it was. The history is
    /// cleared and marked clean.
    pub fn load(&mut self, eng: &mut Engine, session: &J) -> Result<Loaded, PersistError> {
        let format = session.get("format").and_then(J::as_str).unwrap_or("");
        if format != FORMAT {
            return Err(PersistError::Format(format.into()));
        }
        let entries = session
            .get("nodes")
            .and_then(J::as_array)
            .ok_or_else(|| PersistError::Malformed("no \"nodes\" list".into()))?;
        // Check everything that can refuse before touching the engine.
        let mut seen = std::collections::HashSet::new();
        for entry in entries {
            let e = entry_of(entry)?;
            if !seen.insert(e.uid.clone()) {
                return Err(PersistError::Malformed(format!("uid {:?} appears twice", e.uid)));
            }
            if self.resolve(eng, &e.uid).is_ok() {
                return Err(PersistError::Duplicate(e.uid));
            }
        }
        // A class the factory refuses is refused here too: a session holding
        // a retired one does not half load, and the engine keeps what it had.
        let mut refused: Vec<(String, String)> = Vec::new();
        for entry in entries {
            let class_name = entry_of(entry)?.class_name.to_string();
            if let Some(reason) = self.factory.reject_class(&class_name) {
                if !refused.iter().any(|(class, _)| class == &class_name) {
                    refused.push((class_name, reason));
                }
            }
        }
        if !refused.is_empty() {
            return Err(PersistError::UnsupportedLegacy(unsupported_legacy(&refused)));
        }
        let sections: Map<String, J> = session
            .as_object()
            .map(|o| {
                o.iter()
                    .filter(|(k, _)| !RESERVED.contains(&k.as_str()))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let mut loaded = Loaded { sections: J::Object(sections), ..Default::default() };
        let mut added: Vec<NodeId> = Vec::new();
        if let Err(e) = self.load_nodes(eng, entries, &mut loaded, &mut added) {
            for id in added.into_iter().rev() {
                eng.remove_node(id).ok();
            }
            return Err(e);
        }
        for wire in session.get("connections").and_then(J::as_array).into_iter().flatten() {
            let field = |k: &str| wire.get(k).and_then(J::as_str).unwrap_or("").to_string();
            let (src, output) = (field("source_node_id"), field("source_port_name"));
            let (dst, input) = (field("target_node_id"), field("target_port_name"));
            let made = (|| -> Result<(), String> {
                let s = self.resolve(eng, &src).map_err(|e| e.to_string())?;
                let d = self.resolve(eng, &dst).map_err(|e| e.to_string())?;
                eng.connect(s, &output, d, &input, false).map_err(|e| e.to_string())
            })();
            if let Err(why) = made {
                loaded.dropped_wires.push(format!("{src}.{output} -> {dst}.{input}: {why}"));
            }
        }
        for spec in session.get("groups").and_then(J::as_array).into_iter().flatten() {
            let made = Group::from_spec(spec.clone()).and_then(|group| {
                let uid = group.uid.clone();
                self.apply(eng, &super::Op::AddGroup(Box::new(group)))?;
                Ok(uid)
            });
            match made {
                Ok(uid) => loaded.groups.push(uid),
                Err(why) => {
                    let uid = spec.get("uuid").and_then(J::as_str).unwrap_or("?");
                    loaded.dropped_groups.push(format!("{uid}: {why}"));
                }
            }
        }
        self.history_mut().clear();
        self.history_mut().mark_clean();
        Ok(loaded)
    }

    /// The uids of the nodes standing in for a class the factory could not
    /// build, in engine order.
    pub fn placeholders(&self, eng: &Engine) -> Vec<String> {
        let mut uids: Vec<(NodeId, String)> = self
            .placeholders
            .keys()
            .filter_map(|u| self.state.ids.get(u).map(|id| (*id, u.clone())))
            .collect();
        uids.sort();
        uids.into_iter().map(|(_, u)| u).filter(|u| eng.graph().find_uid(u).is_some()).collect()
    }

    /// Bind every placeholder whose class the factory can build now (P2,
    /// step 6 of a plugin load): each becomes the node its saved entry
    /// describes, in place -- same uid, wires, title, position, state and
    /// group -- with its values as they are now (saved, or edited since)
    /// and its record. The history is untouched, since the document holds
    /// what it held: the node only becomes computable. A placeholder whose
    /// class is still missing stays a ghost and saves back as it came, and
    /// so does one whose class the factory now refuses (a retired legacy
    /// class), which [`Reconciled::failed`] reports with its reason.
    pub fn reconcile(&mut self, eng: &mut Engine) -> Result<Reconciled, PersistError> {
        let mut out = Reconciled::default();
        for uid in self.placeholders(eng) {
            let raw = self.placeholders[&uid].clone();
            let entry = entry_of(&raw)?;
            // A class refused since the ghost was made stays a ghost: it is
            // not bound, and the refusal is reported.
            if let Some(reason) = self.factory.reject_class(&entry.class_name) {
                let refused = [(entry.class_name.clone(), reason)];
                out.failed.push(format!("{uid}: {}", unsupported_legacy(&refused)));
                continue;
            }
            let Some((mut spec, kernel)) = self.factory.make(&entry.class_name) else {
                out.missing.push(uid);
                continue;
            };
            let Some(id) = eng.graph().find_uid(&uid) else { continue };
            // Keep every port the ghost has (its saved ports, which carry
            // its wires) that the kind does not declare: a canvas node gets
            // such ports from its view, as a load adds them.
            for (name, datatype) in eng.node(id)?.inputs() {
                if !spec.inputs.iter().any(|p| p.name == name) {
                    spec.inputs.push(PortSpec { name, datatype });
                }
            }
            for (name, datatype) in eng.node(id)?.outputs() {
                if !spec.outputs.iter().any(|p| p.name == name) {
                    spec.outputs.push(PortSpec { name, datatype });
                }
            }
            let values: Vec<(String, Value)> =
                eng.node(id)?.params().iter().map(|(n, p)| (n.clone(), p.value.clone())).collect();
            let record = eng.node(id)?.kernel_state();
            if let Err(e) = eng.rebind(id, &spec, kernel) {
                out.failed.push(format!("{uid}: {e}"));
                continue;
            }
            if let Some(facts) = entry.doc.get("facts") {
                eng.restore_shape(id, Value::from_json(facts))?;
            }
            for (name, value) in values {
                eng.node_mut(id).and_then(|mut n| n.set_param_quiet(&name, value)).ok();
            }
            if !record.is_none() {
                eng.node_mut(id)?.set_kernel_state(&record)?;
            }
            self.placeholders.remove(&uid);
            out.bound.push(uid);
        }
        Ok(out)
    }

    fn load_nodes(
        &mut self,
        eng: &mut Engine,
        entries: &[J],
        loaded: &mut Loaded,
        added: &mut Vec<NodeId>,
    ) -> Result<(), PersistError> {
        for raw in entries {
            let entry = entry_of(raw)?;
            let doc = entry.doc;
            let (uid, class_name) = (entry.uid.clone(), entry.class_name.clone());
            let title = doc.get("title").and_then(J::as_str).unwrap_or(&class_name).to_string();
            let inputs = ports_of(doc, "inputs")?;
            let outputs = ports_of(doc, "outputs")?;
            let record = entry.record.as_ref().map(Value::from_json).unwrap_or_default();
            let (id, placeholder) = match self.factory.make(&class_name) {
                Some((spec, kernel)) => (eng.add_node(&spec, kernel), false),
                None => {
                    let spec = NodeSpec {
                        class_name: class_name.clone(),
                        title: title.clone(),
                        inputs: inputs
                            .iter()
                            .map(|(n, t)| PortSpec { name: n.clone(), datatype: t.clone() })
                            .collect(),
                        outputs: outputs
                            .iter()
                            .map(|(n, t)| PortSpec { name: n.clone(), datatype: t.clone() })
                            .collect(),
                        // The saved parameters, in saved order, so they are
                        // written back as they came.
                        params: doc
                            .get("params")
                            .and_then(J::as_object)
                            .into_iter()
                            .flatten()
                            .map(|(name, value)| ParamSpec {
                                name: name.clone(),
                                role: Role::Internal,
                                default: Value::from_json(value),
                                persist: true,
                                enabled: true,
                                history: 0,
                            })
                            .collect(),
                        ..Default::default()
                    };
                    let kernel = Placeholder { class_name: class_name.clone(), record: record.clone() };
                    (eng.add_node(&spec, Box::new(kernel)), true)
                }
            };
            added.push(id);
            eng.node_mut(id)?.set_uid(&uid)?;
            if let Some(facts) = doc.get("facts").filter(|_| !placeholder) {
                // The saved shape first, so the saved ports and values land.
                eng.restore_shape(id, Value::from_json(facts))?;
            }
            if placeholder {
                eng.node_mut(id)?.set_opaque(true)?;
            } else {
                // Saved ports the built node does not declare (a canvas
                // node gets its ports from its view): the wires need them.
                let have_in: Vec<String> = eng.node(id)?.inputs().into_iter().map(|(n, _)| n).collect();
                let have_out: Vec<String> = eng.node(id)?.outputs().into_iter().map(|(n, _)| n).collect();
                for (name, datatype) in &inputs {
                    if !have_in.contains(name) {
                        eng.add_port(id, name, datatype, false)?;
                    }
                }
                for (name, datatype) in &outputs {
                    if !have_out.contains(name) {
                        eng.add_port(id, name, datatype, true)?;
                    }
                }
            }
            eng.events().announce(Event::NodeAdded(id));
            eng.set_title(id, &title)?;
            if let Some(params) = doc.get("params").and_then(J::as_object) {
                for (name, value) in params {
                    eng.node_mut(id).and_then(|mut n| n.set_param_quiet(name, Value::from_json(value))).ok();
                }
            }
            if !record.is_none() {
                eng.node_mut(id)?.set_kernel_state(&record)?;
            }
            // The document's own copy; else the one in a Qt canvas node's
            // record (its widgets keep the list there).
            let recent =
                doc.get("path_history").or_else(|| raw.get("state").and_then(|s| s.get("path_history")));
            if let Some(recent) = recent.filter(|_| !placeholder) {
                crate::serial::restore_path_history(eng, id, recent);
            }
            let state = doc.get("state").and_then(J::as_str).and_then(NodeState::parse);
            if let Some(state) =
                state.filter(|s| !matches!(s, NodeState::Normal | NodeState::Error | NodeState::Computing))
            {
                eng.set_state(id, state)?;
            }
            self.state.ids.insert(uid.clone(), id);
            self.state.meta.insert(uid.clone(), meta_of(doc));
            if placeholder {
                self.placeholders.insert(uid.clone(), raw.clone());
            } else {
                self.placeholders.remove(&uid);
            }
            loaded.nodes.push(LoadedNode { uid, class_name, placeholder });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::history::Coalesce;
    use crate::kernels::Catalog;

    fn doc() -> (Engine, Document) {
        (Engine::new(), Document::new(Arc::new(Catalog::builtin())))
    }

    /// A small session: a constant into an arithmetic node, moved,
    /// coloured, with edited parameters.
    fn build(eng: &mut Engine, d: &mut Document) -> (String, String) {
        let a = d.add_node(eng, "Constant", (0.0, 0.0), 0).unwrap();
        let m = d.add_node(eng, "PythonArithmeticNode", (200.0, 10.5), 0).unwrap();
        d.set_param(eng, &a, "value", Value::Float(21.0), Coalesce::Window, 0).unwrap();
        d.set_param(eng, &m, "op", Value::str("Multiply (A * B)"), Coalesce::Window, 0).unwrap();
        d.set_param(eng, &m, "B", Value::Float(2.0), Coalesce::Window, 0).unwrap();
        d.connect(eng, &a, "out", &m, "A", 0).unwrap();
        d.resize_node(eng, &m, (180.0, 90.0), 0).unwrap();
        d.apply_native(eng, &super::super::Op::SetColor { uid: m.clone(), color: Some(3) }).unwrap();
        d.set_title(eng, &m, "Times", 0).unwrap();
        (a, m)
    }

    #[test]
    fn a_saved_session_loads_and_saves_back_byte_stable() {
        let (mut eng, mut d) = doc();
        let (_a, m) = build(&mut eng, &mut d);
        let session = d.save(&eng, json!({"meta": {"version": "4.3"}, "view": {"zoom": 1.5}})).unwrap();
        assert_eq!(session["view"], json!({"zoom": 1.5}), "a section is a top-level key");
        assert_eq!(session["connections"][0]["target_port_name"], "A", "wires as canvas connections");
        assert_eq!(session["nodes"][1]["id"], json!(m), "a node with no record is {{id, class, document}}");
        let first = to_text(&session);

        let (mut eng2, mut d2) = doc();
        let loaded = d2.load(&mut eng2, &serde_json::from_str(&first).unwrap()).unwrap();
        assert_eq!(loaded.nodes.len(), 2);
        assert!(loaded.dropped_wires.is_empty(), "{:?}", loaded.dropped_wires);
        assert_eq!(loaded.sections, json!({"meta": {"version": "4.3"}, "view": {"zoom": 1.5}}));
        let second = to_text(&d2.save(&eng2, loaded.sections.clone()).unwrap());
        assert_eq!(first, second, "save, load, save gives the same bytes");

        let id = d2.resolve(&eng2, &m).unwrap();
        assert_eq!(eng2.node(id).unwrap().title(), "Times");
        assert_eq!(d2.meta(&m).color, Some(3));
        assert_eq!(d2.meta(&m).size, Some((180.0, 90.0)));
        assert_eq!(eng2.request(id, "result").unwrap(), Value::Float(42.0), "it evaluates as saved");
        assert!(!d2.history().can_undo() && !d2.history().is_dirty(), "a loaded session starts clean");
    }

    #[test]
    fn collapsed_ports_save_only_when_set_and_load_back() {
        let (mut eng, mut d) = doc();
        let (a, m) = build(&mut eng, &mut d);
        d.set_ports_collapsed(&mut eng, &m, true, 0).unwrap();
        let session = d.save(&eng, J::Null).unwrap();
        let meta = |i: usize| session["nodes"][i]["document"]["meta"].clone();
        assert_eq!(meta(1)["ports_collapsed"], json!(true));
        assert!(meta(0).get("ports_collapsed").is_none(), "absent when not set, as Qt keeps it");
        let (mut eng2, mut d2) = doc();
        d2.load(&mut eng2, &serde_json::from_str(&to_text(&session)).unwrap()).unwrap();
        assert!(d2.meta(&m).ports_collapsed && !d2.meta(&a).ports_collapsed);
        assert!(!d2.meta(&m).minimized);
    }

    #[test]
    fn groups_save_and_load_with_the_session() {
        let (mut eng, mut d) = doc();
        let (a, m) = build(&mut eng, &mut d);
        let spec = json!({"version": 1, "uuid": "g1", "title": "Group: A + B", "members": [a, m],
                          "pos": [0.0, 0.0], "size": [400.0, 120.0]});
        d.group_nodes(&mut eng, spec.clone(), 0).unwrap();
        let session = d.save(&eng, json!({"view": {}})).unwrap();
        assert_eq!(session["groups"], json!([spec]), "the canvas file's groups key");
        assert!(d.save(&eng, json!({"groups": []})).is_err(), "groups are the document's");
        let text = to_text(&session);

        let (mut eng2, mut d2) = doc();
        let loaded = d2.load(&mut eng2, &serde_json::from_str(&text).unwrap()).unwrap();
        assert_eq!(loaded.groups, vec!["g1".to_string()]);
        assert_eq!(loaded.sections, json!({"view": {}}));
        assert_eq!(d2.group_of(&m).unwrap().spec, spec);
        assert!(!d2.history().can_undo(), "a loaded group is not an edit");
        assert_eq!(to_text(&d2.save(&eng2, loaded.sections).unwrap()), text, "byte-stable");

        // A group whose member is not in the file is dropped and reported.
        let mut broken: J = serde_json::from_str(&text).unwrap();
        broken["groups"][0]["members"][1] = json!("gone");
        let (mut eng3, mut d3) = doc();
        let loaded = d3.load(&mut eng3, &broken).unwrap();
        assert!(loaded.groups.is_empty());
        assert!(loaded.dropped_groups[0].starts_with("g1: "), "{:?}", loaded.dropped_groups);
    }

    #[test]
    fn a_class_the_factory_cannot_build_is_a_placeholder_that_saves_back_unchanged() {
        let (mut eng, mut d) = doc();
        build(&mut eng, &mut d);
        let mut session = d.save(&eng, J::Null).unwrap();
        let nodes = session["nodes"].as_array_mut().unwrap();
        // A plugin's node, with the host's record of it.
        let doc_part = nodes[1]["document"].clone();
        let uid = doc_part["uid"].clone();
        nodes[1] = json!({"id": uid, "class": "SomePluginNode", "state": {"secret": [1, 2, 3]},
                          "document": doc_part});
        nodes[1]["document"]["class"] = J::String("SomePluginNode".into());
        nodes[1]["document"]["recorded"] = J::Bool(true);
        let original = session.clone();
        let text = to_text(&session);

        let (mut eng2, mut d2) = doc();
        let loaded = d2.load(&mut eng2, &serde_json::from_str(&text).unwrap()).unwrap();
        assert!(loaded.nodes[1].placeholder && !loaded.nodes[0].placeholder);
        assert!(loaded.dropped_wires.is_empty(), "the saved ports keep the wire: {:?}", loaded.dropped_wires);
        let uid = &loaded.nodes[1].uid;
        let id = d2.resolve(&eng2, uid).unwrap();
        assert!(eng2.node(id).unwrap().is_opaque());
        assert_eq!(to_text(&d2.save(&eng2, J::Null).unwrap()), text, "written back unchanged");
        // A view binding the node retitles it: the saved entry is still
        // what is written; a move is kept.
        eng2.set_title(id, "Times  (missing)").unwrap();
        d2.move_nodes(&mut eng2, &[(uid.clone(), (7.0, 8.0))], 0).unwrap();
        let again = d2.save(&eng2, J::Null).unwrap();
        let entry = &again["nodes"][1];
        assert_eq!(entry["document"]["title"], "Times");
        assert_eq!(entry["document"]["meta"]["pos"], json!([7.0, 8.0]));
        assert_eq!(entry["document"]["params"], original["nodes"][1]["document"]["params"]);
        assert_eq!(entry["state"], json!({"secret": [1, 2, 3]}));
    }

    /// The catalog, with one class held back until its "plugin" loads.
    struct Gated {
        catalog: Catalog,
        held: &'static str,
        loaded: std::sync::atomic::AtomicBool,
    }

    impl crate::document::NodeFactory for Gated {
        fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
            if class_name == self.held && !self.loaded.load(std::sync::atomic::Ordering::SeqCst) {
                return None;
            }
            self.catalog.make(class_name)
        }
    }

    #[test]
    fn a_ghost_is_bound_in_place_when_its_plugin_loads() {
        let (mut eng, mut d) = doc();
        let (a, m) = build(&mut eng, &mut d);
        let text = to_text(&d.save(&eng, J::Null).unwrap());

        // Opened without the plugin: a ghost that saves back as it came.
        let gated = Arc::new(Gated {
            catalog: Catalog::builtin(),
            held: "PythonArithmeticNode",
            loaded: false.into(),
        });
        let (mut eng2, mut d2) = (Engine::new(), Document::new(gated.clone()));
        let loaded = d2.load(&mut eng2, &serde_json::from_str(&text).unwrap()).unwrap();
        assert!(loaded.nodes[1].placeholder);
        assert_eq!(d2.placeholders(&eng2), std::slice::from_ref(&m));
        assert_eq!(to_text(&d2.save(&eng2, J::Null).unwrap()), text, "a ghost saves back unchanged");
        let id = d2.resolve(&eng2, &m).unwrap();
        assert!(
            eng2.evaluate(id).is_err() || eng2.node(id).unwrap().last_error().is_some(),
            "a ghost computes nothing"
        );
        // The user moves the ghost and edits B meanwhile.
        d2.move_nodes(&mut eng2, &[(m.clone(), (300.0, 40.0))], 0).unwrap();
        d2.set_param(&mut eng2, &m, "B", Value::Float(3.0), Coalesce::Window, 0).unwrap();
        let depth = d2.history().generation();

        // Still missing: nothing happens.
        let none = d2.reconcile(&mut eng2).unwrap();
        assert_eq!((none.bound.len(), none.missing.clone()), (0, vec![m.clone()]));

        // The plugin loads: bound in place, by uid.
        gated.loaded.store(true, std::sync::atomic::Ordering::SeqCst);
        eng2.events().record_events(true);
        let done = d2.reconcile(&mut eng2).unwrap();
        assert_eq!(done.bound, std::slice::from_ref(&m));
        assert!(d2.placeholders(&eng2).is_empty());
        assert_eq!(d2.resolve(&eng2, &m).unwrap(), id, "the same node");
        assert!(!eng2.node(id).unwrap().is_opaque());
        assert!(eng2.events().take_events().contains(&Event::Rebound(id)));
        assert_eq!(eng2.graph().connections().len(), 1, "its wire is kept");
        assert_eq!(d2.history().generation(), depth, "not an undo step");
        let src = d2.resolve(&eng2, &a).unwrap();
        eng2.evaluate(src).unwrap();
        eng2.evaluate(id).unwrap();
        assert_eq!(eng2.node(id).unwrap().cached("result"), Value::Float(63.0), "21 x the edited B");

        // It saves as a node loaded with its plugin would.
        let after = d2.save(&eng2, J::Null).unwrap();
        assert_eq!(after["nodes"][1]["document"]["meta"]["pos"], json!([300.0, 40.0]));
        assert_eq!(after["nodes"][1]["document"]["params"]["B"], json!(3.0));
        let (mut eng3, mut d3) = doc();
        d3.load(&mut eng3, &after).unwrap();
        assert_eq!(to_text(&d3.save(&eng3, J::Null).unwrap()), to_text(&after));
        // And undo goes on working across the bind.
        d2.undo(&mut eng2, 0).unwrap();
        assert_eq!(eng2.node(id).and_then(|n| n.param("B")).unwrap(), Value::Float(2.0));
    }

    #[test]
    fn a_refused_load_leaves_the_engine_as_it_was() {
        let (mut eng, mut d) = doc();
        let (a, _m) = build(&mut eng, &mut d);
        let session = d.save(&eng, J::Null).unwrap();
        let before = eng.graph().node_ids().len();
        assert!(matches!(d.load(&mut eng, &session), Err(PersistError::Duplicate(u)) if u == a));
        assert_eq!(eng.graph().node_ids().len(), before);
        assert!(matches!(
            d.load(&mut eng, &json!({"format": "weave-headless-1.0"})),
            Err(PersistError::Format(_))
        ));
        assert!(
            matches!(d.save(&eng, json!({"nodes": []})), Err(PersistError::Malformed(_))),
            "a reserved key"
        );
    }

    // ── retired legacy classes (M-S9d) ───────────────────────────────────

    /// The builtin catalog, with each `(class, reason)` refused.
    fn refusing(retired: &[(&str, &str)]) -> Catalog {
        let mut catalog = Catalog::builtin();
        for (class_name, reason) in retired {
            Catalog::reject_class(&mut catalog, *class_name, *reason);
        }
        catalog
    }

    /// The session's *i*th node, now saved as *class_name*.
    fn set_class(session: &mut J, i: usize, class_name: &str) {
        session["nodes"][i]["class"] = json!(class_name);
        session["nodes"][i]["document"]["class"] = json!(class_name);
    }

    #[test]
    fn a_session_holding_a_retired_class_is_refused_before_anything_loads() {
        let (mut eng, mut d) = doc();
        let (_a, _m) = build(&mut eng, &mut d);
        let plain = d.save(&eng, J::Null).unwrap();

        // Alone, into an empty engine: no ghost, no node, and a reason.
        let mut retired = plain.clone();
        set_class(&mut retired, 1, "RetiredV6Node");
        let catalog = refusing(&[("RetiredV6Node", "the V6 node has no v7 kind")]);
        let (mut eng2, mut d2) = (Engine::new(), Document::new(Arc::new(catalog)));

        let err = d2.load(&mut eng2, &retired).unwrap_err();
        assert!(matches!(err, PersistError::UnsupportedLegacy(_)), "{err:?}");
        assert_eq!(
            err.to_string(),
            "unsupported legacy node class \"RetiredV6Node\": the V6 node has no v7 kind"
        );
        assert!(eng2.graph().node_ids().is_empty(), "no node of the refused session landed");
        assert!(!d2.history().can_undo() && !d2.history().is_dirty(), "no history, still clean");

        // Mixed with the wanted V6 classes it saved: refused all the same,
        // and the engine it was loading into keeps every node and its undo.
        let mut mixed = plain.clone();
        set_class(&mut mixed, 1, "RetiredV6Node");
        let (mut eng3, mut d3) = (
            Engine::new(),
            Document::new(Arc::new(refusing(&[("RetiredV6Node", "the V6 node has no v7 kind")]))),
        );
        let (b, m) = build(&mut eng3, &mut d3);
        // Let the open macro close, so the history really holds what it made.
        for now in 0..6 {
            d3.tick(&eng3, now);
        }
        assert!(d3.history().can_undo(), "the graph it holds has an undo");
        let (nodes, depth) = (eng3.graph().node_ids(), d3.history().undo_len());
        let err = d3.load(&mut eng3, &mixed).unwrap_err();
        assert!(err.to_string().starts_with("unsupported legacy node class \"RetiredV6Node\": "));
        assert_eq!(eng3.graph().node_ids(), nodes, "the engine is exactly as it was");
        assert_eq!(d3.history().undo_len(), depth, "and so is its history");
        assert!(d3.history().can_undo(), "the undo it had is still there");
        assert!(d3.resolve(&eng3, &b).is_ok() && d3.resolve(&eng3, &m).is_ok());
        assert_eq!(d3.save(&eng3, J::Null).unwrap()["nodes"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_session_with_several_retired_classes_names_every_one_once() {
        let (mut eng, mut d) = doc();
        build(&mut eng, &mut d);
        let mut session = d.save(&eng, J::Null).unwrap();
        set_class(&mut session, 0, "OldRetiredNode");
        set_class(&mut session, 1, "OlderRetiredNode");

        // One reason for both: the classes together, the reason once.
        let catalog = refusing(&[
            ("OldRetiredNode", "retired in v7: no kind replaces them"),
            ("OlderRetiredNode", "retired in v7: no kind replaces them"),
        ]);
        let mut eng = Engine::new();
        let mut d = Document::new(Arc::new(catalog));
        let err = d.load(&mut eng, &session).unwrap_err();
        assert_eq!(
            err.to_string(),
            "unsupported legacy node classes \"OldRetiredNode\", \"OlderRetiredNode\": \
             retired in v7: no kind replaces them"
        );
        assert!(eng.graph().node_ids().is_empty());

        // A reason each: every class beside its own, in file order.
        let catalog = refusing(&[
            ("OldRetiredNode", "its V6 kernel is gone"),
            ("OlderRetiredNode", "its V6 view is gone"),
        ]);
        let mut eng = Engine::new();
        let mut d = Document::new(Arc::new(catalog));
        let reason = d.load(&mut eng, &session).unwrap_err().to_string();
        assert_eq!(
            reason,
            "unsupported legacy node classes \"OldRetiredNode\": its V6 kernel is gone; \
             \"OlderRetiredNode\": its V6 view is gone"
        );
        assert_eq!(reason.matches("\"OldRetiredNode\"").count(), 1, "once each: {reason}");
        assert_eq!(reason.matches("\"OlderRetiredNode\"").count(), 1, "{reason}");
    }

    /// A kind of *class_name* that also replaces *supersedes*: one output,
    /// nothing to compute.
    fn entry(kind: &'static str, class_name: &str, supersedes: &[&str]) -> crate::kernels::Entry {
        let spec = NodeSpec::new(class_name).output("out", "float");
        let mut declaration = crate::declaration::Declaration::from_spec(kind, &spec);
        declaration.meta.supersedes = supersedes.iter().map(|c| c.to_string()).collect();
        let make: crate::kernels::Make =
            || Box::new(crate::node::FnKernel(|_: &ValueMap, _: &mut Context| Ok(KernelOutput::Nothing)));
        crate::kernels::Entry::new(kind, declaration, make)
    }

    #[test]
    fn a_v6_session_of_wanted_classes_still_loads_and_round_trips() {
        // A catalog that retires one class and aliases another: the classes
        // the session holds are none of them.
        let mut catalog = refusing(&[("RetiredV6Node", "retired in v7")]);
        catalog.add(entry("weave.test.new_constant", "NewConstant", &["LegacyConstantNode"]));

        let (mut eng, mut d) = (Engine::new(), Document::new(Arc::new(catalog.clone())));
        let (a, m) = build(&mut eng, &mut d);
        let mut session = d.save(&eng, J::Null).unwrap();
        set_class(&mut session, 0, "LegacyConstantNode");
        let text = to_text(&session);

        let (mut eng2, mut d2) = (Engine::new(), Document::new(Arc::new(catalog.clone())));
        let loaded = d2.load(&mut eng2, &serde_json::from_str(&text).unwrap()).unwrap();
        assert!(loaded.nodes.iter().all(|n| !n.placeholder), "every class was wanted: {loaded:?}");
        assert_eq!(loaded.nodes[0].class_name, "LegacyConstantNode", "the name it was saved as");
        assert_eq!(loaded.nodes[1].class_name, "PythonArithmeticNode");
        assert!(loaded.dropped_wires.is_empty(), "{:?}", loaded.dropped_wires);
        assert!(d2.resolve(&eng2, &a).is_ok() && d2.resolve(&eng2, &m).is_ok());
        assert!(!d2.history().can_undo() && !d2.history().is_dirty(), "a loaded session starts clean");

        // The aliased class saves as the kind that replaced it, and from then
        // on the session is byte-stable.
        let replaced = d2.save(&eng2, J::Null).unwrap();
        assert_eq!(replaced["nodes"][0]["class"], json!("NewConstant"));
        assert_eq!(replaced["nodes"][1]["class"], json!("PythonArithmeticNode"));
        let text = to_text(&replaced);
        let (mut eng3, mut d3) = (Engine::new(), Document::new(Arc::new(catalog)));
        d3.load(&mut eng3, &serde_json::from_str(&text).unwrap()).unwrap();
        assert_eq!(to_text(&d3.save(&eng3, J::Null).unwrap()), text, "save, load, save");
    }

    /// A factory with one class, in two independent halves: a kind that
    /// answers to the class once *builds* is set, and a refusal once
    /// *retired* is. The ghost a load makes first meets the refusal, so
    /// nothing but that can keep `reconcile` from binding it.
    struct Retiring {
        builds: std::sync::atomic::AtomicBool,
        retired: std::sync::atomic::AtomicBool,
    }

    impl crate::document::NodeFactory for Retiring {
        fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
            let builds = class_name == "SlatedNode" && self.builds.load(std::sync::atomic::Ordering::SeqCst);
            builds.then(|| {
                let kernel = crate::node::FnKernel(|_: &ValueMap, _: &mut Context| Ok(KernelOutput::Nothing));
                (NodeSpec::new("SlatedNode").output("out", "float"), Box::new(kernel) as Box<dyn Kernel>)
            })
        }

        fn reject_class(&self, class_name: &str) -> Option<String> {
            let retired =
                class_name == "SlatedNode" && self.retired.load(std::sync::atomic::Ordering::SeqCst);
            retired.then(|| "the Slated V6 node was retired in v7".to_string())
        }
    }

    #[test]
    fn reconcile_leaves_a_ghost_of_a_class_retired_since_it_loaded() {
        let (mut eng, mut d) = doc();
        build(&mut eng, &mut d);
        let mut session = d.save(&eng, J::Null).unwrap();
        set_class(&mut session, 1, "SlatedNode");
        let uid = session["nodes"][1]["document"]["uid"].as_str().unwrap().to_string();

        let factory = Arc::new(Retiring { builds: false.into(), retired: false.into() });
        let (mut eng2, mut d2) = (Engine::new(), Document::new(factory.clone()));
        let loaded = d2.load(&mut eng2, &serde_json::from_str(&to_text(&session)).unwrap()).unwrap();
        assert!(loaded.nodes[1].placeholder, "nobody wanted the class yet");

        // Its kind lands and the class is retired at once: the ghost stays a
        // ghost, and says why.
        factory.builds.store(true, std::sync::atomic::Ordering::SeqCst);
        factory.retired.store(true, std::sync::atomic::Ordering::SeqCst);
        let done = d2.reconcile(&mut eng2).unwrap();
        assert!(done.bound.is_empty(), "nothing is bound: {done:?}");
        assert_eq!(
            done.failed,
            vec![format!(
                "{uid}: unsupported legacy node class \"SlatedNode\": the Slated V6 node was retired in v7"
            )]
        );
        assert!(d2.placeholders(&eng2).contains(&uid), "it is still a ghost when it saves");
        assert_eq!(to_text(&d2.save(&eng2, J::Null).unwrap()), to_text(&session), "still as it came");
    }

    #[test]
    fn colour_is_set_by_its_own_op_and_layout_ops_keep_it() {
        let (mut eng, mut d) = doc();
        let (_a, m) = build(&mut eng, &mut d);
        d.move_nodes(&mut eng, &[(m.clone(), (5.0, 5.0))], 0).unwrap();
        d.set_meta_quiet(&m, NodeMeta { pos: (6.0, 6.0), ..Default::default() });
        assert_eq!(d.meta(&m).color, Some(3), "a move and a quiet layout keep the colour");
        let inverse = d.apply(&mut eng, &super::super::Op::SetColor { uid: m.clone(), color: None }).unwrap();
        assert_eq!(d.meta(&m).color, None);
        d.apply_all(&mut eng, &inverse).unwrap();
        assert_eq!(d.meta(&m).color, Some(3), "its inverse puts it back");
    }
}

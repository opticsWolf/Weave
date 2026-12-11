// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The editable graph: engine operations with inverses, node layout, and
//! the undo history over them. `weave/canvas/undo_commands.py` without Qt.
//!
//! Python's undo commands act on scene items: `AddNodeCommand` builds a
//! `QGraphicsObject` from the registry and `restore_state`, a
//! `WidgetValueCommand` calls `WidgetCore.apply_port_value`, a connection
//! command goes through `ConnectionFactory`. Here an edit is an [`Op`] on
//! the engine, addressed by node **uid** (handles are never reused, a
//! re-created node gets a new one), applied by [`Document::apply`], which
//! returns the operations that undo it. Layout the engine does not hold
//! (position, size, minimized, header colour) is a [`NodeMeta`] kept
//! beside it. The document saves and loads as a session file
//! ([`persist`], C1).
//!
//! A [`Document`] does not own the engine: every call takes `&mut Engine`,
//! so a host that already shares an engine (the `weave_rs.Engine` Python
//! object) keeps doing so. Re-creating a removed node needs its kernel,
//! which only the host can build for a Python definition: that is the
//! [`NodeFactory`]. The native [`Catalog`] is one.
//!
//! The state and the history are here; the rest is the three jobs beside
//! them: `commands` holds the edits a host records, each one a step of the
//! history; `doc_ops` applies an [`Op`] to the engine and returns its
//! inverse; [`persist`] saves and loads the session.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use indexmap::IndexMap;

use crate::engine::{Engine, EngineError, NodeId};
use crate::history::{Change, History, HistoryConfig, HistoryEvent, Kind, Pushed};
use crate::kernels::Catalog;
use crate::node::{Kernel, NodeSpec, NodeState};
use crate::value::Value;

mod commands;
mod doc_ops;
pub mod persist;

/// Canvas layout the engine does not keep.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeMeta {
    pub pos: (f64, f64),
    pub size: Option<(f64, f64)>,
    pub minimized: bool,
    /// Its ports folded into one summary port a side at the header's ends,
    /// its body and form kept (Qt's `ports_collapsed`: the middle step of
    /// the minimize button's cycle).
    pub ports_collapsed: bool,
    /// The header colour, as a position in the theme's palette (`None`:
    /// the theme's default). Set by [`Op::SetColor`] only: a layout op
    /// keeps the colour the node has (R5d-7).
    pub color: Option<i64>,
}

/// Everything needed to bring a removed node back.
#[derive(Clone, Debug)]
pub struct NodeSnapshot {
    pub uid: String,
    pub class_name: String,
    pub title: String,
    /// Parameter values (all roles but outputs and displays).
    pub params: Vec<(String, Value)>,
    pub kernel_state: Value,
    pub state: NodeState,
    pub meta: NodeMeta,
    /// A dynamic node's facts (R6), so it comes back in the shape it had
    /// before its values are put back (`None`: a static node, or the shape
    /// a fresh node gets).
    pub facts: Value,
}

/// An edit only the host can apply (R5d): one of its own commands, kept
/// in the history as it is. Its forward op redoes the command and its
/// inverse undoes it -- the same `payload`, the other direction. Hosts
/// move their commands to the native ops one kind at a time; until then
/// the history can hold both.
#[derive(Clone, Debug)]
pub struct HostOp {
    /// The command, opaque to the document (a Python object for the canvas).
    pub payload: Value,
    /// The nodes it touches (scoped fence waits, `Op::node_uids`).
    pub uids: Vec<String>,
    /// `true` for the inverse: undo the command.
    pub undo: bool,
}

impl HostOp {
    /// The forward and inverse ops of one host command.
    pub fn pair(payload: Value, uids: Vec<String>) -> (Op, Op) {
        let forward = HostOp { payload: payload.clone(), uids: uids.clone(), undo: false };
        let inverse = HostOp { payload, uids, undo: true };
        (Op::Host(Box::new(forward)), Op::Host(Box::new(inverse)))
    }
}

/// A group of nodes (C2): the canvas's `GroupSpec` as JSON -- its title,
/// position, layout of member panes, exposed ports -- which the document
/// keeps as the host wrote it, with the `uuid` and `members` it reads.
/// Grouping changes no wire and no value: a group is the document's
/// alone, made and dissolved by [`Op::AddGroup`] / [`Op::RemoveGroup`] and
/// saved with the session.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub uid: String,
    /// Member node uids, in the spec's order.
    pub members: Vec<String>,
    /// The whole description, `uuid` and `members` included.
    pub spec: serde_json::Value,
}

impl Group {
    /// A group from its spec (`GroupSpec.to_dict()`): needs a `uuid` and
    /// at least two distinct `members`.
    pub fn from_spec(spec: serde_json::Value) -> Result<Group, DocError> {
        let bad = |why: &str| DocError::BadGroup(format!("{why}: {spec}"));
        let uid =
            spec.get("uuid").and_then(serde_json::Value::as_str).ok_or_else(|| bad("no uuid"))?.to_string();
        let members: Vec<String> = spec
            .get("members")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| bad("no members"))?
            .iter()
            .map(|m| m.as_str().map(str::to_string).ok_or_else(|| bad("a member that is not a uid")))
            .collect::<Result<_, _>>()?;
        if members.len() < 2 {
            return Err(bad("a group needs at least two members"));
        }
        if members.iter().collect::<HashSet<_>>().len() != members.len() {
            return Err(bad("a member is listed twice"));
        }
        Ok(Group { uid, members, spec })
    }
}

/// One edit of the document. Every variant has an inverse.
#[derive(Clone, Debug)]
pub enum Op {
    AddNode(Box<NodeSnapshot>),
    RemoveNode {
        uid: String,
    },
    Connect {
        src: String,
        output: String,
        dst: String,
        input: String,
    },
    Disconnect {
        dst: String,
        input: String,
    },
    SetParam {
        uid: String,
        name: String,
        value: Value,
    },
    SetTitle {
        uid: String,
        title: String,
    },
    SetState {
        uid: String,
        state: NodeState,
    },
    SetMeta {
        uid: String,
        meta: NodeMeta,
    },
    /// The header colour (a palette position, or `None` for the theme's
    /// default), R5d-7.
    SetColor {
        uid: String,
        color: Option<i64>,
    },
    /// A port added at the end of its side (R5d-5). `description` is the
    /// host's (a tooltip), kept so an undone removal brings it back.
    AddPort {
        uid: String,
        name: String,
        datatype: String,
        output: bool,
        description: String,
    },
    /// A port removed, with its wires.
    RemovePort {
        uid: String,
        name: String,
        output: bool,
        description: String,
    },
    /// A group made (C2). Its members must exist and be in no other group.
    AddGroup(Box<Group>),
    /// A group dissolved; its members stay.
    RemoveGroup {
        uid: String,
    },
    /// Applied by the host, never by [`Document::apply`].
    Host(Box<HostOp>),
}

impl Op {
    /// The op wiring `src.output` into `dst.input`: the one place a
    /// [`Op::Connect`] is built from borrowed ids (both ends of an undone
    /// connect go through it).
    fn wire(src: &str, output: &str, dst: &str, input: &str) -> Self {
        Op::Connect { src: src.into(), output: output.into(), dst: dst.into(), input: input.into() }
    }

    /// The op cutting the wire into `dst.input`.
    fn cut(dst: &str, input: &str) -> Self {
        Op::Disconnect { dst: dst.into(), input: input.into() }
    }

    /// The nodes this op touches (for both ends of a wire).
    pub fn node_uids(&self) -> Vec<&str> {
        match self {
            Op::AddNode(snap) => vec![snap.uid.as_str()],
            Op::AddGroup(group) => group.members.iter().map(String::as_str).collect(),
            Op::RemoveGroup { .. } => vec![],
            Op::Connect { src, dst, .. } => vec![src.as_str(), dst.as_str()],
            Op::RemoveNode { uid }
            | Op::Disconnect { dst: uid, .. }
            | Op::SetParam { uid, .. }
            | Op::SetTitle { uid, .. }
            | Op::SetState { uid, .. }
            | Op::SetMeta { uid, .. }
            | Op::SetColor { uid, .. }
            | Op::AddPort { uid, .. }
            | Op::RemovePort { uid, .. } => vec![uid.as_str()],
            Op::Host(host) => host.uids.iter().map(String::as_str).collect(),
        }
    }
}

/// Builds a node's spec and kernel from its saved class name.
pub trait NodeFactory: Send + Sync {
    fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)>;

    /// Optional refusal for a retired class name (e.g. a legacy V6 node class
    /// that is intentionally not migrated in v7). Returning `Some(reason)`
    /// aborts `Document::load` and `Document::add_node` with an explicit error
    /// instead of creating a ghost placeholder or silently aliasing it.
    fn reject_class(&self, _class_name: &str) -> Option<String> {
        None
    }
}

/// Several factories, asked in order: the first that builds a class
/// builds it (the core's catalog, then the kinds plugins registered).
#[derive(Clone, Default)]
pub struct Factories(pub Vec<Arc<dyn NodeFactory>>);

impl NodeFactory for Factories {
    fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
        self.0.iter().find_map(|f| f.make(class_name))
    }

    fn reject_class(&self, class_name: &str) -> Option<String> {
        self.0.iter().find_map(|f| f.reject_class(class_name))
    }
}

impl NodeFactory for Catalog {
    fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
        let e = self.for_class(class_name).or_else(|| self.get(class_name))?;
        Some((e.spec.clone(), (e.make)()))
    }

    fn reject_class(&self, class_name: &str) -> Option<String> {
        self.rejection(class_name).map(str::to_string)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DocError {
    #[error("no node with uid {0:?}")]
    NoNode(String),
    #[error("a node with uid {0:?} already exists")]
    Duplicate(String),
    #[error("no factory can build class {0:?}")]
    UnknownClass(String),
    /// A retired class the factory refuses to build (a legacy V6 node class
    /// its suite does not migrate): refused outright, never a ghost.
    #[error("cannot create legacy class {class:?}: {reason}")]
    RejectedClass { class: String, reason: String },
    #[error("a host op is applied by its host, not by the document")]
    HostOp,
    #[error("not a group: {0}")]
    BadGroup(String),
    #[error("no group with uid {0:?}")]
    NoGroup(String),
    /// A node in two groups, or removed while in one.
    #[error("node {member:?} is in group {group:?}")]
    Grouped { member: String, group: String },
    #[error(transparent)]
    Engine(#[from] EngineError),
}

pub struct Document {
    factory: Arc<dyn NodeFactory>,
    ids: HashMap<String, NodeId>,
    meta: HashMap<String, NodeMeta>,
    history: History<Op>,
    /// Count only the evaluations the pending edits set off (default).
    scoped_fence: bool,
    /// The saved entries of nodes a load could not build (placeholders,
    /// [`persist`]), by uid: written back as they came.
    placeholders: HashMap<String, serde_json::Value>,
    /// Groups by uid, in the order they were made (C2).
    groups: IndexMap<String, Group>,
}

impl Document {
    pub fn new(factory: Arc<dyn NodeFactory>) -> Self {
        Self::with_config(factory, HistoryConfig::default())
    }

    pub fn with_config(factory: Arc<dyn NodeFactory>, cfg: HistoryConfig) -> Self {
        Document {
            factory,
            ids: HashMap::new(),
            meta: HashMap::new(),
            history: History::new(cfg),
            scoped_fence: true,
            placeholders: HashMap::new(),
            groups: IndexMap::new(),
        }
    }

    pub fn history(&self) -> &History<Op> {
        &self.history
    }

    pub fn history_mut(&mut self) -> &mut History<Op> {
        &mut self.history
    }

    /// The factory's refusal of `class_name`, if it refuses it: a retired
    /// class never becomes a node, nor a ghost standing in for one.
    fn refusal(&self, class_name: &str) -> Result<(), DocError> {
        doc_ops::refusal(self.factory.as_ref(), class_name)
    }

    // ── uids ─────────────────────────────────────────────────────

    /// The live handle of `uid`. Survives nodes added behind the
    /// document's back (a graph load): the map is rebuilt on a miss.
    pub fn resolve(&mut self, eng: &Engine, uid: &str) -> Result<NodeId, DocError> {
        doc_ops::resolve(eng, &mut self.ids, uid)
    }

    pub fn meta(&self, uid: &str) -> NodeMeta {
        doc_ops::meta_of(&self.meta, uid)
    }

    // ── groups (C2) ──────────────────────────────────────────────

    /// Every group, in the order they were made.
    pub fn groups(&self) -> impl Iterator<Item = &Group> {
        self.groups.values()
    }

    pub fn group(&self, uid: &str) -> Option<&Group> {
        self.groups.get(uid)
    }

    /// The group `member` is in, if any.
    pub fn group_of(&self, member: &str) -> Option<&Group> {
        doc_ops::group_of(&self.groups, member)
    }

    /// Put a group's current spec in the document without recording it:
    /// a host telling the document what its group looks like now (moved,
    /// resized, relabelled) before it saves or records a change of it.
    /// A new uid is added at the end.
    pub fn set_group_quiet(&mut self, group: Group) {
        self.groups.insert(group.uid.clone(), group);
    }

    /// Forget a group without recording it.
    pub fn drop_group_quiet(&mut self, uid: &str) -> Option<Group> {
        self.groups.shift_remove(uid)
    }

    /// Replace every group, without recording it (a host syncing what it
    /// shows before a save).
    pub fn set_groups_quiet(&mut self, groups: Vec<Group>) {
        self.groups = groups.into_iter().map(|g| (g.uid.clone(), g)).collect();
    }

    /// What it takes to bring `uid` back after removal.
    pub fn snapshot(&mut self, eng: &Engine, uid: &str) -> Result<NodeSnapshot, DocError> {
        doc_ops::snapshot(eng, &mut self.ids, &self.meta, uid)
    }

    // ── applying ─────────────────────────────────────────────────

    /// Apply one operation; return the operations that undo it.
    ///
    /// The work is in [`doc_ops`]: one function per op kind, over the
    /// engine and the document's own state (ids, layout, groups).
    pub fn apply(&mut self, eng: &mut Engine, op: &Op) -> Result<Vec<Op>, DocError> {
        doc_ops::apply(eng, &mut self.ids, &mut self.meta, &mut self.groups, self.factory.as_ref(), op)
    }

    /// Apply `ops` in order; on failure undo what was applied and fail.
    pub fn apply_all(&mut self, eng: &mut Engine, ops: &[Op]) -> Result<Vec<Op>, DocError> {
        doc_ops::apply_all(eng, &mut self.ids, &mut self.meta, &mut self.groups, self.factory.as_ref(), ops)
    }

    // ── history, through the document ────────────────────────────

    pub fn begin_macro(&mut self, label: &str) {
        self.history.begin_macro(label);
    }

    pub fn end_macro(&mut self) {
        self.history.end_macro();
    }

    /// Step the history with the engine's own fence.
    pub fn tick(&mut self, eng: &Engine, now: u64) {
        self.tick_with(eng, now, 0);
    }

    /// Like [`Document::tick`] with extra holders the host knows about
    /// (Qt workers, subprocesses not driven through engine jobs).
    pub fn tick_with(&mut self, eng: &Engine, now: u64, host_fence: usize) {
        let fence = self.fence_count(eng);
        self.history.tick(now, fence + host_fence);
    }

    /// The evaluations the history waits on. Scoped (the default): those
    /// of the nodes the open macro and the restoring entry touch, their
    /// downstream cascade and what that waits on
    /// ([`Engine::fence_count_for`]), plus every token not tied to a node.
    /// An unrelated long compute elsewhere does not hold the history.
    pub fn fence_count(&self, eng: &Engine) -> usize {
        if !self.scoped_fence {
            return eng.fence().count();
        }
        let uids: HashSet<&str> = self.history.pending_ops().flat_map(Op::node_uids).collect();
        if uids.is_empty() {
            return eng.fence().count();
        }
        eng.fence_count_for(uids)
    }

    /// Wait on every evaluation instead (`false`), as the Python manager does.
    pub fn set_scoped_fence(&mut self, scoped: bool) {
        self.scoped_fence = scoped;
    }

    /// Set a node's layout without recording it: a host telling the
    /// document where a node is before it records an edit of it (R5d-4).
    /// Tell the document a node's layout without recording it. The colour
    /// stays the node's ([`Document::set_color_quiet`] sets it).
    pub fn set_meta_quiet(&mut self, uid: &str, meta: NodeMeta) {
        let color = self.meta(uid).color;
        self.meta.insert(uid.to_string(), NodeMeta { color, ..meta });
    }

    /// Tell the document a node's header colour without recording it.
    pub fn set_color_quiet(&mut self, uid: &str, color: Option<i64>) {
        let mut meta = self.meta(uid);
        meta.color = color;
        self.meta.insert(uid.to_string(), meta);
    }

    // ── host-applied edits (R5d) ─────────────────────────────────

    /// Record a command the host has already applied, as a host op pair.
    pub fn record_host(
        &mut self,
        label: &str,
        kind: Kind,
        payload: Value,
        uids: Vec<String>,
        now: u64,
    ) -> Pushed {
        let (forward, inverse) = HostOp::pair(payload, uids);
        self.history.push(
            Change { label: label.to_string(), kind, forward: vec![forward], inverse: vec![inverse] },
            now,
        )
    }

    /// Apply the native ops of a step, for a host that runs the step
    /// itself (it applies [`Op::Host`] ops and hands the rest here).
    pub fn apply_native(&mut self, eng: &mut Engine, op: &Op) -> Result<(), DocError> {
        self.apply(eng, op).map(|_| ())
    }

    /// Undo the top entry. `Ok(false)` when there is nothing to undo; on
    /// failure the entry stays on the undo stack. An entry holding host
    /// ops fails with [`DocError::HostOp`]: its host undoes it, through
    /// [`History::undo`] and [`Document::apply_native`].
    pub fn undo(&mut self, eng: &mut Engine, now: u64) -> Result<bool, DocError> {
        let Some(ops) = self.history.undo(now) else { return Ok(false) };
        if let Err(e) = self.apply_all(eng, &ops) {
            self.history.undo_failed();
            return Err(e);
        }
        Ok(true)
    }

    pub fn redo(&mut self, eng: &mut Engine, now: u64) -> Result<bool, DocError> {
        let Some(ops) = self.history.redo(now) else { return Ok(false) };
        if let Err(e) = self.apply_all(eng, &ops) {
            self.history.redo_failed();
            return Err(e);
        }
        Ok(true)
    }

    pub fn take_events(&mut self) -> Vec<HistoryEvent> {
        self.history.take_events()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Event;
    use crate::history::Coalesce;
    use crate::kernels::Catalog;

    struct T {
        eng: Engine,
        doc: Document,
        now: u64,
    }

    impl T {
        fn new() -> Self {
            T { eng: Engine::new(), doc: Document::new(Arc::new(Catalog::builtin())), now: 0 }
        }
        /// Let the open macro close (fence idle).
        fn settle(&mut self) {
            for _ in 0..6 {
                self.now += 1;
                self.doc.tick(&self.eng, self.now);
            }
        }
        fn id(&mut self, uid: &str) -> NodeId {
            self.doc.resolve(&self.eng, uid).unwrap()
        }
        fn value(&mut self, uid: &str) -> Value {
            let id = self.id(uid);
            self.eng.request(id, "result").unwrap()
        }
        fn graph(&mut self) -> (String, String) {
            let a = self.doc.add_node(&mut self.eng, "Constant", (0.0, 0.0), self.now).unwrap();
            let m = self.doc.add_node(&mut self.eng, "PythonArithmeticNode", (200.0, 0.0), self.now).unwrap();
            let (eng, now) = (&mut self.eng, self.now);
            self.doc.set_param(eng, &a, "value", Value::Float(21.0), Coalesce::Window, now).unwrap();
            self.doc.set_param(eng, &m, "op", "Multiply (A * B)".into(), Coalesce::Window, now).unwrap();
            self.doc.set_param(eng, &m, "B", Value::Float(2.0), Coalesce::Window, now).unwrap();
            self.doc.connect(eng, &a, "out", &m, "A", now).unwrap();
            self.settle();
            (a, m)
        }
    }

    fn spec(uid: &str, members: &[&str]) -> serde_json::Value {
        serde_json::json!({"version": 1, "uuid": uid, "title": "Group: A + B", "members": members,
                           "layout": {"orientation": "h", "sizes": [1, 1],
                                      "children": members.iter().map(|m| serde_json::json!({"member": m})).collect::<Vec<_>>()}})
    }

    #[test]
    fn groups_are_document_ops_with_undo() {
        let mut t = T::new();
        let (a, m) = t.graph();
        let (eng, now) = (&mut t.eng, t.now);
        eng.record_events(true);
        let g = t.doc.group_nodes(eng, spec("g1", &[&a, &m]), now).unwrap();
        assert!(eng.take_events().contains(&Event::Group(g.clone())), "a host follows it");
        assert_eq!(t.doc.group_of(&m).map(|g| g.uid.as_str()), Some("g1"));
        // A node is in one group at most, and a group needs live members.
        let err = t.doc.group_nodes(eng, spec("g2", &[&a, &m]), now).unwrap_err();
        assert!(matches!(err, DocError::Grouped { .. }), "{err}");
        let err = t.doc.group_nodes(eng, spec("g3", &["nobody", &a]), now).unwrap_err();
        assert!(matches!(err, DocError::NoNode(_)), "{err}");
        assert!(matches!(Group::from_spec(spec("g4", &[&a])), Err(DocError::BadGroup(_))));
        t.settle();
        assert_eq!(t.doc.history().next_undo_label(), Some("Group 2 nodes"));
        t.doc.undo(&mut t.eng, t.now).unwrap();
        assert!(t.doc.group("g1").is_none());
        t.doc.redo(&mut t.eng, t.now).unwrap();
        assert_eq!(t.doc.group("g1").unwrap().spec, spec("g1", &[&a, &m]), "the spec comes back as made");
        t.settle();
        t.doc.ungroup(&mut t.eng, "g1", t.now).unwrap();
        t.settle();
        assert!(t.doc.group("g1").is_none());
        t.doc.undo(&mut t.eng, t.now).unwrap();
        assert!(t.doc.group("g1").is_some());
    }

    #[test]
    fn removing_a_member_dissolves_its_group_in_the_same_step() {
        let mut t = T::new();
        let (a, m) = t.graph();
        let (eng, now) = (&mut t.eng, t.now);
        t.doc.group_nodes(eng, spec("g1", &[&a, &m]), now).unwrap();
        t.settle();
        let depth = t.doc.history().undo_len();
        // The op alone is refused: a group's members exist.
        let err = t.doc.apply(&mut t.eng, &Op::RemoveNode { uid: m.clone() }).unwrap_err();
        assert!(matches!(err, DocError::Grouped { .. }), "{err}");
        t.doc.remove_nodes(&mut t.eng, std::slice::from_ref(&m), t.now).unwrap();
        t.settle();
        assert!(t.doc.group("g1").is_none());
        assert_eq!(t.doc.history().undo_len(), depth + 1, "one step for the group and the node");
        t.doc.undo(&mut t.eng, t.now).unwrap();
        t.settle();
        assert_eq!(t.doc.group_of(&m).map(|g| g.uid.as_str()), Some("g1"));
        assert_eq!(t.value(&m), Value::Float(42.0), "the member and its wire are back");
    }

    #[test]
    fn host_ops_share_the_history_with_native_ones() {
        let mut t = T::new();
        let (a, _m) = t.graph();
        let (eng, now) = (&mut t.eng, t.now);
        t.doc.begin_macro("edit both ways");
        t.doc.set_param(eng, &a, "value", Value::Float(5.0), Coalesce::Window, now).unwrap();
        t.doc.record_host("host command", Kind::Structure, Value::str("cmd-1"), vec![a.clone()], now);
        t.doc.end_macro();
        t.settle();
        assert_eq!(t.doc.history().undo_len(), 2);
        // The document cannot apply a host op: its own undo leaves the entry.
        assert!(matches!(t.doc.undo(&mut t.eng, t.now), Err(DocError::HostOp)));
        assert_eq!(t.doc.history().undo_len(), 2, "the failed undo is put back");
        // The host runs the step: last change first, each op in order.
        let ops = t.doc.history_mut().undo(t.now).unwrap();
        assert_eq!(ops.len(), 2);
        match &ops[0] {
            Op::Host(h) => {
                assert!(h.undo && h.payload == Value::str("cmd-1"));
                assert_eq!(ops[0].node_uids(), vec![a.as_str()]);
            }
            other => panic!("expected the host op first, got {other:?}"),
        }
        assert!(
            matches!(&ops[1], Op::SetParam { name, value, .. } if name == "value" && *value == Value::Float(21.0))
        );
        t.doc.apply_native(&mut t.eng, &ops[1]).unwrap();
        let aid = t.id(&a);
        assert_eq!(t.eng.param(aid, "value").unwrap(), Value::Float(21.0));
    }

    #[test]
    fn removing_a_port_and_undoing_brings_back_the_port_and_its_wire() {
        let mut t = T::new();
        let (a, m) = t.graph();
        let (eng, now) = (&mut t.eng, t.now);
        let op =
            Op::RemovePort { uid: m.clone(), name: "A".into(), output: false, description: "first".into() };
        t.doc.edit(eng, "Remove port", Kind::Structure, vec![op], now).unwrap();
        t.settle();
        let mid = t.id(&m);
        assert!(!t.eng.inputs(mid).unwrap().iter().any(|(n, _)| n == "A"));
        t.doc.undo(&mut t.eng, t.now).unwrap();
        t.settle();
        let aid = t.id(&a);
        assert_eq!(t.eng.inputs(mid).unwrap().last().unwrap().0, "A", "back, at the end");
        assert_eq!(t.eng.source_of(mid, "A"), Some((aid, "out".to_string())), "with its wire");
        assert_eq!(t.value(&m), Value::Float(42.0));
        // And adding one is undone by removing it.
        let (eng, now) = (&mut t.eng, t.now);
        let add = Op::AddPort {
            uid: m.clone(),
            name: "extra".into(),
            datatype: "float".into(),
            output: false,
            description: String::new(),
        };
        t.doc.edit(eng, "Add port", Kind::Structure, vec![add], now).unwrap();
        t.settle();
        assert!(t.eng.inputs(mid).unwrap().iter().any(|(n, _)| n == "extra"));
        t.doc.undo(&mut t.eng, t.now).unwrap();
        assert!(!t.eng.inputs(mid).unwrap().iter().any(|(n, _)| n == "extra"));
    }

    #[test]
    fn node_ops_announce_the_node_first_and_name_a_removed_one_by_uid() {
        let mut t = T::new();
        let (a, _m) = t.graph();
        t.eng.record_events(true);
        t.eng.set_event_kinds(Some(vec!["node_added", "node_removed", "title"]));
        let (eng, now) = (&mut t.eng, t.now);
        t.doc.remove_nodes(eng, std::slice::from_ref(&a), now).unwrap();
        t.settle();
        assert_eq!(t.eng.take_events(), vec![Event::NodeRemoved(a.clone())]);
        t.doc.undo(&mut t.eng, t.now).unwrap();
        let aid = t.id(&a);
        let events = t.eng.take_events();
        assert_eq!(events.first(), Some(&Event::NodeAdded(aid)), "before its title: {events:?}");
        assert!(events.contains(&Event::Title(aid)));
        assert_eq!(t.eng.find_uid(&a), Some(aid));
    }

    #[test]
    fn catalog_classes_resolve() {
        let c = Catalog::builtin();
        assert!(c.make("Constant").is_some(), "class names: {:?}", c.kinds());
        assert!(c.make("PythonArithmeticNode").is_some());
    }

    #[test]
    fn building_a_graph_is_one_undo_step_and_undo_removes_it_all() {
        let mut t = T::new();
        let (_a, m) = t.graph();
        assert_eq!(t.value(&m), Value::Float(42.0));
        assert_eq!(t.doc.history().undo_len(), 1, "one macro for the whole build");
        assert!(t.doc.undo(&mut t.eng, t.now).unwrap());
        assert!(t.eng.node_ids().is_empty());
        t.settle();
        assert!(t.doc.redo(&mut t.eng, t.now).unwrap());
        assert_eq!(t.value(&m), Value::Float(42.0), "redo rebuilds nodes, values and wires");
    }

    #[test]
    fn removing_a_node_and_undoing_restores_params_wires_and_layout() {
        let mut t = T::new();
        let (a, m) = t.graph();
        t.doc.move_nodes(&mut t.eng, &[(a.clone(), (10.0, 20.0))], t.now).unwrap();
        t.settle();
        t.doc.remove_nodes(&mut t.eng, std::slice::from_ref(&a), t.now).unwrap();
        t.settle();
        let mid = t.id(&m);
        assert_eq!(t.eng.source_of(mid, "A"), None);
        t.doc.undo(&mut t.eng, t.now).unwrap();
        t.settle();
        assert_eq!(t.value(&m), Value::Float(42.0));
        assert_eq!(t.doc.meta(&a).pos, (10.0, 20.0));
        let aid = t.id(&a);
        assert_eq!(t.eng.param(aid, "value").unwrap(), Value::Float(21.0));
    }

    #[test]
    fn removing_two_connected_nodes_restores_the_wire_between_them() {
        let mut t = T::new();
        let (a, m) = t.graph();
        t.doc.remove_nodes(&mut t.eng, &[a.clone(), m.clone()], t.now).unwrap();
        t.settle();
        assert!(t.eng.node_ids().is_empty());
        t.doc.undo(&mut t.eng, t.now).unwrap();
        assert_eq!(t.value(&m), Value::Float(42.0));
        assert_eq!(t.eng.connections().len(), 1);
    }

    #[test]
    fn rewiring_an_input_undoes_to_the_previous_source() {
        let mut t = T::new();
        let (a, m) = t.graph();
        let b = t.doc.add_node(&mut t.eng, "Constant", (0.0, 100.0), t.now).unwrap();
        t.doc.set_param(&mut t.eng, &b, "value", Value::Float(5.0), Coalesce::Window, t.now).unwrap();
        t.settle();
        t.doc.connect(&mut t.eng, &b, "out", &m, "A", t.now).unwrap();
        t.settle();
        assert_eq!(t.value(&m), Value::Float(10.0));
        t.doc.undo(&mut t.eng, t.now).unwrap();
        assert_eq!(t.value(&m), Value::Float(42.0), "the wire from {a} is back");
    }

    #[test]
    fn a_slider_drag_is_one_step_back_to_the_value_before_it() {
        let mut t = T::new();
        let (_a, m) = t.graph();
        for (i, v) in [3.0, 4.0, 5.0].into_iter().enumerate() {
            t.now += 100 * (i as u64 + 1);
            t.doc.set_param(&mut t.eng, &m, "B", Value::Float(v), Coalesce::Window, t.now).unwrap();
            t.settle();
        }
        assert_eq!(t.value(&m), Value::Float(105.0));
        t.doc.undo(&mut t.eng, t.now).unwrap();
        assert_eq!(t.value(&m), Value::Float(42.0));
        assert_eq!(t.doc.history().undo_len(), 1);
    }

    #[test]
    fn unchanged_values_record_nothing() {
        let mut t = T::new();
        let (_a, m) = t.graph();
        let r = t.doc.set_param(&mut t.eng, &m, "B", Value::Float(2.0), Coalesce::Window, t.now).unwrap();
        assert_eq!(r, None);
    }

    #[test]
    fn a_running_job_holds_the_macro_and_the_restore() {
        let mut t = T::new();
        let (_a, m) = t.graph();
        let mid = t.id(&m);
        t.eng.set_dirty(mid);
        let job = t.eng.prepare(mid).unwrap().expect("job");
        assert_eq!(t.eng.fence().count(), 1);
        t.doc.set_title(&mut t.eng, &m, "Doubler", t.now).unwrap();
        t.settle();
        assert!(t.doc.history().in_macro(), "fence held by the job");
        drop(job); // finished or not: the token is released
        assert_eq!(t.eng.fence().count(), 0);
        t.settle();
        assert!(!t.doc.history().in_macro());
    }

    #[test]
    fn an_unrelated_compute_does_not_hold_the_macro() {
        let mut t = T::new();
        let (_a, m) = t.graph();
        // A second, independent chain with a long compute in flight.
        let (b, n) = t.graph();
        let nid = t.id(&n);
        t.eng.set_dirty(nid);
        let long_job = t.eng.prepare(nid).unwrap().expect("job");
        assert_eq!(t.eng.fence().count(), 1);

        t.doc.set_title(&mut t.eng, &m, "Doubler", t.now).unwrap();
        t.settle();
        assert!(!t.doc.history().in_macro(), "the other chain's job is not this edit's cascade");

        t.doc.set_param(&mut t.eng, &b, "value", Value::Float(1.0), Coalesce::Window, t.now).unwrap();
        t.settle();
        assert!(t.doc.history().in_macro(), "an edit upstream of the running job waits for it");

        t.doc.set_scoped_fence(false);
        assert_eq!(t.doc.fence_count(&t.eng), 1);
        drop(long_job);
        t.settle();
        assert!(!t.doc.history().in_macro());
    }

    #[test]
    fn a_cascade_waits_on_the_upstream_compute_it_needs() {
        let mut t = T::new();
        let (a, m) = t.graph();
        let (aid, mid) = (t.id(&a), t.id(&m));
        t.eng.set_dirty(aid);
        let upstream = t.eng.prepare(aid).unwrap().expect("job");
        t.eng.set_dirty(mid);
        // m is dirty and needs a's output: an edit of m waits for a's job.
        assert!(t.eng.cascade_of([m.as_str()]).contains(&a));
        t.doc.set_title(&mut t.eng, &m, "Doubler", t.now).unwrap();
        t.settle();
        assert!(t.doc.history().in_macro());
        drop(upstream);
        t.settle();
        assert!(!t.doc.history().in_macro());
    }

    #[test]
    fn a_finished_job_releases_the_fence() {
        let mut t = T::new();
        let (_a, m) = t.graph();
        let mid = t.id(&m);
        t.eng.set_dirty(mid);
        let mut job = t.eng.prepare(mid).unwrap().unwrap();
        std::thread::scope(|s| {
            s.spawn(|| job.run());
        });
        assert_eq!(t.eng.fence().count(), 1);
        t.eng.finish(job);
        assert_eq!(t.eng.fence().count(), 0);
    }

    #[test]
    fn ui_edits_and_state_round_trip() {
        let mut t = T::new();
        let (a, _m) = t.graph();
        t.doc.set_title(&mut t.eng, &a, "Answer", t.now).unwrap();
        t.doc.resize_node(&mut t.eng, &a, (300.0, 120.0), t.now).unwrap();
        t.doc.set_minimized(&mut t.eng, &a, true, t.now).unwrap();
        t.doc.set_state(&mut t.eng, &a, NodeState::Disabled, t.now).unwrap();
        t.settle();
        let aid = t.id(&a);
        assert_eq!((t.eng.title(aid).unwrap(), t.eng.state(aid).unwrap()), ("Answer", NodeState::Disabled));
        t.doc.undo(&mut t.eng, t.now).unwrap();
        let aid = t.id(&a);
        assert_eq!(t.eng.title(aid).unwrap(), "Constant");
        assert_eq!(t.eng.state(aid).unwrap(), NodeState::Normal);
        assert_eq!(
            t.doc.meta(&a),
            NodeMeta { pos: (0.0, 0.0), size: None, minimized: false, ports_collapsed: false, color: None }
        );
    }

    #[test]
    fn a_failed_undo_keeps_the_entry_and_leaves_the_graph_as_it_was() {
        let mut t = T::new();
        let (a, m) = t.graph();
        t.doc.set_param(&mut t.eng, &m, "B", Value::Float(3.0), Coalesce::Window, t.now).unwrap();
        t.settle();
        // Someone removes the node behind the document's back.
        let mid = t.id(&m);
        t.eng.remove_node(mid).unwrap();
        assert!(t.doc.undo(&mut t.eng, t.now).is_err());
        assert_eq!(t.doc.history().undo_len(), 2);
        assert!(t.doc.resolve(&t.eng, &a).is_ok());
    }

    #[test]
    fn unknown_classes_are_refused_before_anything_changes() {
        let mut t = T::new();
        assert!(matches!(
            t.doc.add_node(&mut t.eng, "NoSuchNode", (0.0, 0.0), 0),
            Err(DocError::UnknownClass(_))
        ));
        assert!(!t.doc.history().in_macro());
    }

    /// The builtin catalog, with *class_name* refused.
    fn refusing(class_name: &str, reason: &str) -> Arc<dyn NodeFactory> {
        let mut catalog = Catalog::builtin();
        Catalog::reject_class(&mut catalog, class_name, reason);
        Arc::new(catalog)
    }

    #[test]
    fn a_retired_class_is_refused_by_add_node_and_by_the_add_node_op() {
        let (mut eng, mut doc) =
            (Engine::new(), Document::new(refusing("RetiredV6Node", "retired in v7: no kind replaces it")));
        let err = doc.add_node(&mut eng, "RetiredV6Node", (0.0, 0.0), 0).unwrap_err();
        assert!(
            matches!(&err, DocError::RejectedClass { class, reason }
                if class == "RetiredV6Node" && reason.starts_with("retired in v7")),
            "{err:?}"
        );
        assert_eq!(
            err.to_string(),
            "cannot create legacy class \"RetiredV6Node\": retired in v7: no kind replaces it"
        );
        assert!(eng.node_ids().is_empty(), "the engine is untouched");
        assert!(!doc.history().can_undo() && !doc.history().in_macro(), "no edit was opened");

        // A snapshot of a retired class, handed straight to `apply`.
        let mut snap = Document::new(Arc::new(Catalog::builtin())).new_node("Constant", (0.0, 0.0)).unwrap();
        snap.class_name = "RetiredV6Node".into();
        assert!(matches!(
            doc.apply(&mut eng, &Op::AddNode(Box::new(snap))),
            Err(DocError::RejectedClass { .. })
        ));
        assert!(eng.node_ids().is_empty());

        // A class nobody refuses still goes in as it always did.
        let fresh = doc.add_node(&mut eng, "Constant", (1.0, 2.0), 0).unwrap();
        assert!(doc.resolve(&eng, &fresh).is_ok());
    }

    #[test]
    fn a_refusal_stands_through_a_chain_of_factories() {
        let factories = Factories(vec![
            Arc::new(Catalog::builtin()),
            refusing("RetiredV6Node", "retired in v7"),
            Arc::new(Catalog::default()),
        ]);
        assert_eq!(factories.reject_class("RetiredV6Node"), Some("retired in v7".to_string()));
        assert_eq!(factories.reject_class("Constant"), None, "what nobody refuses is not refused");
        let doc = Document::new(Arc::new(factories));
        assert!(matches!(doc.new_node("RetiredV6Node", (0.0, 0.0)), Err(DocError::RejectedClass { .. })));
        assert!(doc.new_node("Constant", (0.0, 0.0)).is_ok());
    }
}

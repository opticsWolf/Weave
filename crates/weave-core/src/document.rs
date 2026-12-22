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
//! [`NodeFactory`]. The native catalog ([`crate::kernels::Catalog`]) is one;
//! it says so itself, so this module never names it.
//!
//! The state and the history are here, with the commands that record an
//! edit as one step of it; `doc_ops` applies an [`Op`] to the engine and
//! returns its inverse, over the state this document owns; [`persist`]
//! saves and loads the session.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use indexmap::IndexMap;

use crate::engine::{Engine, EngineError, NodeId, new_uid};
use crate::history::{Change, Coalesce, History, HistoryConfig, HistoryEvent, Kind, Pushed};
use crate::node::{NodeState, Role, UiEffect};
use crate::value::Value;

mod doc_ops;
pub mod persist;
mod types;

pub use types::{DocError, Factories, Group, HostOp, NodeFactory, NodeMeta, NodeSnapshot, Op};

/// What the document keeps beside the engine: the live handle of every
/// node by uid, the layout the engine does not hold, and the groups (C2).
///
/// One value, so applying an op takes the state it edits as one borrow
/// beside the engine's (`doc_ops`) instead of reaching into the document
/// for each map -- and the document owns that state rather than the three
/// maps themselves, so nothing else can reach into it.
#[derive(Debug, Default)]
struct DocState {
    /// Live engine handles by node uid (never reused: a re-created node
    /// gets a new uid).
    ids: HashMap<String, NodeId>,
    /// Layout by node uid; a node with none sits where a fresh one does.
    meta: HashMap<String, NodeMeta>,
    /// Groups by uid, in the order they were made (C2).
    groups: IndexMap<String, Group>,
}

impl DocState {
    /// The live handle of `uid`. Survives nodes added behind the
    /// document's back (a graph load): the map is rebuilt on a miss.
    fn resolve(&mut self, eng: &Engine, uid: &str) -> Result<NodeId, DocError> {
        if let Some(&id) = self.ids.get(uid)
            && eng.contains(id)
            && eng.node(id).map(|n| n.uid()).ok() == Some(uid)
        {
            return Ok(id);
        }
        self.ids = eng
            .graph()
            .node_ids()
            .into_iter()
            .filter_map(|id| Some((eng.node(id).map(|n| n.uid()).ok()?.to_string(), id)))
            .collect();
        self.ids.get(uid).copied().ok_or_else(|| DocError::NoNode(uid.to_string()))
    }

    /// A node's layout, defaulting to where a fresh node sits.
    fn meta(&self, uid: &str) -> NodeMeta {
        self.meta.get(uid).cloned().unwrap_or_default()
    }

    /// The group `member` is in, if any.
    fn group_of(&self, member: &str) -> Option<&Group> {
        self.groups.values().find(|g| g.members.iter().any(|m| m == member))
    }

    /// What it takes to bring `uid` back after removal.
    fn snapshot(&mut self, eng: &Engine, uid: &str) -> Result<NodeSnapshot, DocError> {
        let id = self.resolve(eng, uid)?;
        let params = eng
            .node(id)?
            .params()
            .iter()
            .filter(|(_, p)| !matches!(p.role, Role::Display | Role::Output | Role::Action))
            .map(|(n, p)| (n.clone(), p.value.clone()))
            .collect();
        Ok(NodeSnapshot {
            uid: uid.to_string(),
            class_name: eng.node(id)?.class_name().to_string(),
            title: eng.node(id)?.title().to_string(),
            params,
            kernel_state: eng.node(id)?.kernel_state(),
            state: eng.node(id)?.state(),
            meta: self.meta(uid),
            facts: eng.node(id)?.facts().clone(),
        })
    }
}

pub struct Document {
    factory: Arc<dyn NodeFactory>,
    /// The state every op changes (handles, layout, groups).
    state: DocState,
    history: History<Op>,
    /// Count only the evaluations the pending edits set off (default).
    scoped_fence: bool,
    /// The saved entries of nodes a load could not build (placeholders,
    /// [`persist`]), by uid: written back as they came.
    placeholders: HashMap<String, serde_json::Value>,
}

impl Document {
    pub fn new(factory: Arc<dyn NodeFactory>) -> Self {
        Self::with_config(factory, HistoryConfig::default())
    }

    pub fn with_config(factory: Arc<dyn NodeFactory>, cfg: HistoryConfig) -> Self {
        Document {
            factory,
            state: DocState::default(),
            history: History::new(cfg),
            scoped_fence: true,
            placeholders: HashMap::new(),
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
        self.state.resolve(eng, uid)
    }

    pub fn meta(&self, uid: &str) -> NodeMeta {
        self.state.meta(uid)
    }

    // ── groups (C2) ──────────────────────────────────────────────

    /// Every group, in the order they were made.
    pub fn groups(&self) -> impl Iterator<Item = &Group> {
        self.state.groups.values()
    }

    pub fn group(&self, uid: &str) -> Option<&Group> {
        self.state.groups.get(uid)
    }

    /// The group `member` is in, if any.
    pub fn group_of(&self, member: &str) -> Option<&Group> {
        self.state.group_of(member)
    }

    /// Put a group's current spec in the document without recording it:
    /// a host telling the document what its group looks like now (moved,
    /// resized, relabelled) before it saves or records a change of it.
    /// A new uid is added at the end.
    pub fn set_group_quiet(&mut self, group: Group) {
        self.state.groups.insert(group.uid.clone(), group);
    }

    /// Forget a group without recording it.
    pub fn drop_group_quiet(&mut self, uid: &str) -> Option<Group> {
        self.state.groups.shift_remove(uid)
    }

    /// Replace every group, without recording it (a host syncing what it
    /// shows before a save).
    pub fn set_groups_quiet(&mut self, groups: Vec<Group>) {
        self.state.groups = groups.into_iter().map(|g| (g.uid.clone(), g)).collect();
    }

    /// What it takes to bring `uid` back after removal.
    pub fn snapshot(&mut self, eng: &Engine, uid: &str) -> Result<NodeSnapshot, DocError> {
        self.state.snapshot(eng, uid)
    }

    // ── applying ─────────────────────────────────────────────────

    /// Apply one operation; return the operations that undo it.
    ///
    /// The work is in [`doc_ops`]: one function per op kind, over the
    /// engine and the state this document owns.
    pub fn apply(&mut self, eng: &mut Engine, op: &Op) -> Result<Vec<Op>, DocError> {
        doc_ops::apply(eng, &mut self.state, self.factory.as_ref(), op)
    }

    /// Apply `ops` in order; on failure undo what was applied and fail.
    pub fn apply_all(&mut self, eng: &mut Engine, ops: &[Op]) -> Result<Vec<Op>, DocError> {
        doc_ops::apply_all(eng, &mut self.state, self.factory.as_ref(), ops)
    }

    // ── recorded edits ───────────────────────────────────────────

    /// Apply and record. The change joins the open macro (or opens one).
    pub fn edit(
        &mut self,
        eng: &mut Engine,
        label: &str,
        kind: Kind,
        ops: Vec<Op>,
        now: u64,
    ) -> Result<Pushed, DocError> {
        let inverse = self.apply_all(eng, &ops)?;
        Ok(self.history.push(Change { label: label.to_string(), kind, forward: ops, inverse }, now))
    }

    /// Apply and record one op: the shape every single-op edit has
    /// ([`Document::connect`], [`Document::disconnect`],
    /// [`Document::set_title`], the layout setters, ...).
    fn edit_op(
        &mut self,
        eng: &mut Engine,
        label: &str,
        kind: Kind,
        op: Op,
        now: u64,
    ) -> Result<Pushed, DocError> {
        self.edit(eng, label, kind, vec![op], now)
    }

    /// What [`Op::AddNode`] needs to make a fresh node of `class_name` (a
    /// saved class name or a native kind) at `pos`, with a new uid. Nothing
    /// is applied.
    pub fn new_node(&self, class_name: &str, pos: (f64, f64)) -> Result<NodeSnapshot, DocError> {
        self.refusal(class_name)?;
        let (spec, _) =
            self.factory.make(class_name).ok_or_else(|| DocError::UnknownClass(class_name.to_string()))?;
        Ok(NodeSnapshot {
            uid: new_uid(),
            class_name: spec.class_name.clone(),
            title: spec.title.clone(),
            params: vec![],
            kernel_state: Value::None,
            state: NodeState::Normal,
            meta: NodeMeta { pos, ..Default::default() },
            facts: Value::None,
        })
    }

    /// The facts a snapshot's node would have after *overrides* are applied
    /// in order, without adding it to the engine or emitting events.
    pub fn facts_after_snapshot_params(
        &self,
        snap: &NodeSnapshot,
        overrides: &[(String, Value)],
    ) -> Option<Value> {
        self.refusal(&snap.class_name).ok()?;
        let (spec, kernel) = self.factory.make(&snap.class_name)?;
        if spec.structure_keys.is_empty()
            || !overrides.iter().any(|(name, _)| spec.structure_keys.iter().any(|key| key == name))
        {
            return Some(if !snap.facts.is_none() { snap.facts.clone() } else { spec.facts });
        }
        let hooks = kernel.hooks()?;
        let shape_params = (!snap.facts.is_none())
            .then(|| hooks.shape(&snap.facts).ok())
            .flatten()
            .map(|shape| shape.params);
        let spec_params = shape_params.as_deref().unwrap_or(&spec.params);
        let mut values = crate::value::ValueMap::new();
        for key in &spec.structure_keys {
            let value = overrides
                .iter()
                .rev()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone())
                .or_else(|| {
                    snap.params.iter().rev().find(|(name, _)| name == key).map(|(_, value)| value.clone())
                })
                .or_else(|| {
                    spec_params
                        .iter()
                        .find(|param| {
                            param.name == *key && !matches!(param.role, Role::Output | Role::Action)
                        })
                        .map(|param| param.default.clone())
                })?;
            values.insert(key.clone(), value);
        }
        hooks.facts(&values).ok()
    }

    /// A new node of `class_name` at `pos`; returns its uid.
    pub fn add_node(
        &mut self,
        eng: &mut Engine,
        class_name: &str,
        pos: (f64, f64),
        now: u64,
    ) -> Result<String, DocError> {
        let snap = self.new_node(class_name, pos)?;
        let (uid, label) = (snap.uid.clone(), format!("Add {}", snap.title));
        self.edit(eng, &label, Kind::Structure, vec![Op::AddNode(Box::new(snap))], now)?;
        Ok(uid)
    }

    /// Remove nodes. A group a removed node is in is dissolved first, in
    /// the same step, as the canvas does (its other members stay).
    pub fn remove_nodes(&mut self, eng: &mut Engine, uids: &[String], now: u64) -> Result<Pushed, DocError> {
        let mut ops: Vec<Op> = Vec::new();
        for uid in uids {
            if let Some(group) = self.group_of(uid) {
                let op = Op::RemoveGroup { uid: group.uid.clone() };
                if !ops.iter().any(|o| matches!((o, &op), (Op::RemoveGroup { uid: a }, Op::RemoveGroup { uid: b }) if a == b)) {
                    ops.push(op);
                }
            }
        }
        ops.extend(uids.iter().map(|u| Op::RemoveNode { uid: u.clone() }));
        let label =
            if uids.len() == 1 { "Remove node".to_string() } else { format!("Remove {} nodes", uids.len()) };
        self.edit(eng, &label, Kind::Structure, ops, now)
    }

    pub fn connect(
        &mut self,
        eng: &mut Engine,
        src: &str,
        output: &str,
        dst: &str,
        input: &str,
        now: u64,
    ) -> Result<Pushed, DocError> {
        self.edit_op(eng, "Connect", Kind::Structure, Op::wire(src, output, dst, input), now)
    }

    pub fn disconnect(
        &mut self,
        eng: &mut Engine,
        dst: &str,
        input: &str,
        now: u64,
    ) -> Result<Pushed, DocError> {
        self.edit_op(eng, "Disconnect", Kind::Structure, Op::cut(dst, input), now)
    }

    /// A value edit (`WidgetValueCommand`). An unchanged value records
    /// nothing.
    pub fn set_param(
        &mut self,
        eng: &mut Engine,
        uid: &str,
        name: &str,
        value: Value,
        coalesce: Coalesce,
        now: u64,
    ) -> Result<Option<Pushed>, DocError> {
        let id = self.resolve(eng, uid)?;
        if eng.node(id).and_then(|n| n.param(name))? == value {
            return Ok(None);
        }
        let kind = Kind::Value { node: uid.into(), name: name.into(), coalesce };
        let op = Op::SetParam { uid: uid.into(), name: name.into(), value };
        self.edit(eng, &format!("Change '{name}'"), kind, vec![op], now).map(Some)
    }

    pub fn set_title(
        &mut self,
        eng: &mut Engine,
        uid: &str,
        title: &str,
        now: u64,
    ) -> Result<Pushed, DocError> {
        self.edit_op(eng, "Rename node", Kind::Ui, Op::SetTitle { uid: uid.into(), title: title.into() }, now)
    }

    pub fn set_state(
        &mut self,
        eng: &mut Engine,
        uid: &str,
        state: NodeState,
        now: u64,
    ) -> Result<Pushed, DocError> {
        self.edit_op(eng, "Change node state", Kind::Structure, Op::SetState { uid: uid.into(), state }, now)
    }

    pub fn move_nodes(
        &mut self,
        eng: &mut Engine,
        moves: &[(String, (f64, f64))],
        now: u64,
    ) -> Result<Pushed, DocError> {
        let ops = moves
            .iter()
            .map(|(uid, pos)| Op::SetMeta {
                uid: uid.clone(),
                meta: NodeMeta { pos: *pos, ..self.meta(uid) },
            })
            .collect();
        self.edit(eng, "Move nodes", Kind::Ui, ops, now)
    }

    pub fn resize_node(
        &mut self,
        eng: &mut Engine,
        uid: &str,
        size: (f64, f64),
        now: u64,
    ) -> Result<Pushed, DocError> {
        let meta = NodeMeta { size: Some(size), ..self.meta(uid) };
        self.edit_op(eng, "Resize node", Kind::Ui, Op::SetMeta { uid: uid.into(), meta }, now)
    }

    pub fn set_minimized(
        &mut self,
        eng: &mut Engine,
        uid: &str,
        minimized: bool,
        now: u64,
    ) -> Result<Pushed, DocError> {
        let meta = NodeMeta { minimized, ..self.meta(uid) };
        self.edit_op(eng, "Toggle minimize", Kind::Ui, Op::SetMeta { uid: uid.into(), meta }, now)
    }

    /// Fold `uid`'s ports into its summary ports (or unfold them).
    pub fn set_ports_collapsed(
        &mut self,
        eng: &mut Engine,
        uid: &str,
        collapsed: bool,
        now: u64,
    ) -> Result<Pushed, DocError> {
        let meta = NodeMeta { ports_collapsed: collapsed, ..self.meta(uid) };
        let label = if collapsed { "Collapse ports" } else { "Expand ports" };
        self.edit_op(eng, label, Kind::Ui, Op::SetMeta { uid: uid.into(), meta }, now)
    }

    /// Press the action `name` of `uid` (C2): its handler runs on the
    /// engine and what it asks is applied in order. The control edits it
    /// makes (`ui.set`) are recorded as one step named after the button
    /// (`Press 'Start'`), so undo puts them back; displays, flags, labels,
    /// the activity indicator and runs are not recorded. `None` when the
    /// handler edited nothing. A handler that raised fails the press with
    /// [`EngineError::Hook`], after what it asked first is applied and
    /// recorded.
    pub fn press(
        &mut self,
        eng: &mut Engine,
        uid: &str,
        name: &str,
        now: u64,
    ) -> Result<Option<Pushed>, DocError> {
        let id = self.resolve(eng, uid)?;
        let text = match eng.node(id).and_then(|n| n.param(name))? {
            Value::Str(s) if !s.is_empty() => s.to_string(),
            _ => name.to_string(),
        };
        let (effects, error) = eng.node(id).and_then(|n| n.run_action(name))?;
        let (mut forward, mut inverses) = (Vec::new(), Vec::new());
        for effect in effects {
            match effect {
                UiEffect::Set(param, value) => {
                    if eng.node(id).and_then(|n| n.param(&param))? == value {
                        continue;
                    }
                    let op = Op::SetParam { uid: uid.into(), name: param, value };
                    inverses.push(self.apply(eng, &op)?);
                    forward.push(op);
                }
                other => eng.apply_ui(id, vec![other])?,
            }
        }
        let pushed = (!forward.is_empty()).then(|| {
            let inverse = inverses.into_iter().rev().flatten().collect();
            self.history.push(
                Change { label: format!("Press '{text}'"), kind: Kind::Structure, forward, inverse },
                now,
            )
        });
        match error {
            Some(error) => Err(EngineError::Hook { node: id, name: name.into(), error }.into()),
            None => Ok(pushed),
        }
    }

    /// Group nodes (C2): `spec` is the group's description
    /// (`GroupSpec.to_dict()`). Returns the group's uid. A layout-only
    /// change: no evaluation waits on it.
    pub fn group_nodes(
        &mut self,
        eng: &mut Engine,
        spec: serde_json::Value,
        now: u64,
    ) -> Result<String, DocError> {
        let group = Group::from_spec(spec)?;
        let (uid, label) = (group.uid.clone(), format!("Group {} nodes", group.members.len()));
        self.edit(eng, &label, Kind::Ui, vec![Op::AddGroup(Box::new(group))], now)?;
        Ok(uid)
    }

    /// Dissolve a group; its members stay where the host put them.
    pub fn ungroup(&mut self, eng: &mut Engine, uid: &str, now: u64) -> Result<Pushed, DocError> {
        if !self.state.groups.contains_key(uid) {
            return Err(DocError::NoGroup(uid.into()));
        }
        self.edit(eng, "Ungroup", Kind::Ui, vec![Op::RemoveGroup { uid: uid.into() }], now)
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
        let color = self.state.meta(uid).color;
        self.state.meta.insert(uid.to_string(), NodeMeta { color, ..meta });
    }

    /// Tell the document a node's header colour without recording it.
    pub fn set_color_quiet(&mut self, uid: &str, color: Option<i64>) {
        let mut meta = self.state.meta(uid);
        meta.color = color;
        self.state.meta.insert(uid.to_string(), meta);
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
            self.doc.set_param(eng, &m, "op", "multiply".into(), Coalesce::Window, now).unwrap();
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
        eng.events().record_events(true);
        let g = t.doc.group_nodes(eng, spec("g1", &[&a, &m]), now).unwrap();
        assert!(eng.events().take_events().contains(&Event::Group(g.clone())), "a host follows it");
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
        assert_eq!(t.eng.node(aid).and_then(|n| n.param("value")).unwrap(), Value::Float(21.0));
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
        assert!(!t.eng.node(mid).unwrap().inputs().iter().any(|(n, _)| n == "A"));
        t.doc.undo(&mut t.eng, t.now).unwrap();
        t.settle();
        let aid = t.id(&a);
        assert_eq!(t.eng.node(mid).unwrap().inputs().last().unwrap().0, "A", "back, at the end");
        assert_eq!(
            t.eng.node(mid).ok().and_then(|n| n.source_of("A")),
            Some((aid, "out".to_string())),
            "with its wire"
        );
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
        assert!(t.eng.node(mid).unwrap().inputs().iter().any(|(n, _)| n == "extra"));
        t.doc.undo(&mut t.eng, t.now).unwrap();
        assert!(!t.eng.node(mid).unwrap().inputs().iter().any(|(n, _)| n == "extra"));
    }

    #[test]
    fn node_ops_announce_the_node_first_and_name_a_removed_one_by_uid() {
        let mut t = T::new();
        let (a, _m) = t.graph();
        t.eng.events().record_events(true);
        t.eng.events().set_event_kinds(Some(vec!["node_added", "node_removed", "title"]));
        let (eng, now) = (&mut t.eng, t.now);
        t.doc.remove_nodes(eng, std::slice::from_ref(&a), now).unwrap();
        t.settle();
        assert_eq!(t.eng.events().take_events(), vec![Event::NodeRemoved(a.clone())]);
        t.doc.undo(&mut t.eng, t.now).unwrap();
        let aid = t.id(&a);
        let events = t.eng.events().take_events();
        assert_eq!(events.first(), Some(&Event::NodeAdded(aid)), "before its title: {events:?}");
        assert!(events.contains(&Event::Title(aid)));
        assert_eq!(t.eng.graph().find_uid(&a), Some(aid));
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
        assert!(t.eng.graph().node_ids().is_empty());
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
        assert_eq!(t.eng.node(mid).ok().and_then(|n| n.source_of("A")), None);
        t.doc.undo(&mut t.eng, t.now).unwrap();
        t.settle();
        assert_eq!(t.value(&m), Value::Float(42.0));
        assert_eq!(t.doc.meta(&a).pos, (10.0, 20.0));
        let aid = t.id(&a);
        assert_eq!(t.eng.node(aid).and_then(|n| n.param("value")).unwrap(), Value::Float(21.0));
    }

    #[test]
    fn removing_two_connected_nodes_restores_the_wire_between_them() {
        let mut t = T::new();
        let (a, m) = t.graph();
        t.doc.remove_nodes(&mut t.eng, &[a.clone(), m.clone()], t.now).unwrap();
        t.settle();
        assert!(t.eng.graph().node_ids().is_empty());
        t.doc.undo(&mut t.eng, t.now).unwrap();
        assert_eq!(t.value(&m), Value::Float(42.0));
        assert_eq!(t.eng.graph().connections().len(), 1);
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
        assert!(t.eng.graph().cascade_of([m.as_str()]).contains(&a));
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
        assert_eq!(
            (t.eng.node(aid).unwrap().title(), t.eng.node(aid).unwrap().state()),
            ("Answer", NodeState::Disabled)
        );
        t.doc.undo(&mut t.eng, t.now).unwrap();
        let aid = t.id(&a);
        assert_eq!(t.eng.node(aid).unwrap().title(), "Constant");
        assert_eq!(t.eng.node(aid).unwrap().state(), NodeState::Normal);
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
        assert!(eng.graph().node_ids().is_empty(), "the engine is untouched");
        assert!(!doc.history().can_undo() && !doc.history().in_macro(), "no edit was opened");

        // A snapshot of a retired class, handed straight to `apply`.
        let mut snap = Document::new(Arc::new(Catalog::builtin())).new_node("Constant", (0.0, 0.0)).unwrap();
        snap.class_name = "RetiredV6Node".into();
        assert!(matches!(
            doc.apply(&mut eng, &Op::AddNode(Box::new(snap))),
            Err(DocError::RejectedClass { .. })
        ));
        assert!(eng.graph().node_ids().is_empty());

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

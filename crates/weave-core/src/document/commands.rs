// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The document's edits: one command per user action, each the ops of one
//! step of the history (`weave/canvas/undo_commands.py`).
//!
//! A command here turns an action into [`Op`]s and hands them to
//! [`Document::edit`], which applies them and records their inverses.
//! What an op does to the engine is `doc_ops`; the state a command changes
//! and the history it records into are `super`. Keeping the commands
//! together means the facade reads as one list of what a host may ask for,
//! while the state it changes stays in one place.

use super::{DocError, Document, Group, NodeMeta, NodeSnapshot, Op};
use crate::engine::{new_uid, Engine, EngineError};
use crate::history::{Change, Coalesce, Kind, Pushed};
use crate::node::{NodeState, UiEffect};
use crate::value::Value;

impl Document {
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
        if eng.param(id, name)? == value {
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
        let text = match eng.param(id, name)? {
            Value::Str(s) if !s.is_empty() => s.to_string(),
            _ => name.to_string(),
        };
        let (effects, error) = eng.run_action(id, name)?;
        let (mut forward, mut inverses) = (Vec::new(), Vec::new());
        for effect in effects {
            match effect {
                UiEffect::Set(param, value) => {
                    if eng.param(id, &param)? == value {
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
        if !self.groups.contains_key(uid) {
            return Err(DocError::NoGroup(uid.into()));
        }
        self.edit(eng, "Ungroup", Kind::Ui, vec![Op::RemoveGroup { uid: uid.into() }], now)
    }
}

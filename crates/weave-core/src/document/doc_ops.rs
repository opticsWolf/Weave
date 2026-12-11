// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The ops themselves: each one's engine calls and the inverse it records
//! (`Ops` in `weave/canvas/undo_commands.py`).
//!
//! [`Document`](super::Document) owns the history and the commands that
//! record it; applying an [`Op`] is a separate job, so it lives here as
//! functions over what it actually needs -- the engine, and the document's
//! own state (node ids by uid, layout, groups) as separate borrows. An op
//! never needs the whole document, and the document is never handed in
//! wholesale, so neither half drags the other into every call.
//!
//! Every `apply_*` returns the ops that undo it, in the order the undo
//! runs them: the node back, then its wires; the port back, then what fed
//! it. [`apply`] is the one dispatch over [`Op`].

use std::collections::HashMap;

use indexmap::IndexMap;

use super::{DocError, Group, NodeFactory, NodeMeta, NodeSnapshot, Op};
use crate::engine::{Engine, Event, NodeId};
use crate::node::{NodeState, Role};
use crate::value::Value;

// ── the document's state, as the ops see it ──────────────────────

/// The live handle of `uid`. Survives nodes added behind the document's
/// back (a graph load): the map is rebuilt on a miss.
pub(super) fn resolve(
    eng: &Engine,
    ids: &mut HashMap<String, NodeId>,
    uid: &str,
) -> Result<NodeId, DocError> {
    if let Some(&id) = ids.get(uid) {
        if eng.contains(id) && eng.uid(id).ok() == Some(uid) {
            return Ok(id);
        }
    }
    *ids = eng.node_ids().into_iter().filter_map(|id| Some((eng.uid(id).ok()?.to_string(), id))).collect();
    ids.get(uid).copied().ok_or_else(|| DocError::NoNode(uid.to_string()))
}

/// A node's layout, defaulting to where a fresh node sits.
pub(super) fn meta_of(meta: &HashMap<String, NodeMeta>, uid: &str) -> NodeMeta {
    meta.get(uid).cloned().unwrap_or_default()
}

/// The group `member` is in, if any.
pub(super) fn group_of<'a>(groups: &'a IndexMap<String, Group>, member: &str) -> Option<&'a Group> {
    groups.values().find(|g| g.members.iter().any(|m| m == member))
}

/// The factory's refusal of `class_name`, if it refuses it: a retired
/// class never becomes a node, nor a ghost standing in for one.
pub(super) fn refusal(factory: &dyn NodeFactory, class_name: &str) -> Result<(), DocError> {
    match factory.reject_class(class_name) {
        Some(reason) => Err(DocError::RejectedClass { class: class_name.to_string(), reason }),
        None => Ok(()),
    }
}

/// What it takes to bring `uid` back after removal.
pub(super) fn snapshot(
    eng: &Engine,
    ids: &mut HashMap<String, NodeId>,
    meta: &HashMap<String, NodeMeta>,
    uid: &str,
) -> Result<NodeSnapshot, DocError> {
    let id = resolve(eng, ids, uid)?;
    let params = eng
        .params(id)?
        .iter()
        .filter(|(_, p)| !matches!(p.role, Role::Display | Role::Output | Role::Action))
        .map(|(n, p)| (n.clone(), p.value.clone()))
        .collect();
    Ok(NodeSnapshot {
        uid: uid.to_string(),
        class_name: eng.class_name(id)?.to_string(),
        title: eng.title(id)?.to_string(),
        params,
        kernel_state: eng.kernel_state(id)?,
        state: eng.state(id)?,
        meta: meta_of(meta, uid),
        facts: eng.facts(id)?.clone(),
    })
}

// ── applying ─────────────────────────────────────────────────────

/// Apply one operation; return the operations that undo it.
pub(super) fn apply(
    eng: &mut Engine,
    ids: &mut HashMap<String, NodeId>,
    meta: &mut HashMap<String, NodeMeta>,
    groups: &mut IndexMap<String, Group>,
    factory: &dyn NodeFactory,
    op: &Op,
) -> Result<Vec<Op>, DocError> {
    match op {
        Op::Host(_) => Err(DocError::HostOp),
        Op::AddNode(snap) => add_node(eng, ids, meta, factory, snap),
        Op::RemoveNode { uid } => remove_node(eng, ids, meta, groups, uid),
        Op::Connect { src, output, dst, input } => connect(eng, ids, src, output, dst, input),
        Op::Disconnect { dst, input } => disconnect(eng, ids, dst, input),
        Op::SetParam { uid, name, value } => set_param(eng, ids, uid, name, value),
        Op::SetTitle { uid, title } => set_title(eng, ids, uid, title),
        Op::SetState { uid, state } => set_state(eng, ids, uid, *state),
        Op::SetMeta { uid, meta: layout } => set_meta(eng, ids, meta, uid, layout),
        Op::SetColor { uid, color } => set_color(eng, ids, meta, uid, *color),
        Op::AddPort { uid, name, datatype, output, description } => {
            add_port(eng, ids, uid, name, datatype, *output, description)
        }
        Op::RemovePort { uid, name, output, description } => {
            remove_port(eng, ids, uid, name, *output, description)
        }
        Op::AddGroup(group) => add_group(eng, ids, groups, group),
        Op::RemoveGroup { uid } => remove_group(eng, groups, uid),
    }
}

/// Apply `ops` in order; on failure undo what was applied and fail.
pub(super) fn apply_all(
    eng: &mut Engine,
    ids: &mut HashMap<String, NodeId>,
    meta: &mut HashMap<String, NodeMeta>,
    groups: &mut IndexMap<String, Group>,
    factory: &dyn NodeFactory,
    ops: &[Op],
) -> Result<Vec<Op>, DocError> {
    let mut inverses: Vec<Vec<Op>> = Vec::new();
    for op in ops {
        match apply(eng, ids, meta, groups, factory, op) {
            Ok(inv) => inverses.push(inv),
            Err(e) => {
                for inv in inverses.iter().rev() {
                    for undo in inv {
                        apply(eng, ids, meta, groups, factory, undo).ok();
                    }
                }
                return Err(e);
            }
        }
    }
    // The inverse of a sequence: each op's inverse, last op first.
    Ok(inverses.into_iter().rev().flatten().collect())
}

// ── ports ────────────────────────────────────────────────────────

/// [`Op::AddPort`]: add the port at the end of its side, undone by
/// removing it again.
fn add_port(
    eng: &mut Engine,
    ids: &mut HashMap<String, NodeId>,
    uid: &str,
    name: &str,
    datatype: &str,
    output: bool,
    description: &str,
) -> Result<Vec<Op>, DocError> {
    let id = resolve(eng, ids, uid)?;
    eng.add_port(id, name, datatype, output)?;
    Ok(vec![Op::RemovePort {
        uid: uid.to_string(),
        name: name.to_string(),
        output,
        description: description.to_string(),
    }])
}

/// [`Op::RemovePort`]: cut the port with its wires, undone by adding the
/// port back and reconnecting what it fed or was fed by.
fn remove_port(
    eng: &mut Engine,
    ids: &mut HashMap<String, NodeId>,
    uid: &str,
    name: &str,
    output: bool,
    description: &str,
) -> Result<Vec<Op>, DocError> {
    let id = resolve(eng, ids, uid)?;
    let side = if output { eng.outputs(id)? } else { eng.inputs(id)? };
    let datatype = side.iter().find(|(n, _)| n == name).map(|(_, t)| t.clone()).unwrap_or_default();
    // The wires the port had, to bring back after the port.
    let mut wires = Vec::new();
    if output {
        for (dst, input) in eng.targets_of(id, name)? {
            wires.push(Op::Connect {
                src: uid.to_string(),
                output: name.to_string(),
                dst: eng.uid(dst)?.to_string(),
                input,
            });
        }
    } else if let Some((src, out)) = eng.source_of(id, name) {
        wires.push(Op::Connect {
            src: eng.uid(src)?.to_string(),
            output: out,
            dst: uid.to_string(),
            input: name.to_string(),
        });
    }
    eng.remove_port(id, name, output)?;
    let mut inverse = vec![Op::AddPort {
        uid: uid.to_string(),
        name: name.to_string(),
        datatype,
        output,
        description: description.to_string(),
    }];
    inverse.extend(wires);
    Ok(inverse)
}

// ── nodes ────────────────────────────────────────────────────────

/// [`Op::AddNode`]: build the node and fill it in from the snapshot.
fn add_node(
    eng: &mut Engine,
    ids: &mut HashMap<String, NodeId>,
    meta: &mut HashMap<String, NodeMeta>,
    factory: &dyn NodeFactory,
    snap: &NodeSnapshot,
) -> Result<Vec<Op>, DocError> {
    if resolve(eng, ids, &snap.uid).is_ok() {
        return Err(DocError::Duplicate(snap.uid.clone()));
    }
    // Before the factory is asked: a refused class is never
    // built, whatever order the factories answer in.
    refusal(factory, &snap.class_name)?;
    let (spec, kernel) =
        factory.make(&snap.class_name).ok_or_else(|| DocError::UnknownClass(snap.class_name.clone()))?;
    let id = eng.add_node(&spec, kernel);
    eng.set_uid(id, &snap.uid)?;
    // First, so a host has its view of the node before the
    // title and state events below reach it.
    eng.announce(Event::NodeAdded(id));
    eng.set_title(id, &snap.title)?;
    if !snap.facts.is_none() {
        // Its shape first, so every saved value has its control.
        if let Err(e) = eng.restore_shape(id, snap.facts.clone()) {
            eng.remove_node(id).ok();
            eng.announce(Event::NodeRemoved(snap.uid.clone()));
            return Err(e.into());
        }
    }
    for (name, value) in &snap.params {
        eng.set_param_quiet(id, name, value.clone()).ok();
    }
    if !snap.kernel_state.is_none() {
        eng.set_kernel_state(id, &snap.kernel_state)?;
    }
    if snap.state != NodeState::Normal && snap.state != NodeState::Error {
        eng.set_state(id, snap.state)?;
    }
    ids.insert(snap.uid.clone(), id);
    meta.insert(snap.uid.clone(), snap.meta.clone());
    Ok(vec![Op::RemoveNode { uid: snap.uid.clone() }])
}

/// [`Op::RemoveNode`]: snapshot the node and its wires, then remove it.
fn remove_node(
    eng: &mut Engine,
    ids: &mut HashMap<String, NodeId>,
    meta: &mut HashMap<String, NodeMeta>,
    groups: &IndexMap<String, Group>,
    uid: &str,
) -> Result<Vec<Op>, DocError> {
    if let Some(group) = group_of(groups, uid) {
        return Err(DocError::Grouped { member: uid.to_string(), group: group.uid.clone() });
    }
    let snap = snapshot(eng, ids, meta, uid)?;
    let id = resolve(eng, ids, uid)?;
    let wires: Vec<Op> = eng
        .connections()
        .into_iter()
        .filter(|(s, _, d, _)| *s == id || *d == id)
        .map(|(s, out, d, input)| Op::Connect {
            src: eng.uid(s).unwrap_or_default().to_string(),
            output: out,
            dst: eng.uid(d).unwrap_or_default().to_string(),
            input,
        })
        .collect();
    eng.remove_node(id)?;
    eng.announce(Event::NodeRemoved(uid.to_string()));
    ids.remove(uid);
    meta.remove(uid);
    let mut inverse = vec![Op::AddNode(Box::new(snap))];
    inverse.extend(wires);
    Ok(inverse)
}

// ── groups (C2) ──────────────────────────────────────────────────

/// [`Op::AddGroup`]: make the group, refusing a member that is missing or
/// already in one, undone by dissolving it.
fn add_group(
    eng: &mut Engine,
    ids: &mut HashMap<String, NodeId>,
    groups: &mut IndexMap<String, Group>,
    group: &Group,
) -> Result<Vec<Op>, DocError> {
    if groups.contains_key(&group.uid) {
        return Err(DocError::Duplicate(group.uid.clone()));
    }
    for member in &group.members {
        resolve(eng, ids, member)?;
        if let Some(other) = group_of(groups, member) {
            return Err(DocError::Grouped { member: member.clone(), group: other.uid.clone() });
        }
    }
    groups.insert(group.uid.clone(), group.clone());
    eng.announce(Event::Group(group.uid.clone()));
    Ok(vec![Op::RemoveGroup { uid: group.uid.clone() }])
}

/// [`Op::RemoveGroup`]: dissolve the group, its members staying.
fn remove_group(
    eng: &mut Engine,
    groups: &mut IndexMap<String, Group>,
    uid: &str,
) -> Result<Vec<Op>, DocError> {
    let group = groups.shift_remove(uid).ok_or_else(|| DocError::NoGroup(uid.to_string()))?;
    eng.announce(Event::Group(uid.to_string()));
    Ok(vec![Op::AddGroup(Box::new(group))])
}

// ── wires ────────────────────────────────────────────────────────

/// [`Op::Connect`]: wire the pair, undone by cutting the input and putting
/// back what fed it before.
fn connect(
    eng: &mut Engine,
    ids: &mut HashMap<String, NodeId>,
    src: &str,
    output: &str,
    dst: &str,
    input: &str,
) -> Result<Vec<Op>, DocError> {
    let s = resolve(eng, ids, src)?;
    let d = resolve(eng, ids, dst)?;
    let previous = eng.source_of(d, input);
    eng.connect(s, output, d, input, false)?;
    let mut inverse = vec![Op::cut(dst, input)];
    if let Some((p, p_out)) = previous {
        let src = eng.uid(p)?.to_string();
        inverse.push(Op::wire(&src, &p_out, dst, input));
    }
    Ok(inverse)
}

/// [`Op::Disconnect`]: cut the wire feeding the input, undone by putting
/// its source back.
fn disconnect(
    eng: &mut Engine,
    ids: &mut HashMap<String, NodeId>,
    dst: &str,
    input: &str,
) -> Result<Vec<Op>, DocError> {
    let d = resolve(eng, ids, dst)?;
    let previous = eng.source_of(d, input);
    eng.disconnect(d, input)?;
    Ok(match previous {
        Some((p, p_out)) => {
            let src = eng.uid(p)?.to_string();
            vec![Op::wire(&src, &p_out, dst, input)]
        }
        None => vec![],
    })
}

// ── values, titles, states, layout ───────────────────────────────

/// [`Op::SetParam`]: set the control, undone with the value it held.
fn set_param(
    eng: &mut Engine,
    ids: &mut HashMap<String, NodeId>,
    uid: &str,
    name: &str,
    value: &Value,
) -> Result<Vec<Op>, DocError> {
    let id = resolve(eng, ids, uid)?;
    let old = eng.param(id, name)?;
    eng.set_param(id, name, value.clone())?;
    Ok(vec![Op::SetParam { uid: uid.to_string(), name: name.to_string(), value: old }])
}

/// [`Op::SetTitle`]: rename the node, undone with the title it held.
fn set_title(
    eng: &mut Engine,
    ids: &mut HashMap<String, NodeId>,
    uid: &str,
    title: &str,
) -> Result<Vec<Op>, DocError> {
    let id = resolve(eng, ids, uid)?;
    let old = eng.title(id)?.to_string();
    eng.set_title(id, title)?;
    Ok(vec![Op::SetTitle { uid: uid.to_string(), title: old }])
}

/// [`Op::SetState`]: change the node's state, undone with the one it held.
fn set_state(
    eng: &mut Engine,
    ids: &mut HashMap<String, NodeId>,
    uid: &str,
    state: NodeState,
) -> Result<Vec<Op>, DocError> {
    let id = resolve(eng, ids, uid)?;
    let old = eng.state(id)?;
    eng.set_state(id, state)?;
    Ok(vec![Op::SetState { uid: uid.to_string(), state: old }])
}

/// [`Op::SetMeta`]: layout only, so the colour stays the node's.
fn set_meta(
    eng: &Engine,
    ids: &mut HashMap<String, NodeId>,
    meta: &mut HashMap<String, NodeMeta>,
    uid: &str,
    layout: &NodeMeta,
) -> Result<Vec<Op>, DocError> {
    resolve(eng, ids, uid)?;
    let old = meta_of(meta, uid);
    // Layout only: the colour stays the node's.
    meta.insert(uid.to_string(), NodeMeta { color: old.color, ..layout.clone() });
    Ok(vec![Op::SetMeta { uid: uid.to_string(), meta: old }])
}

/// [`Op::SetColor`]: the header colour, undone with the one it held.
fn set_color(
    eng: &Engine,
    ids: &mut HashMap<String, NodeId>,
    meta: &mut HashMap<String, NodeMeta>,
    uid: &str,
    color: Option<i64>,
) -> Result<Vec<Op>, DocError> {
    resolve(eng, ids, uid)?;
    let mut layout = meta_of(meta, uid);
    let old = layout.color;
    layout.color = color;
    meta.insert(uid.to_string(), layout);
    Ok(vec![Op::SetColor { uid: uid.to_string(), color: old }])
}

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The ops themselves: each one's engine calls and the inverse it records
//! (`Ops` in `weave/canvas/undo_commands.py`).
//!
//! [`Document`](super::Document) owns the history and the commands that
//! record it; applying an [`Op`] is a separate job, so it lives here as
//! functions over what an op actually needs -- the engine, and the
//! [`DocState`](super::DocState) the document owns (node handles by uid,
//! layout, groups). Neither half reaches into the other: the document is
//! never handed in wholesale, and no op needs the history.
//!
//! Every `apply_*` returns the ops that undo it, in the order the undo
//! runs them: the node back, then its wires; the port back, then what fed
//! it. [`apply`] is the one dispatch over [`Op`].

use super::{DocError, DocState, Group, NodeFactory, NodeMeta, NodeSnapshot, Op};
use crate::engine::{Engine, Event};
use crate::node::NodeState;
use crate::value::Value;

/// The factory's refusal of `class_name`, if it refuses it: a retired
/// class never becomes a node, nor a ghost standing in for one.
pub(super) fn refusal(factory: &dyn NodeFactory, class_name: &str) -> Result<(), DocError> {
    match factory.reject_class(class_name) {
        Some(reason) => Err(DocError::RejectedClass { class: class_name.to_string(), reason }),
        None => Ok(()),
    }
}

// ── the ops' fields, borrowed ────────────────────────────────────

/// The fields of [`Op::AddPort`], borrowed from the op: the port to add,
/// and what its undo needs to bring it back.
struct PortSpec<'a> {
    uid: &'a str,
    name: &'a str,
    datatype: &'a str,
    output: bool,
    description: &'a str,
}

/// The fields of [`Op::RemovePort`], borrowed. No datatype: removal reads
/// it off the engine before cutting the port, so the op does not carry it.
struct PortRemoval<'a> {
    uid: &'a str,
    name: &'a str,
    output: bool,
    description: &'a str,
}

/// The fields of [`Op::Connect`], borrowed: both ends of one wire.
struct WireSpec<'a> {
    src: &'a str,
    output: &'a str,
    dst: &'a str,
    input: &'a str,
}

/// The fields of [`Op::SetParam`], borrowed: the control and its value.
struct ParamSpec<'a> {
    uid: &'a str,
    name: &'a str,
    value: &'a Value,
}

// ── applying ─────────────────────────────────────────────────────

/// Apply one operation; return the operations that undo it.
pub(super) fn apply(
    eng: &mut Engine,
    state: &mut DocState,
    factory: &dyn NodeFactory,
    op: &Op,
) -> Result<Vec<Op>, DocError> {
    match op {
        Op::Host(_) => Err(DocError::HostOp),
        Op::AddNode(snap) => add_node(eng, state, factory, snap),
        Op::RemoveNode { uid } => remove_node(eng, state, uid),
        Op::Connect { src, output, dst, input } => connect(eng, state, WireSpec { src, output, dst, input }),
        Op::Disconnect { dst, input } => disconnect(eng, state, dst, input),
        Op::SetParam { uid, name, value } => set_param(eng, state, ParamSpec { uid, name, value }),
        Op::SetTitle { uid, title } => set_title(eng, state, uid, title),
        Op::SetState { uid, state: node_state } => set_state(eng, state, uid, *node_state),
        Op::SetMeta { uid, meta: layout } => set_meta(eng, state, uid, layout),
        Op::SetColor { uid, color } => set_color(eng, state, uid, *color),
        Op::AddPort { uid, name, datatype, output, description } => {
            add_port(eng, state, PortSpec { uid, name, datatype, output: *output, description })
        }
        Op::RemovePort { uid, name, output, description } => {
            remove_port(eng, state, PortRemoval { uid, name, output: *output, description })
        }
        Op::AddGroup(group) => add_group(eng, state, group),
        Op::RemoveGroup { uid } => remove_group(eng, state, uid),
    }
}

/// Apply `ops` in order; on failure undo what was applied and fail.
pub(super) fn apply_all(
    eng: &mut Engine,
    state: &mut DocState,
    factory: &dyn NodeFactory,
    ops: &[Op],
) -> Result<Vec<Op>, DocError> {
    let mut inverses: Vec<Vec<Op>> = Vec::new();
    for op in ops {
        match apply(eng, state, factory, op) {
            Ok(inv) => inverses.push(inv),
            Err(e) => {
                for inv in inverses.iter().rev() {
                    for undo in inv {
                        apply(eng, state, factory, undo).ok();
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
fn add_port(eng: &mut Engine, state: &mut DocState, port: PortSpec<'_>) -> Result<Vec<Op>, DocError> {
    let id = state.resolve(eng, port.uid)?;
    eng.add_port(id, port.name, port.datatype, port.output)?;
    Ok(vec![Op::RemovePort {
        uid: port.uid.to_string(),
        name: port.name.to_string(),
        output: port.output,
        description: port.description.to_string(),
    }])
}

/// [`Op::RemovePort`]: cut the port with its wires, undone by adding the
/// port back and reconnecting what it fed or was fed by.
fn remove_port(eng: &mut Engine, state: &mut DocState, port: PortRemoval<'_>) -> Result<Vec<Op>, DocError> {
    let id = state.resolve(eng, port.uid)?;
    let side = if port.output { eng.node(id)?.outputs() } else { eng.node(id)?.inputs() };
    let datatype = side.iter().find(|(n, _)| n == port.name).map(|(_, t)| t.clone()).unwrap_or_default();
    // The wires the port had, to bring back after the port.
    let mut wires = Vec::new();
    if port.output {
        for (dst, input) in eng.node(id)?.targets_of(port.name) {
            wires.push(Op::Connect {
                src: port.uid.to_string(),
                output: port.name.to_string(),
                dst: eng.node(dst)?.uid().to_string(),
                input,
            });
        }
    } else if let Some((src, out)) = eng.node(id).ok().and_then(|n| n.source_of(port.name)) {
        wires.push(Op::Connect {
            src: eng.node(src)?.uid().to_string(),
            output: out,
            dst: port.uid.to_string(),
            input: port.name.to_string(),
        });
    }
    eng.remove_port(id, port.name, port.output)?;
    let mut inverse = vec![Op::AddPort {
        uid: port.uid.to_string(),
        name: port.name.to_string(),
        datatype,
        output: port.output,
        description: port.description.to_string(),
    }];
    inverse.extend(wires);
    Ok(inverse)
}

// ── nodes ────────────────────────────────────────────────────────

/// [`Op::AddNode`]: build the node and fill it in from the snapshot.
fn add_node(
    eng: &mut Engine,
    state: &mut DocState,
    factory: &dyn NodeFactory,
    snap: &NodeSnapshot,
) -> Result<Vec<Op>, DocError> {
    if state.resolve(eng, &snap.uid).is_ok() {
        return Err(DocError::Duplicate(snap.uid.clone()));
    }
    // Before the factory is asked: a refused class is never
    // built, whatever order the factories answer in.
    refusal(factory, &snap.class_name)?;
    let (spec, kernel) =
        factory.make(&snap.class_name).ok_or_else(|| DocError::UnknownClass(snap.class_name.clone()))?;
    let id = eng.add_node(&spec, kernel);
    eng.node_mut(id)?.set_uid(&snap.uid)?;
    // First, so a host has its view of the node before the
    // title and state events below reach it.
    eng.events().announce(Event::NodeAdded(id));
    eng.set_title(id, &snap.title)?;
    if !snap.facts.is_none() {
        // Its shape first, so every saved value has its control.
        if let Err(e) = eng.restore_shape(id, snap.facts.clone()) {
            eng.remove_node(id).ok();
            eng.events().announce(Event::NodeRemoved(snap.uid.clone()));
            return Err(e.into());
        }
    }
    for (name, value) in &snap.params {
        eng.node_mut(id).and_then(|mut n| n.set_param_quiet(name, value.clone())).ok();
    }
    if !snap.kernel_state.is_none() {
        eng.node_mut(id)?.set_kernel_state(&snap.kernel_state)?;
    }
    if snap.state != NodeState::Normal && snap.state != NodeState::Error {
        eng.set_state(id, snap.state)?;
    }
    state.ids.insert(snap.uid.clone(), id);
    state.meta.insert(snap.uid.clone(), snap.meta.clone());
    Ok(vec![Op::RemoveNode { uid: snap.uid.clone() }])
}

/// [`Op::RemoveNode`]: snapshot the node and its wires, then remove it.
fn remove_node(eng: &mut Engine, state: &mut DocState, uid: &str) -> Result<Vec<Op>, DocError> {
    if let Some(group) = state.group_of(uid) {
        return Err(DocError::Grouped { member: uid.to_string(), group: group.uid.clone() });
    }
    let snap = state.snapshot(eng, uid)?;
    let id = state.resolve(eng, uid)?;
    let wires: Vec<Op> = eng
        .graph()
        .connections()
        .into_iter()
        .filter(|(s, _, d, _)| *s == id || *d == id)
        .map(|(s, out, d, input)| Op::Connect {
            src: eng.node(s).map(|n| n.uid()).unwrap_or_default().to_string(),
            output: out,
            dst: eng.node(d).map(|n| n.uid()).unwrap_or_default().to_string(),
            input,
        })
        .collect();
    eng.remove_node(id)?;
    eng.events().announce(Event::NodeRemoved(uid.to_string()));
    state.ids.remove(uid);
    state.meta.remove(uid);
    let mut inverse = vec![Op::AddNode(Box::new(snap))];
    inverse.extend(wires);
    Ok(inverse)
}

// ── groups (C2) ──────────────────────────────────────────────────

/// [`Op::AddGroup`]: make the group, refusing a member that is missing or
/// already in one, undone by dissolving it.
fn add_group(eng: &mut Engine, state: &mut DocState, group: &Group) -> Result<Vec<Op>, DocError> {
    if state.groups.contains_key(&group.uid) {
        return Err(DocError::Duplicate(group.uid.clone()));
    }
    for member in &group.members {
        state.resolve(eng, member)?;
        if let Some(other) = state.group_of(member) {
            return Err(DocError::Grouped { member: member.clone(), group: other.uid.clone() });
        }
    }
    state.groups.insert(group.uid.clone(), group.clone());
    eng.events().announce(Event::Group(group.uid.clone()));
    Ok(vec![Op::RemoveGroup { uid: group.uid.clone() }])
}

/// [`Op::RemoveGroup`]: dissolve the group, its members staying.
fn remove_group(eng: &mut Engine, state: &mut DocState, uid: &str) -> Result<Vec<Op>, DocError> {
    let group = state.groups.shift_remove(uid).ok_or_else(|| DocError::NoGroup(uid.to_string()))?;
    eng.events().announce(Event::Group(uid.to_string()));
    Ok(vec![Op::AddGroup(Box::new(group))])
}

// ── wires ────────────────────────────────────────────────────────

/// [`Op::Connect`]: wire the pair, undone by cutting the input and putting
/// back what fed it before.
fn connect(eng: &mut Engine, state: &mut DocState, wire: WireSpec<'_>) -> Result<Vec<Op>, DocError> {
    let s = state.resolve(eng, wire.src)?;
    let d = state.resolve(eng, wire.dst)?;
    let previous = eng.node(d).ok().and_then(|n| n.source_of(wire.input));
    eng.connect(s, wire.output, d, wire.input, false)?;
    let mut inverse = vec![Op::cut(wire.dst, wire.input)];
    if let Some((p, p_out)) = previous {
        let src = eng.node(p)?.uid().to_string();
        inverse.push(Op::wire(&src, &p_out, wire.dst, wire.input));
    }
    Ok(inverse)
}

/// [`Op::Disconnect`]: cut the wire feeding the input, undone by putting
/// its source back.
fn disconnect(eng: &mut Engine, state: &mut DocState, dst: &str, input: &str) -> Result<Vec<Op>, DocError> {
    let d = state.resolve(eng, dst)?;
    let previous = eng.node(d).ok().and_then(|n| n.source_of(input));
    eng.disconnect(d, input)?;
    Ok(match previous {
        Some((p, p_out)) => {
            let src = eng.node(p)?.uid().to_string();
            vec![Op::wire(&src, &p_out, dst, input)]
        }
        None => vec![],
    })
}

// ── values, titles, states, layout ───────────────────────────────

/// [`Op::SetParam`]: set the control, undone with the value it held.
fn set_param(eng: &mut Engine, state: &mut DocState, param: ParamSpec<'_>) -> Result<Vec<Op>, DocError> {
    let id = state.resolve(eng, param.uid)?;
    let old = eng.node(id).and_then(|n| n.param(param.name))?;
    eng.set_param(id, param.name, param.value.clone())?;
    Ok(vec![Op::SetParam { uid: param.uid.to_string(), name: param.name.to_string(), value: old }])
}

/// [`Op::SetTitle`]: rename the node, undone with the title it held.
fn set_title(eng: &mut Engine, state: &mut DocState, uid: &str, title: &str) -> Result<Vec<Op>, DocError> {
    let id = state.resolve(eng, uid)?;
    let old = eng.node(id)?.title().to_string();
    eng.set_title(id, title)?;
    Ok(vec![Op::SetTitle { uid: uid.to_string(), title: old }])
}

/// [`Op::SetState`]: change the node's state, undone with the one it held.
fn set_state(
    eng: &mut Engine,
    state: &mut DocState,
    uid: &str,
    node_state: NodeState,
) -> Result<Vec<Op>, DocError> {
    let id = state.resolve(eng, uid)?;
    let old = eng.node(id)?.state();
    eng.set_state(id, node_state)?;
    Ok(vec![Op::SetState { uid: uid.to_string(), state: old }])
}

/// [`Op::SetMeta`]: layout only, so the colour stays the node's.
fn set_meta(eng: &Engine, state: &mut DocState, uid: &str, layout: &NodeMeta) -> Result<Vec<Op>, DocError> {
    state.resolve(eng, uid)?;
    let old = state.meta(uid);
    // Layout only: the colour stays the node's.
    state.meta.insert(uid.to_string(), NodeMeta { color: old.color, ..layout.clone() });
    Ok(vec![Op::SetMeta { uid: uid.to_string(), meta: old }])
}

/// [`Op::SetColor`]: the header colour, undone with the one it held.
fn set_color(eng: &Engine, state: &mut DocState, uid: &str, color: Option<i64>) -> Result<Vec<Op>, DocError> {
    state.resolve(eng, uid)?;
    let mut layout = state.meta(uid);
    let old = layout.color;
    layout.color = color;
    state.meta.insert(uid.to_string(), layout);
    Ok(vec![Op::SetColor { uid: uid.to_string(), color: old }])
}

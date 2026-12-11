// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Data types of the editable graph: [`Op`], [`NodeMeta`], [`NodeSnapshot`],
//! [`Group`], [`HostOp`], [`NodeFactory`], [`Factories`], and [`DocError`].

use std::collections::HashSet;
use std::sync::Arc;

use crate::engine::EngineError;
use crate::node::{Kernel, NodeSpec, NodeState};
use crate::value::Value;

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
    /// Applied by the host, never by [`super::Document::apply`].
    Host(Box<HostOp>),
}

impl Op {
    /// The op wiring `src.output` into `dst.input`: the one place a
    /// [`Op::Connect`] is built from borrowed ids (both ends of an undone
    /// connect go through it).
    pub(super) fn wire(src: &str, output: &str, dst: &str, input: &str) -> Self {
        Op::Connect { src: src.into(), output: output.into(), dst: dst.into(), input: input.into() }
    }

    /// The op cutting the wire into `dst.input`.
    pub(super) fn cut(dst: &str, input: &str) -> Self {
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

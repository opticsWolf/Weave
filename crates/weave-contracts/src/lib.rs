// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! # weave-contracts: the revision table (manifest P2)
//!
//! Every boundary Weave keeps has one versioned contract (manifest rule 5):
//!
//! * `weave-node`: what a kernel is. In-process providers (native kernels
//!   compiled in, Python's `PyKernel`) bind it through the `Kernel` trait of
//!   `weave-core`; components bind the WIT world in `contracts/weave-node/`.
//! * `weave-fn`: a function component (`WasmFunctionNode`, Silk's
//!   `ToolLoader`): the WIT world and the outcomes both hosts must give
//!   (`conformance.json`) in `contracts/weave-fn/`.
//! * `weave-control`: the control API (`weave-control` crate), with the
//!   method table frozen as `methods.json`.
//! * `weave-ops`: the op schema documents and clients exchange.
//! * `weave-plugin`: the `weave-plugin.toml` format.
//! * `weave-declaration`: a node declaration (`weave-declaration-1`) as a
//!   JSON Schema, for producers outside this workspace (Silk).
//! * `weave-agent-ui`: the native agent surfaces (transcript, composer,
//!   decisions, run queue, agent body, controls) and the methods an agent
//!   plugin serves for them in its RPC namespace; its wire types are
//!   [`agent_ui`], shared by Weave's surfaces and the plugins that serve them.
//!
//! Each contract has numbered revisions, and the host binds every revision
//! it supports at once, so a plugin built against an older one keeps
//! loading. A revision moves through [`Status::Draft`], [`Status::Stable`],
//! [`Status::Retiring`] and [`Status::Retired`], under six rules:
//!
//! 1. A revision is a folder (`contracts/<contract>/<revision>/`), frozen
//!    once stable: its files' digest is recorded in [`TABLE`] and a test
//!    holds it. A minor revision only adds; anything else is a new major.
//! 2. Every revision has a [`Binder`] onto one internal interface. The
//!    engine never sees revisions; only the binding layer does.
//! 3. A component records its revision (`contract = "weave-node 1.0"` in
//!    its manifest entry); the host picks the binder with [`bind`] and a
//!    mismatch is refused with a finding that names both revisions.
//! 4. Drafts stay behind a flag: a `-draft` revision binds only with
//!    `WEAVE_CONTRACT_DRAFTS=1` ([`Policy::from_env`]).
//! 5. Retirement is announced one release ahead: a retiring revision binds
//!    with a warning that names its successor.
//! 6. Every provider carries its revision (a manifest entry, a class
//!    attribute, a library symbol, a handshake).

use std::fmt;
use std::str::FromStr;

use sha2::{Digest, Sha256};

pub mod agent_ui;

/// Where a revision is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Open for change; binds only with `WEAVE_CONTRACT_DRAFTS=1`.
    Draft,
    /// Frozen; binds.
    Stable,
    /// Frozen; binds with a warning, and is removed in the next minor
    /// release of Weave.
    Retiring,
    /// No longer bound.
    Retired,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Draft => "draft",
            Status::Stable => "stable",
            Status::Retiring => "retiring",
            Status::Retired => "retired",
        }
    }
}

/// The internal interface a revision is adapted onto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binder {
    /// `weave_core::node::Kernel`: native kernels compiled in, and Python
    /// kernels (`PyKernel`) in process. Revision 1.0 of `weave-node` *is*
    /// this trait, so its adapter is the identity.
    Kernel,
    /// The WIT world, for components (the WASM provider, P4).
    Component,
    /// The C ABI of `weave_node.h`, for native libraries (P4).
    Library,
    /// The framed protocol of `process.md`, for child processes (P4).
    Process,
    /// `weave_control::Control`: the JSON-RPC dispatcher.
    Control,
    /// `weave_control::ops`: ops as JSON.
    Ops,
    /// `weave_plugin::Manifest`: the manifest reader.
    Manifest,
    /// `weave_core::declaration::Declaration`: the declaration reader.
    Declaration,
    /// [`agent_ui`]: the native agent surfaces' wire types, which
    /// `weave-agent-ui` speaks to a set's RPC namespace.
    AgentUi,
}

impl Binder {
    pub fn as_str(self) -> &'static str {
        match self {
            Binder::Kernel => "kernel",
            Binder::Component => "component",
            Binder::Library => "library",
            Binder::Process => "process",
            Binder::Control => "control",
            Binder::Ops => "ops",
            Binder::Manifest => "manifest",
            Binder::Declaration => "declaration",
            Binder::AgentUi => "agent_ui",
        }
    }
}

/// One file of a revision's folder.
#[derive(Clone, Copy, Debug)]
pub struct File {
    pub name: &'static str,
    pub text: &'static str,
}

/// One revision of one contract.
#[derive(Clone, Copy, Debug)]
pub struct Revision {
    pub contract: &'static str,
    pub major: u32,
    pub minor: u32,
    pub status: Status,
    /// The binders this revision has, one per provider family that binds it.
    pub binders: &'static [Binder],
    /// Its folder, embedded.
    pub files: &'static [File],
    /// The files' digest ([`Revision::digest`]), recorded when the revision
    /// became stable. `None` only for a draft.
    pub frozen: Option<&'static str>,
    pub summary: &'static str,
}

impl Revision {
    /// `"1.0"`, or `"1.2-draft"`.
    pub fn revision(&self) -> String {
        let draft = if self.status == Status::Draft { "-draft" } else { "" };
        format!("{}.{}{draft}", self.major, self.minor)
    }

    /// `"weave-node 1.0"`.
    pub fn name(&self) -> String {
        format!("{} {}", self.contract, self.revision())
    }

    /// SHA-256 over the files, each as its name, a NUL, its text and a NUL,
    /// in folder order.
    pub fn digest(&self) -> String {
        let mut h = Sha256::new();
        for f in self.files {
            h.update(f.name.as_bytes());
            h.update([0]);
            h.update(f.text.as_bytes());
            h.update([0]);
        }
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn file(&self, name: &str) -> Option<&'static str> {
        self.files.iter().find(|f| f.name == name).map(|f| f.text)
    }

    pub fn binds(&self) -> bool {
        matches!(self.status, Status::Stable | Status::Retiring)
    }
}

macro_rules! files {
    ($dir:literal: $($name:literal),+ $(,)?) => {
        &[$(File { name: $name, text: include_str!(concat!("../contracts/", $dir, "/", $name)) }),+]
    };
}

/// Every revision this Weave knows, oldest first within a contract.
pub const TABLE: &[Revision] = &[
    Revision {
        contract: "weave-node",
        major: 1,
        minor: 0,
        status: Status::Stable,
        binders: &[Binder::Kernel, Binder::Component],
        files: files!("weave-node/1.0": "types.wit", "host.wit", "node.wit"),
        frozen: Some("5a12e86a66af6e4171cca3529ecd2eb20688221b77a2af24b0a5cee49dd6b62f"),
        summary: "A kernel: declarations out, inputs and parameters in, outputs or an error out; \
                  status, progress and cancellation from the host.",
    },
    Revision {
        contract: "weave-node",
        major: 1,
        minor: 1,
        status: Status::Stable,
        binders: &[Binder::Component, Binder::Library, Binder::Process],
        files: files!("weave-node/1.1": "types.wit", "host.wit", "node.wit", "weave_node.h", "process.md"),
        frozen: Some("5b9e3fa2f42fc14f3df6600f6a3ddcbffd4b014e1eb3e64b26994f964c35261a"),
        summary: "1.0, plus: a guest makes arrays and reads their elements directly, sets the state it saves, \
                  declares itself in full and migrates old state; the C ABI for native libraries and the \
                  framed protocol for child processes.",
    },
    Revision {
        contract: "weave-node",
        major: 1,
        minor: 2,
        status: Status::Stable,
        binders: &[Binder::Process],
        files: files!("weave-node/1.2": "types.wit", "host.wit", "node.wit", "process.md"),
        frozen: Some("4b0f2a43c91868fec33b97051f4a28412ebd41cafdced1f35681cf3d246a2932"),
        summary: "1.1, plus: resident instances in child processes (a kind declared resident keeps a live \
                  instance per node between computes; release drops it).",
    },
    Revision {
        contract: "weave-node",
        major: 1,
        minor: 3,
        status: Status::Stable,
        binders: &[Binder::Component, Binder::Library, Binder::Process],
        files: files!("weave-node/1.3": "types.wit", "host.wit", "node.wit", "weave_node.h", "process.md"),
        frozen: Some("0d4f372b9b159b5573b796462d8ba7315a5b4f2750cf7cb84b395ec523e798fa"),
        summary: "1.2, plus: named/typed displays, labeled progress, mid-compute streams, pulses, \
                  and dynamic structure / action / finished lifecycle hooks across Component, Library, and Process.",
    },
    Revision {
        contract: "weave-node",
        major: 1,
        minor: 4,
        status: Status::Stable,
        binders: &[Binder::Process],
        files: files!("weave-node/1.4": "process.md"),
        frozen: Some("5dc441abb27b44369fdaa9b7bed8c1ad97acb3ef16761e74ee4a43c8674fb904"),
        summary: "The service process binding with detached live computations, namespaced RPC, and scoped control.",
    },
    Revision {
        contract: "weave-node",
        major: 2,
        minor: 0,
        status: Status::Stable,
        binders: &[Binder::Component, Binder::Library, Binder::Process],
        files: files!(
            "weave-node/2.0": "types.wit", "host.wit", "node.wit", "weave_node.h", "process.md"
        ),
        frozen: Some("49e3ecc27fc85db3d65e0b6804de76c6e70e173e45679194dd200a8c47471a45"),
        summary: "1.3/1.4's bindings with `weave-declaration-2`: a clean break that refuses declaration-1. \
                  All three providers bind it: WASM component, C library and child process.",
    },
    Revision {
        contract: "weave-fn",
        major: 1,
        minor: 0,
        status: Status::Stable,
        binders: &[Binder::Component],
        files: files!("weave-fn/1.0": "fn.wit", "conformance.json"),
        frozen: Some("77f0e013ad9e2184a3360489d6f30e2e9ead2f706f1e32d3402e8c8086053825"),
        summary: "A function component (WasmFunctionNode, Silk's ToolLoader): it lists its functions \
                  (name, description, argument and answer schemas, side effects) and is called by name \
                  with JSON arguments; a fresh sandboxed instance per call. `conformance.json` holds \
                  the outcomes both hosts must give, with the error string each.",
    },
    Revision {
        contract: "weave-control",
        major: 1,
        minor: 0,
        status: Status::Stable,
        binders: &[Binder::Control],
        files: files!("weave-control/1.0": "methods.json"),
        frozen: Some("9cd8d31c454723069ceabb2b7615dddc9e85db5f860f940d880b42e79ee36611"),
        summary: "The control API: JSON-RPC 2.0 over ops, queries and events, and MCP over the same methods.",
    },
    Revision {
        contract: "weave-control",
        major: 1,
        minor: 1,
        status: Status::Draft,
        binders: &[Binder::Control],
        files: files!("weave-control/1.1-draft": "methods.json", "errors.json"),
        frozen: None,
        summary: "1.0, plus: plugin sets loaded, listed and reloaded through the API (which never grants a \
                  capability), ghosts reconciled, and a node's form (its control rows with their values). \
                  It documents the transport's own codes too: -32005 UNAUTHORIZED and -32006 \
                  TRANSPORT_FORBIDDEN (errors.json), which no 1.0 code collides with.",
    },
    Revision {
        contract: "weave-ops",
        major: 1,
        minor: 0,
        status: Status::Stable,
        binders: &[Binder::Ops],
        files: files!("weave-ops/1.0": "kinds.json"),
        frozen: Some("690ac14f7d03a371508f76c45cc19f4064e58d2ec4f43e7b117995e8a44d0a8d"),
        summary: "Document ops as JSON: thirteen op kinds, each with its inverse.",
    },
    Revision {
        contract: "weave-plugin",
        major: 1,
        minor: 0,
        status: Status::Stable,
        binders: &[Binder::Manifest],
        files: files!("weave-plugin/1.0": "manifest.schema.json"),
        frozen: Some("8c80137b6c544bf3938e0814bc70408f31a6ced843ecf9da9c98c11ea9733ab0"),
        summary: "The plugin set manifest, weave-plugin.toml.",
    },
    Revision {
        contract: "weave-plugin",
        major: 1,
        minor: 1,
        status: Status::Stable,
        binders: &[Binder::Manifest],
        files: files!("weave-plugin/1.1": "manifest.schema.json"),
        frozen: Some("45f0ade0c9148d003d1a5dd21af43b4f8222913594faf1b48f59c792fd044f2a"),
        summary: "1.0, plus: [plugin] publisher, so a set's full id is publisher/id; the publisher weave is \
                  reserved for sets shipped with Weave.",
    },
    Revision {
        contract: "weave-plugin",
        major: 1,
        minor: 2,
        status: Status::Stable,
        binders: &[Binder::Manifest],
        files: files!("weave-plugin/1.2": "manifest.schema.json"),
        frozen: Some("024f5e7e923765b44a286d40c694378035659949f95eaf62719495ff7f0a1ce6"),
        summary: "Service components, process arguments, RPC namespace claims and calls, scoped control, \
                  and native UI declarations.",
    },
    Revision {
        contract: "weave-plugin",
        major: 1,
        minor: 3,
        status: Status::Stable,
        binders: &[Binder::Manifest],
        files: files!("weave-plugin/1.3": "manifest.schema.json"),
        frozen: Some("ea10aa30e848848ec027b7f78ac045aa20aeeed271537493830f24c748abd0c6"),
        summary: "1.2, plus: [[port_type]] declarations of port types a set registers, with base, \
                  description, encoding and required keys.",
    },
    Revision {
        contract: "weave-declaration",
        major: 1,
        minor: 0,
        status: Status::Draft,
        binders: &[Binder::Declaration],
        files: files!("weave-declaration/1.0-draft": "declaration.schema.json"),
        frozen: None,
        summary: "A node declaration (format weave-declaration-1) as a JSON Schema: ports, control schema, \
                  execution, structure, metadata, capabilities, examples and state version. Silk vendors it \
                  to check its node kinds.",
    },
    Revision {
        contract: "weave-declaration",
        major: 2,
        minor: 0,
        status: Status::Stable,
        binders: &[Binder::Declaration],
        files: files!("weave-declaration/2.0": "declaration.schema.json"),
        frozen: Some("c78d2b6ad45d34ae86419eeb98a6a97f4ed01e27949b450e48666dda63342784"),
        summary: "A node declaration (format weave-declaration-2) as a JSON Schema: nested ports with type and \
                  fallback notes, choice values as stable tokens with display labels, effects, summaries, \
                  aliases, dynamic structure facts and shape docs. A clean break: readers refuse \
                  weave-declaration-1 naming the format.",
    },
    Revision {
        contract: "weave-declaration",
        major: 2,
        minor: 1,
        status: Status::Draft,
        binders: &[Binder::Declaration],
        files: files!("weave-declaration/2.1-draft": "declaration.schema.json"),
        frozen: None,
        summary: "2.0, plus what an extension control may say about itself: `view`, how a front end draws it \
                  from the node's other controls (`weave-control-view-1`), `owns`, the controls it shows in \
                  place of their rows, and `tall`. All optional; a reader that does not know them shows the \
                  ordinary rows.",
    },
    Revision {
        contract: "weave-agent-ui",
        major: 1,
        minor: 0,
        status: Status::Draft,
        binders: &[Binder::AgentUi],
        files: files!("weave-agent-ui/1.0-draft": "contract.md", "methods.json"),
        frozen: None,
        summary: "The native agent surfaces a set declares in [ui] (transcript, composer, decisions, run_queue, \
                  agent_body, controls) and the methods it serves for them in its RPC namespace: bounded \
                  history pages with large bodies offloaded to BLAKE3 blobs, chunked blob reads, prompts, \
                  decisions, runs and grants, plus the detached-stream delta rules.",
    },
];

/// The contracts [`TABLE`] names, in order.
pub fn contracts() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for r in TABLE {
        if !out.contains(&r.contract) {
            out.push(r.contract);
        }
    }
    out
}

/// Every revision of *contract*.
pub fn revisions(contract: &str) -> impl Iterator<Item = &'static Revision> + '_ {
    TABLE.iter().filter(move |r| r.contract == contract)
}

/// The newest stable revision of *contract*: what a new component is built
/// against, and what this host serves when asked for "the" revision.
pub fn current(contract: &str) -> Option<&'static Revision> {
    revisions(contract).filter(|r| r.status == Status::Stable).max_by_key(|r| (r.major, r.minor))
}

/// A contract and a revision, as a manifest or a handshake names them:
/// `"weave-node 1.0"`, `"weave-node 1"` (minor 0), `"weave-node 1.2-draft"`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContractRef {
    pub contract: String,
    pub major: u32,
    pub minor: u32,
    pub draft: bool,
}

impl ContractRef {
    pub fn new(contract: impl Into<String>, major: u32, minor: u32) -> Self {
        ContractRef { contract: contract.into(), major, minor, draft: false }
    }
}

impl fmt::Display for ContractRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let draft = if self.draft { "-draft" } else { "" };
        write!(f, "{} {}.{}{draft}", self.contract, self.major, self.minor)
    }
}

impl FromStr for ContractRef {
    type Err = Refused;

    fn from_str(text: &str) -> Result<Self, Refused> {
        let bad = || {
            Refused::new(
                "WL405",
                format!(
                    "{text:?} is not a contract reference (\"<contract> <major>.<minor>\", as \"weave-node 1.0\")"
                ),
            )
        };
        let mut parts = text.split_whitespace();
        let (Some(contract), Some(rev), None) = (parts.next(), parts.next(), parts.next()) else {
            return Err(bad());
        };
        let (rev, draft) = match rev.strip_suffix("-draft") {
            Some(r) => (r, true),
            None => (rev, false),
        };
        let mut nums = rev.split('.');
        let major = nums.next().and_then(|n| n.parse().ok()).ok_or_else(bad)?;
        let minor = match nums.next() {
            None => 0,
            Some(n) => n.parse().map_err(|_| bad())?,
        };
        if nums.next().is_some() {
            return Err(bad());
        }
        Ok(ContractRef { contract: contract.to_string(), major, minor, draft })
    }
}

/// What the host allows beyond the stable revisions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    /// Bind draft revisions (`WEAVE_CONTRACT_DRAFTS=1`; development builds).
    pub drafts: bool,
}

impl Policy {
    /// The policy the environment sets.
    pub fn from_env() -> Self {
        Policy { drafts: std::env::var("WEAVE_CONTRACT_DRAFTS").map(|v| v == "1").unwrap_or(false) }
    }
}

/// A revision the host binds, and a warning if it is on its way out.
#[derive(Clone, Debug)]
pub struct Bound {
    pub revision: &'static Revision,
    /// Set for a retiring revision (rule `WL404`): what to rebuild against.
    pub warning: Option<Refused>,
}

/// Why a reference does not bind: a lint rule and a message naming both
/// revisions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub rule: &'static str,
    pub message: String,
}

impl Refused {
    pub(crate) fn new(rule: &'static str, message: String) -> Self {
        Refused { rule, message }
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.rule, self.message)
    }
}

impl std::error::Error for Refused {}

/// Every rule this crate reports, as `weave-lint` lists rules.
pub const RULES: &[(&str, &str, &str)] = &[
    ("WL400", "error", "a contract this Weave does not know"),
    ("WL401", "error", "a revision this Weave does not bind"),
    ("WL402", "error", "a draft revision without WEAVE_CONTRACT_DRAFTS=1"),
    ("WL403", "error", "a retired revision"),
    ("WL404", "warning", "a retiring revision"),
    ("WL405", "error", "a malformed contract reference"),
];

fn served(contract: &str) -> String {
    let names: Vec<String> = revisions(contract).filter(|r| r.binds()).map(|r| r.revision()).collect();
    if names.is_empty() { "none".into() } else { names.join(", ") }
}

/// The revision *wanted* binds to, under *policy*.
///
/// A reference binds the revision it names, exactly: a component built
/// against 1.0 gets the 1.0 binder even where 1.1 exists, because 1.1's
/// adapter may expect exports 1.0 does not have.
pub fn bind(wanted: &ContractRef, policy: Policy) -> Result<Bound, Refused> {
    if !TABLE.iter().any(|r| r.contract == wanted.contract) {
        return Err(Refused::new(
            "WL400",
            format!(
                "{wanted}: this Weave knows no contract {:?} (it knows {})",
                wanted.contract,
                contracts().join(", ")
            ),
        ));
    }
    let found = revisions(&wanted.contract).find(|r| r.major == wanted.major && r.minor == wanted.minor);
    let Some(rev) = found else {
        return Err(Refused::new(
            "WL401",
            format!("{wanted}: this Weave binds {} {}", wanted.contract, served(&wanted.contract)),
        ));
    };
    match (rev.status, wanted.draft) {
        (Status::Draft, _) if !policy.drafts => Err(Refused::new(
            "WL402",
            format!(
                "{wanted} is a draft; drafts bind only with WEAVE_CONTRACT_DRAFTS=1 (this Weave binds {} {})",
                wanted.contract,
                served(&wanted.contract)
            ),
        )),
        (Status::Draft, false) | (Status::Stable | Status::Retiring | Status::Retired, true) => {
            Err(Refused::new(
                "WL401",
                format!(
                    "{wanted}: this Weave has {} {}, which is {}",
                    wanted.contract,
                    rev.revision(),
                    rev.status.as_str()
                ),
            ))
        }
        (Status::Retired, false) => {
            Err(Refused::new("WL403", format!("{wanted} is retired; rebuild against {}", successor(rev))))
        }
        (Status::Retiring, false) => Ok(Bound {
            revision: rev,
            warning: Some(Refused::new(
                "WL404",
                format!(
                    "{wanted} is retiring and goes in the next minor release of Weave; rebuild against {}",
                    successor(rev)
                ),
            )),
        }),
        (Status::Stable, false) | (Status::Draft, true) => Ok(Bound { revision: rev, warning: None }),
    }
}

fn successor(rev: &Revision) -> String {
    current(rev.contract).map(|r| r.name()).unwrap_or_else(|| format!("a newer {}", rev.contract))
}

/// [`bind`] for a reference written as text.
pub fn bind_str(wanted: &str, policy: Policy) -> Result<Bound, Refused> {
    bind(&wanted.parse()?, policy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_parse_and_print() {
        let r: ContractRef = "weave-node 1.0".parse().unwrap();
        assert_eq!(r, ContractRef::new("weave-node", 1, 0));
        assert_eq!("weave-node 1".parse::<ContractRef>().unwrap(), r);
        let d: ContractRef = "weave-node 1.2-draft".parse().unwrap();
        assert!(d.draft && d.minor == 2 && d.to_string() == "weave-node 1.2-draft");
        for bad in ["weave-node", "weave-node one", "weave-node 1.0.0", "a b c", ""] {
            assert_eq!(bad.parse::<ContractRef>().unwrap_err().rule, "WL405", "{bad}");
        }
    }
}

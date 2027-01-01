// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! What the control API answers: every method, with a summary and a JSON
//! Schema of its parameters. `weave.methods` returns this table; the MCP
//! adapter turns each entry into a tool.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use serde_json::{Map, Value as J, json};

/// One method of `weave-control`.
#[derive(Clone, Debug)]
pub struct MethodSpec {
    pub name: &'static str,
    pub summary: &'static str,
    /// Reads only: nothing in the document changes.
    pub read_only: bool,
    /// The JSON Schema of its `params` object.
    pub params: J,
}

impl MethodSpec {
    pub fn to_json(&self) -> J {
        json!({"name": self.name, "summary": self.summary, "read_only": self.read_only,
               "params": self.params})
    }
}

/// `(name, JSON type or schema, required, description)`.
type Field = (&'static str, J, bool, &'static str);

fn schema(fields: &[Field]) -> J {
    let mut props = Map::new();
    let mut required = Vec::new();
    for (name, ty, req, desc) in fields {
        let mut prop = if ty.is_string() { json!({"type": ty}) } else { ty.clone() };
        prop["description"] = json!(desc);
        props.insert((*name).into(), prop);
        if *req {
            required.push(json!(name));
        }
    }
    json!({"type": "object", "properties": props, "required": required, "additionalProperties": false})
}

fn s() -> J {
    json!("string")
}
fn b() -> J {
    json!("boolean")
}
fn i() -> J {
    json!("integer")
}
fn any() -> J {
    json!({})
}
fn xy() -> J {
    json!({"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2})
}
fn uids() -> J {
    json!({"type": "array", "items": {"type": "string"}})
}
fn press() -> J {
    json!({
        "type": "object",
        "properties": {"uid": {"type": "string"}, "action": {"type": "string"}},
        "required": ["uid", "action"],
        "additionalProperties": false,
    })
}
fn op() -> J {
    json!({"type": "object", "properties": {"op": {"type": "string", "enum": crate::ops::OP_KINDS}},
           "required": ["op"]})
}

/// The whole method table, in the order `weave.methods` lists it: a copy of
/// the catalogue built once in [`STABLE_SPECS`].
pub fn method_specs() -> Vec<MethodSpec> {
    STABLE_SPECS.clone()
}

/// The `weave-control 1.0` methods, built once.
static STABLE_SPECS: LazyLock<Vec<MethodSpec>> = LazyLock::new(build_method_specs);

/// [`STABLE_SPECS`] by name: the per-request lookups of [`is_mutating`] and
/// [`is_draft`] allocate nothing.
static STABLE_INDEX: LazyLock<HashMap<&'static str, usize>> = LazyLock::new(|| index_of(&STABLE_SPECS));

fn index_of(specs: &[MethodSpec]) -> HashMap<&'static str, usize> {
    specs.iter().enumerate().map(|(i, m)| (m.name, i)).collect()
}

fn build_method_specs() -> Vec<MethodSpec> {
    let m = |name, summary, read_only, fields: &[Field]| MethodSpec {
        name,
        summary,
        read_only,
        params: schema(fields),
    };
    vec![
        m(
            "weave.handshake",
            "The contract and revision this server serves, its methods and op kinds. \
           Name the revision you were written against; another major revision is refused.",
            true,
            &[("client", s(), false, "who is calling"), ("revision", s(), false, "e.g. \"1.0\"")],
        ),
        m("weave.methods", "Every method with a JSON Schema of its parameters.", true, &[]),
        m(
            "graph.describe",
            "Every node (uid, kind, title, state, position, ports and which are connected, \
           group), every wire as [src, output, dst, input], every group, and the history's state.",
            true,
            &[],
        ),
        m(
            "node.describe",
            "One node in full: its ports with their wires, every parameter (role, value, \
           default, enabled), displays, the last error, facts of a dynamic node, actions.",
            true,
            &[("uid", s(), true, "the node")],
        ),
        m(
            "graph.kinds",
            "The node kinds that can be placed, as declarations (weave-declaration-1): ports, \
           control schema, metadata.",
            true,
            &[("only", uids(), false, "only these kinds")],
        ),
        m(
            "history.state",
            "Undo and redo depth and labels, revision, generation, dirty flag, macro state.",
            true,
            &[],
        ),
        m(
            "events.take",
            "What changed since `since` (an event sequence number): engine and history events.",
            true,
            &[("since", i(), false, "the last sequence number seen; 0 for all kept")],
        ),
        m(
            "graph.apply",
            "Apply ops (the op schema, weave-ops 1) as one undoable step.",
            false,
            &[
                ("ops", json!({"type": "array", "items": op()}), true, "the ops, in order"),
                ("label", s(), false, "the undo step's name"),
            ],
        ),
        m(
            "ops.normalize",
            "The ops as the server reads them (defaults filled, new uids chosen); nothing is applied.",
            true,
            &[("ops", json!({"type": "array", "items": op()}), true, "the ops")],
        ),
        m(
            "node.add",
            "Place a node of `kind` (a class name or native kind); one undo step with its first values.",
            false,
            &[
                ("kind", s(), true, "from graph.kinds"),
                ("pos", xy(), false, "[x, y]"),
                ("title", s(), false, "its title"),
                ("params", json!({"type": "object"}), false, "first values"),
            ],
        ),
        m(
            "node.remove",
            "Remove nodes and their wires (a group they are in is dissolved), one undo step.",
            false,
            &[("uid", s(), false, "one node"), ("uids", uids(), false, "several")],
        ),
        m(
            "wire.connect",
            "Wire src.output to dst.input. Ports whose types do not connect are refused.",
            false,
            &[
                ("src", s(), true, "source node"),
                ("output", s(), true, "its output"),
                ("dst", s(), true, "target node"),
                ("input", s(), true, "its input"),
                ("check_types", b(), false, "refuse incompatible types (default true)"),
                ("replace", b(), false, "replace a wire already into the input (default true)"),
            ],
        ),
        m(
            "wire.disconnect",
            "Cut the wire into dst.input.",
            false,
            &[("dst", s(), true, "target node"), ("input", s(), true, "its input")],
        ),
        m(
            "param.set",
            "Set a control's value as an edit; returns what the node holds after it.",
            false,
            &[
                ("uid", s(), true, "the node"),
                ("name", s(), true, "the control"),
                ("value", any(), true, "the value"),
                (
                    "coalesce",
                    json!({"type": "string", "enum": ["window", "run", "run_break"]}),
                    false,
                    "how it folds into the undo history",
                ),
            ],
        ),
        m(
            "node.rename",
            "Change a node's title.",
            false,
            &[("uid", s(), true, "the node"), ("title", s(), true, "the title")],
        ),
        m(
            "node.set_state",
            "NORMAL, PASSTHROUGH or DISABLED.",
            false,
            &[("uid", s(), true, "the node"), ("state", s(), true, "the state")],
        ),
        m(
            "node.move",
            "Move nodes: {uid: [x, y]}, one undo step.",
            false,
            &[("moves", json!({"type": "object", "additionalProperties": xy()}), true, "new positions")],
        ),
        m(
            "node.resize",
            "Resize a node.",
            false,
            &[("uid", s(), true, "the node"), ("size", xy(), true, "[w, h]")],
        ),
        m(
            "node.minimize",
            "Minimize or restore a node.",
            false,
            &[("uid", s(), true, "the node"), ("minimized", b(), true, "minimized or not")],
        ),
        m(
            "node.color",
            "A header colour, as a palette position (null: the theme's default).",
            false,
            &[
                ("uid", s(), true, "the node"),
                ("color", json!({"type": ["integer", "null"]}), true, "palette position"),
            ],
        ),
        m(
            "port.add",
            "Add a port at the end of its side.",
            false,
            &[
                ("uid", s(), true, "the node"),
                ("name", s(), true, "port name"),
                ("datatype", s(), false, "default any"),
                ("output", b(), false, "an output (default: an input)"),
                ("description", s(), false, "tooltip"),
            ],
        ),
        m(
            "port.remove",
            "Remove a port and its wires.",
            false,
            &[
                ("uid", s(), true, "the node"),
                ("name", s(), true, "port name"),
                ("output", b(), false, "an output"),
            ],
        ),
        m(
            "group.create",
            "Group nodes, laid out as the canvas would; returns the group's uid.",
            false,
            &[("uids", uids(), true, "two or more nodes"), ("title", s(), false, "the group's title")],
        ),
        m("group.remove", "Dissolve a group; its members stay.", false, &[("uid", s(), true, "the group")]),
        m(
            "node.press",
            "Press a node's button: its handler runs; the values it sets are one undo step.",
            false,
            &[("uid", s(), true, "the node"), ("action", s(), true, "the button's name")],
        ),
        m("history.undo", "Undo the last step.", false, &[]),
        m("history.redo", "Redo the last undone step.", false, &[]),
        m(
            "history.begin",
            "Open a macro: the edits until history.end are one undo step.",
            false,
            &[("label", s(), false, "the step's name")],
        ),
        m("history.end", "Close the macro history.begin opened.", false, &[]),
        m("history.mark_clean", "Mark the current state as saved.", false, &[]),
        m(
            "graph.evaluate",
            "Evaluate every dirty node (reachable from `roots`); returns errors and what stays dirty.",
            false,
            &[
                ("roots", uids(), false, "only what these need"),
                ("parallel", b(), false, "independent nodes at once"),
            ],
        ),
        m(
            "node.request",
            "An output's value, evaluating what it needs first.",
            false,
            &[("uid", s(), true, "the node"), ("port", s(), true, "an output")],
        ),
        m(
            "node.cached",
            "An output's last computed value, evaluating nothing.",
            true,
            &[("uid", s(), true, "the node"), ("port", s(), true, "an output")],
        ),
        m("node.trigger", "Run a node now, manual nodes too.", false, &[("uid", s(), true, "the node")]),
        m(
            "session.save",
            "The graph as a session file (weave-document-1).",
            true,
            &[("sections", json!({"type": "object"}), false, "the host's own top-level keys")],
        ),
        m(
            "session.load",
            "Load a session file into the graph.",
            false,
            &[("text", s(), true, "the file's text")],
        ),
    ]
}

/// The revision the draft methods belong to.
pub const DRAFT: &str = "1.1-draft";

/// The methods `weave-control 1.1-draft` adds: plugin sets loaded and
/// reloaded through the API, ghosts bound, a node's form, a node's state for
/// an agent waiting on it, the view's select and focus, and a relaunch a
/// person answers. Served only when drafts are (`WEAVE_CONTRACT_DRAFTS=1`,
/// or [`crate::Control::with_drafts`]).
pub fn draft_method_specs() -> Vec<MethodSpec> {
    DRAFT_SPECS.clone()
}

/// The draft methods, built once.
static DRAFT_SPECS: LazyLock<Vec<MethodSpec>> = LazyLock::new(build_draft_method_specs);

/// [`DRAFT_SPECS`] by name.
static DRAFT_INDEX: LazyLock<HashMap<&'static str, usize>> = LazyLock::new(|| index_of(&DRAFT_SPECS));

/// The top-level namespace of every built-in method (`graph`, `node`, ...).
static BUILTIN_NS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    STABLE_SPECS.iter().chain(DRAFT_SPECS.iter()).filter_map(|m| m.name.split('.').next()).collect()
});

fn build_draft_method_specs() -> Vec<MethodSpec> {
    let m = |name, summary, read_only, fields: &[Field]| MethodSpec {
        name,
        summary,
        read_only,
        params: schema(fields),
    };
    vec![
        m(
            "plugins.list",
            "The plugin sets this host has loaded or refused (id, version, outcome, kinds, components with \
           their provider, contract and whether their artefact changed on disk) and the providers it can start.",
            true,
            &[],
        ),
        m(
            "plugins.load",
            "Load the plugin sets under `roots` (or the host's own roots): resolve, verify, grant, start, \
           register, reconcile. The API never grants a capability: a set that asks for one the project has \
           not granted loads only if the host asks its person and they say yes; otherwise it is refused \
           (WL314) with what it asks.",
            false,
            &[(
                "roots",
                uids(),
                false,
                "folders that hold plugin sets (each a folder with weave-plugin.toml)",
            )],
        ),
        m(
            "plugins.reload",
            "Reload one component (`set` and `component`) or, with neither, every component whose artefact \
           changed on disk: staged, linted, swapped into the open nodes in place; not an undo step. A build \
           that fails keeps the running one.",
            false,
            &[("set", s(), false, "the set's id"), ("component", s(), false, "the component's id")],
        ),
        m(
            "plugins.unload",
            "Unload one plugin set and remove its kinds from the palette. Open nodes keep their state. \
           Service-backed nodes report that the service was unloaded until a set providing their kind loads \
           again, and pending detached runs finish as interrupted. Other open nodes keep running their \
           current build. On load, existing nodes move to the available build in place. This operation is \
           outside document undo. Returns the kinds released and the number of open nodes using them.",
            false,
            &[("set", s(), true, "the set's id")],
        ),
        m(
            "plugins.pins",
            "The builds approved for good (\"always approve this build\"): each a WASM component's artefact by \
           its SHA-256, kept with the project's grants, of one set or of all. A pin is a person's standing yes \
           to load that exact build without being asked again; it grants no capability.",
            true,
            &[("set", s(), false, "a set's id; all sets when left out")],
        ),
        m(
            "plugins.pin",
            "Record a person's \"always approve this build\" for a loaded set's WASM component: its artefact on \
           disk must have the SHA-256 given, and the pin is void for any other digest. Native and Python \
           components are refused: they run with Weave's authority and are asked about every time. The caller \
           is the one that asked the person (such as Silk's node-dev floor); the pin grants no capability.",
            false,
            &[
                ("set", s(), true, "the set's id"),
                ("component", s(), true, "the component's id"),
                ("sha256", s(), true, "the build's SHA-256, lower-case hex"),
            ],
        ),
        m(
            "plugins.unpin",
            "Take back pinned builds of a set: of one component, of one build (`sha256`), or all of the set's. \
           The next load of such a build is asked about again. Returns how many went.",
            false,
            &[
                ("set", s(), true, "the set's id"),
                ("component", s(), false, "only this component's pins"),
                ("sha256", s(), false, "only this build's pins"),
            ],
        ),
        m(
            "plugins.install",
            "Install the newest compatible pinned release of a plugin set into the user plugin directory \
           after verifying the release archive's SHA-256.",
            false,
            &[("id", s(), true, "the set's full publisher/id")],
        ),
        m(
            "plugins.ensure",
            "Install missing requirements of a candidate set using compatible releases from the pinned \
           catalog. Names conflicting versions if a requirement cannot be satisfied.",
            false,
            &[("set", s(), true, "the set that requires other sets")],
        ),
        m(
            "document.reconcile",
            "Bind every ghost node whose kind can be built now, in place (same uid, wires, values); not an \
           undo step. Returns the uids bound, still missing and failed.",
            false,
            &[],
        ),
        m(
            "types.connects",
            "Which port types a wire may join: every registered type (lower case, as ports name them) and, \
           for each, the types its outputs connect to (the same, a cast, a base type, or generic). A front \
           end dims the ports a wire being drawn cannot reach.",
            true,
            &[],
        ),
        m(
            "types.describe",
            "Port type notes: for each registered type, its description, an encoding (a literal example of \
           its JSON value), its casts to other types (lossless, lossy or elementwise) and whether it is \
           generic. With `only`, just those types.",
            true,
            &[("only", uids(), false, "only these type names")],
        ),
        m(
            "kind.describe",
            "One kind's full declaration with its examples, plus derived fields: `trigger` (\
           \"automatic\" or \"manual\"; a manual kind's `trigger_note` names the action `evaluate` leaves \
           unrun, call it with node.press), `availability` (whether the kind can be placed now), `types` \
           (notes and casts for the port types it uses), and `reads_as` (for a display-only kind, \
           \"control:<name>\": where its result is read).",
            true,
            &[("kind", s(), true, "from graph.kinds")],
        ),
        m(
            "kind.icons",
            "The node icons loaded plugin sets ship in their `icons/` folders: per set its kinds and its \
           icons by name, as checked SVG. A kind's `meta.icon`, `class_icon` and `subclass_icon` may name one.",
            true,
            &[],
        ),
        m(
            "kind.preview",
            "A kind's ports and controls for some facts, without placing a node: a dynamic kind's shape \
           for `facts`. Refuses facts outside the ranges its declaration declares.",
            true,
            &[
                ("kind", s(), true, "from graph.kinds"),
                ("facts", json!({"type": "object"}), true, "the facts (see structure.facts)"),
            ],
        ),
        m(
            "node.timing",
            "How long a node's kernel took to compute: the last time, the mean, the fastest and the total, \
           in milliseconds, over `runs` computes (the kernel's compute alone, without gathering inputs). \
           With `reset`, its count starts over after this answer (a benchmark's warm-up is done).",
            false,
            &[("uid", s(), true, "the node"), ("reset", b(), false, "start the count over")],
        ),
        m(
            "node.form",
            "A node's form: its declaration's control rows (weave-declaration-2 `controls`, what the Qt \
           renderer and weave-view's Form build widgets from) with each parameter's value and whether it is \
           enabled. With `kind` and no `uid`, the kind's form at its defaults.",
            true,
            &[("uid", s(), false, "the node"), ("kind", s(), false, "a kind, for its form at defaults")],
        ),
        m(
            "node.table",
            "A window of a table display: the cells of `rows` rows from `row` and `columns` columns from \
           `column` (each to the table's end when left out), as the text the Qt view shows, with the window's \
           headers and the whole table's size (`rows`, `cols`). Under this draft `node.describe` reports a table \
           display holding an array as `{\"$table\": {rows, cols, shape, dtype, columns}}` and never sends the \
           array: read it here a window at a time. Rows a node built by hand stay inline and read here too.",
            true,
            &[
                ("uid", s(), true, "the node"),
                ("name", s(), true, "the table display"),
                ("row", i(), false, "the first row (0)"),
                ("rows", i(), false, "how many rows (to the end)"),
                ("column", i(), false, "the first column (0)"),
                ("columns", i(), false, "how many columns (to the end)"),
            ],
        ),
        m(
            "node.collapse_ports",
            "Fold a node's ports into one summary port a side at its header's ends, keeping its body and \
           form (or unfold them): the middle step of a minimize button's cycle (full, ports collapsed, \
           minimized). With `minimized`, the node is also minimized or restored in the same undo step. \
           `node.describe` and `graph.describe` say `ports_collapsed`.",
            false,
            &[
                ("uid", s(), true, "the node"),
                ("collapsed", b(), true, "its ports folded or not"),
                ("minimized", b(), false, "minimize or restore it too"),
            ],
        ),
        m(
            "session.clear",
            "Empty the graph, for a new session or before `session.load` opens another: every group and node \
           goes and the history starts empty and clean, as after a load (not an undo step). Returns how many \
           nodes went.",
            false,
            &[],
        ),
        m(
            "group.update",
            "Configure a group: a new title, and/or only some of its members (two or more; the others return \
           to the canvas, and what its spec says of them goes). One undo step; `changed` is false when \
           nothing did.",
            false,
            &[
                ("uid", s(), true, "the group"),
                ("title", s(), false, "its new title"),
                ("members", uids(), false, "the members it keeps"),
            ],
        ),
        m(
            "param.drag",
            "One step of a drag: set a control's value as `param.set` does, as part of gesture \
           *gesture*. Every step of one gesture over one node is one undo step, however slow it is \
           and however many controls it moves; another edit in between ends it. `cancel` says the \
           value is the one the drag started with: the gesture's undo step is taken back.",
            false,
            &[
                ("uid", s(), true, "the node"),
                ("name", s(), true, "the control"),
                ("value", any(), true, "the value"),
                (
                    "gesture",
                    json!({"type": "integer", "minimum": 0}),
                    true,
                    "the drag this belongs to: a number the caller uses once",
                ),
                ("cancel", b(), false, "the drag was given up (default false)"),
            ],
        ),
        m(
            "param.remember",
            "A finished pick of a path control with a history (`Path(history=N)`): the path (else the \
           control's value) goes first among its recent paths, which the node saves as `path_history`. \
           Not an undo step and nothing runs. Returns the recent paths; `node.describe` lists them as a \
           parameter's `recent`.",
            false,
            &[
                ("uid", s(), true, "the node"),
                ("name", s(), true, "the path control"),
                ("path", s(), false, "the path picked (default: the control's value)"),
            ],
        ),
        m(
            "fs.list",
            "One folder's entries, for a permission tree drawn where the disk cannot be read: folders \
           first, each group by name ignoring case, hidden entries left out. Only a folder that is one of \
           the `roots` the node's tree shows (its display of the control's name, `{\"roots\", \"ceiling\"}`) \
           or inside one lists; the path and the roots are resolved on disk first, so no spelling reaches \
           outside them. Returns `{\"path\", \"entries\": [{\"name\", \"path\", \"dir\"}]}`, each entry's \
           path under the path as asked.",
            true,
            &[
                ("uid", s(), true, "the node"),
                ("name", s(), true, "the permission tree control"),
                ("path", s(), true, "the folder"),
            ],
        ),
        m(
            "graph.start",
            "Evaluate in the background: apply the jobs that finished, cancel the ones whose node was edited \
           (it runs again), and start every dirty, non-manual node whose upstream is settled; returns at once \
           with `{\"started\", \"finished\", \"running\"}` (uids). A node computing shows as COMPUTING and logs a \
           `computing` event. A node that failed is not started again until an edit, and is described with \
           `\"waiting\": true` till then. The blocking evaluations \
           and a load wait for the jobs out. `run` names nodes to run once, manual or failed ones too (what is \
           below them follows). `press` presses a node's button first, as node.press does, but what the \
           button runs starts in the background. A host whose canvas evaluates by itself answers `{\"host\": true}` and starts \
           nothing; there `run` runs the nodes before it answers, as node.trigger does.",
            false,
            &[
                ("run", uids(), false, "nodes to run once now, manual ones too"),
                ("press", press(), false, "a button to press: `{\"uid\", \"action\"}`"),
            ],
        ),
        m(
            "node.state",
            "A node's status in one cheap call, for an agent waiting on its own evaluation: `state` \
           (NORMAL, PASSTHROUGH, DISABLED, COMPUTING or ERROR -- a job out or a run computing elsewhere \
           reads COMPUTING), `dirty`, `computing`, `detached` (computing elsewhere, holding no compute \
           thread), `inputs_changed` (edited while a detached run lasts), `waiting` (still busy, or failed \
           and waiting for an edit before it runs again) and `error` (`null`, or the message and traceback \
           of the last failure).",
            true,
            &[("uid", s(), true, "the node")],
        ),
        m(
            "view.select",
            "Select nodes in the shell's view (the canvas highlights them): the *show me* an agent asks \
           for and what a decision inbox opens. Every uid must be a node of the document. Logs a \
           `view.select` event; not an undo step and nothing runs. A host without a view logs it and shows \
           it when one attaches.",
            false,
            &[("uids", uids(), true, "the nodes to select")],
        ),
        m(
            "view.focus",
            "Bring one node into view (the canvas centres it and selects it): the *show me this* of a \
           decision or an error report. The uid must be a node of the document. Logs a `view.focus` event; \
           not an undo step and nothing runs.",
            false,
            &[("uid", s(), true, "the node to show")],
        ),
        m(
            "app.request_relaunch",
            "Ask the person to restart Weave, saying why (\"an agent asks to restart Weave to load X\"): \
           the shell shows a banner with Restart and Not now. Never restarts by itself (D79): the call \
           only logs an `app.relaunch_requested` event and answers at once, so the person stays in \
           control and nothing is lost mid-edit.",
            false,
            &[("reason", s(), true, "why a restart is asked for, in the person's words")],
        ),
    ]
}

/// The spec called *name*, looking in the draft table only when `drafts`.
pub(crate) fn spec_of(name: &str, drafts: bool) -> Option<&'static MethodSpec> {
    match STABLE_INDEX.get(name) {
        Some(&i) => Some(&STABLE_SPECS[i]),
        None if drafts => DRAFT_INDEX.get(name).map(|&i| &DRAFT_SPECS[i]),
        None => None,
    }
}

/// Whether *name* is a draft method.
pub fn is_draft(name: &str) -> bool {
    DRAFT_INDEX.contains_key(name)
}

/// Whether *name* is a served method that changes the document (or runs a
/// node): `graph.apply`, `node.add`, `graph.start` ... A name this revision
/// does not serve is not mutating.
pub fn is_mutating(name: &str, drafts: bool) -> bool {
    spec_of(name, drafts).is_some_and(|m| !m.read_only)
}

/// Whether *prefix* is the namespace of a built-in method.
pub fn is_method_namespace(prefix: &str) -> bool {
    BUILTIN_NS.contains(prefix)
}

#[cfg(feature = "plugins")]
pub(crate) fn builtin_namespaces() -> impl Iterator<Item = &'static str> {
    BUILTIN_NS.iter().copied()
}

/// One control-plane event kind documented under `weave-control`.
#[derive(Clone, Debug)]
pub struct EventSpec {
    pub kind: &'static str,
    pub summary: &'static str,
    pub payload: J,
}

impl EventSpec {
    pub fn to_json(&self) -> J {
        json!({"kind": self.kind, "summary": self.summary, "payload": self.payload})
    }
}

/// The control-plane event kinds added in `weave-control 1.1-draft`.
pub fn draft_event_specs() -> Vec<EventSpec> {
    vec![
        EventSpec {
            kind: "node.live",
            summary: "Coalesced mid-compute display, progress, and stream updates emitted while a background job is running.",
            payload: schema(&[
                ("uid", s(), true, "the computing node"),
                ("run_gen", i(), true, "monotonic run generation for stale-frame filtering"),
                (
                    "displays",
                    json!({"type": "object"}),
                    true,
                    "coalesced display updates keyed by control name",
                ),
                (
                    "progress",
                    json!({"type": ["integer", "null"]}),
                    true,
                    "latest progress percentage, if updated",
                ),
                (
                    "streams",
                    json!({
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "port": {"type": "string"},
                                "value": {}
                            },
                            "required": ["port", "value"]
                        }
                    }),
                    true,
                    "ordered stream chunks emitted since the last tick",
                ),
            ]),
        },
        EventSpec {
            kind: "view.select",
            summary: "`view.select` asked the shell's view to select these nodes. The view highlights them; \
                  nothing in the document changed.",
            payload: schema(&[("uids", uids(), true, "the nodes asked for")]),
        },
        EventSpec {
            kind: "view.focus",
            summary: "`view.focus` asked the shell's view to show this node (centred, selected). The view \
                  brings it into sight; nothing in the document changed.",
            payload: schema(&[("uid", s(), true, "the node asked for")]),
        },
        EventSpec {
            kind: "app.relaunch_requested",
            summary: "`app.request_relaunch` asked the person to restart Weave, saying why. The shell shows a \
                  banner (Restart / Not now); nothing restarts by itself (D79).",
            payload: schema(&[("reason", s(), true, "why a restart is asked for")]),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_methods_are_new_names_with_schemas() {
        let stable: Vec<&str> = method_specs().iter().map(|m| m.name).collect();
        for m in draft_method_specs() {
            assert!(!stable.contains(&m.name), "{} is already in 1.0", m.name);
            assert_eq!(m.params["type"], "object", "{}", m.name);
            assert!(is_draft(m.name));
        }
        assert!(!is_draft("graph.describe"));
    }

    #[test]
    fn every_method_has_a_schema_and_a_unique_name() {
        let specs = method_specs();
        let mut names: Vec<&str> = specs.iter().map(|m| m.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), specs.len());
        for m in &specs {
            assert_eq!(m.params["type"], "object", "{}", m.name);
        }
    }

    /// The cached lookups answer exactly what the served table says: they are
    /// what `Control::call` and `Control::dispatch` consult in place of
    /// scanning `Control::specs()` per request.
    #[test]
    fn cached_lookups_agree_with_control_specs() {
        for drafts in [false, true] {
            let served = crate::Control::new().with_drafts(drafts).specs();
            let expected: Vec<&MethodSpec> = if drafts {
                STABLE_SPECS.iter().chain(DRAFT_SPECS.iter()).collect()
            } else {
                STABLE_SPECS.iter().collect()
            };
            // The cache is the table, in the same order, with the same contents.
            assert_eq!(served.len(), expected.len(), "drafts={drafts}");
            for (got, want) in served.iter().zip(&expected) {
                assert_eq!(got.name, want.name, "drafts={drafts}");
                assert_eq!(got.summary, want.summary, "{}", got.name);
                assert_eq!(got.read_only, want.read_only, "{}", got.name);
                assert_eq!(got.params, want.params, "{}", got.name);
                assert!(STABLE_INDEX.contains_key(got.name) || DRAFT_INDEX.contains_key(got.name));
            }
            for m in &served {
                assert_eq!(
                    is_mutating(m.name, drafts),
                    !m.read_only,
                    "is_mutating({}, drafts={drafts})",
                    m.name
                );
                assert_eq!(is_draft(m.name), DRAFT_INDEX.contains_key(m.name), "{}", m.name);
            }
            // A method this revision does not serve is neither: with drafts off
            // the draft table is out of reach, and a name in neither table is a
            // custom namespace's, which `call` and `dispatch` never count.
            for name in STABLE_SPECS.iter().chain(DRAFT_SPECS.iter()).map(|m| m.name) {
                if served.iter().all(|m| m.name != name) {
                    assert!(!is_mutating(name, drafts), "{name} is not served with drafts={drafts}");
                }
            }
        }
        for unknown in ["", "graph", "graph.nope", "no.such.method", "silk.custom", "plugins.nope"] {
            assert!(!is_mutating(unknown, false), "{unknown}");
            assert!(!is_mutating(unknown, true), "{unknown}");
            assert!(!is_draft(unknown), "{unknown}");
        }
    }
}

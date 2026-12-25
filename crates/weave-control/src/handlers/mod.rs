// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The built-in methods: one handler per method, in the module that owns its
//! namespace, and the table that finds them.
//!
//! [`crate::Control::dispatch`] is then three steps -- refuse a method this
//! server does not serve, offer `<prefix>.*` to the session's custom
//! namespaces, and run the one [`BuiltinMethod`] the registry holds for the
//! name -- after what every request does first ([`PreDispatch`]).
//!
//! * [`graph`] -- `graph.*`, `ops.*`, `wire.*`, `param.*`, `port.*`,
//!   `group.*`, `types.*`, `document.*`
//! * [`node`] -- `node.*`
//! * [`session`] -- `session.*`, `history.*`, `weave.*`
//! * [`plugins`] -- `plugins.*`
//! * [`fs`] -- `fs.*`
//! * [`view`] -- `view.*`, `app.*`
//! * [`events`] -- `events.*`
//!
//! A handler runs once [`crate::Control`] has read the parameters and done
//! what [`PreDispatch`] says; it returns the method's result. `Fields::what`
//! is the name the client asked for, so a handler that serves two names
//! (`node.resize` and `node.minimize`) tells them apart as the `match` this
//! table replaced did.

pub(crate) mod events;
pub(crate) mod fs;
pub(crate) mod graph;
pub(crate) mod kind;
pub(crate) mod node;
pub(crate) mod plugins;
pub(crate) mod session;
pub(crate) mod view;

use std::collections::HashMap;
use std::sync::LazyLock;

use serde_json::{Value as J, json};
use weave_core::document::Document;
use weave_core::value::Value;

use crate::ops::Fields;
use crate::{Control, RpcError, Session};

// ── the registry ─────────────────────────────────────────────────────────

/// One built-in method of `weave-control`.
pub(crate) struct BuiltinMethod {
    /// Whether it belongs to the draft revision: served only with drafts on
    /// (`methods::is_draft` says the same of the same names).
    pub(crate) draft: bool,
    /// What a request does before the handler runs.
    pub(crate) pre: PreDispatch,
    /// The method's own body.
    pub(crate) handler: Handler,
}

/// A method's body: the control, its host, and the parameters it was asked
/// with (`Fields::what` is the method's name).
pub(crate) type Handler = fn(&mut Control, &mut dyn Session, Fields<'_>) -> Result<J, RpcError>;

/// What a request does before its handler runs, past reading the parameters.
///
/// Three kinds of call ask something of the graph before they can answer: a
/// blocking evaluation and the node calls wait for the jobs `graph.start`
/// left computing, and for the runs computing elsewhere above the nodes they
/// name; a load or a clear waits too, then starts the flight over, because
/// the graph it went with is gone. Everything else goes straight to its
/// handler.
#[derive(Clone, Copy, Default)]
pub(crate) struct PreDispatch {
    /// Wait for the background jobs out to land (`Control::land`).
    pub(crate) land: bool,
    /// Then wait, at most `Control::detached_wait`, for the runs computing
    /// elsewhere above the nodes this names (`Control::await_detached`).
    pub(crate) above: Option<Above>,
    /// Start the flight over: a load or a clear replaces the graph.
    pub(crate) restart: bool,
}

impl PreDispatch {
    /// Nothing: straight to the handler.
    const NONE: PreDispatch = PreDispatch { land: false, above: None, restart: false };

    /// Land the flight, then wait for the runs computing elsewhere above the
    /// nodes *above* names.
    const fn above(above: Above) -> Self {
        PreDispatch { land: true, above: Some(above), restart: false }
    }

    /// Land the flight and start it over: `session.load` and `session.clear`
    /// replace the graph, so nothing computed of it is worth waiting for.
    const fn reload() -> Self {
        PreDispatch { land: true, above: None, restart: true }
    }
}

/// The wait a [`PreDispatch`] asks for: which runs computing elsewhere a
/// blocking call waits out, read from the parameters it was asked with.
pub(crate) type Above = fn(&Fields<'_>) -> Result<WaitAbove, RpcError>;

/// Which runs computing elsewhere a blocking call waits out.
pub(crate) enum WaitAbove {
    /// Every one of them (`graph.evaluate` of everything: what is below the
    /// roots has no inputs yet, so none of them is settled).
    Everywhere,
    /// The runs above these nodes.
    Above(Vec<String>),
}

/// The roots `graph.evaluate` names, if it names any: what computes
/// elsewhere below them is what its evaluation waits for.
fn above_roots(p: &Fields<'_>) -> Result<WaitAbove, RpcError> {
    match p.get("roots") {
        None => Ok(WaitAbove::Everywhere),
        Some(_) => Ok(WaitAbove::Above(uid_list_key(p, "roots")?)),
    }
}

/// The one node `node.request`, `node.trigger` and `node.press` name.
fn above_uid(p: &Fields<'_>) -> Result<WaitAbove, RpcError> {
    Ok(WaitAbove::Above(vec![p.str("uid")?]))
}

/// Every built-in method, by the name it answers.
static REGISTRY: LazyLock<HashMap<&'static str, BuiltinMethod>> = LazyLock::new(build);

/// The built-in method called *name*, if there is one.
pub(crate) fn get(name: &str) -> Option<&'static BuiltinMethod> {
    REGISTRY.get(name)
}

/// Whether *name* is a draft method: served only with drafts on.
pub(crate) fn is_draft(name: &str) -> bool {
    REGISTRY.get(name).is_some_and(|m| m.draft)
}

/// What a request for *name* does before its handler runs.
pub(crate) fn pre_dispatch(name: &str) -> PreDispatch {
    REGISTRY.get(name).map_or_else(PreDispatch::default, |m| m.pre)
}

/// The table, in the order `weave.methods` lists it: `weave-control 1.0`,
/// then the draft revision's.
fn build() -> HashMap<&'static str, BuiltinMethod> {
    use PreDispatch as Pre;

    let mut table: HashMap<&'static str, BuiltinMethod> = HashMap::new();
    let mut add = |name: &'static str, draft: bool, pre: PreDispatch, handler: Handler| {
        table.insert(name, BuiltinMethod { draft, pre, handler });
    };

    // ── weave-control 1.0 ────────────────────────────────────────────────
    add("weave.handshake", false, Pre::NONE, session::weave_handshake);
    add("weave.methods", false, Pre::NONE, session::weave_methods);
    add("graph.describe", false, Pre::NONE, graph::graph_describe);
    add("node.describe", false, Pre::NONE, node::node_describe);
    add("graph.kinds", false, Pre::NONE, graph::graph_kinds);
    add("history.state", false, Pre::NONE, session::history_state);
    add("events.take", false, Pre::NONE, events::events_take);
    add("graph.apply", false, Pre::NONE, graph::graph_apply);
    add("ops.normalize", false, Pre::NONE, graph::ops_normalize);
    add("node.add", false, Pre::NONE, node::node_add);
    add("node.remove", false, Pre::NONE, node::node_remove);
    add("wire.connect", false, Pre::NONE, graph::wire_connect);
    add("wire.disconnect", false, Pre::NONE, graph::wire_disconnect);
    add("param.set", false, Pre::NONE, graph::param_set);
    add("node.rename", false, Pre::NONE, node::node_rename);
    add("node.set_state", false, Pre::NONE, node::node_set_state);
    add("node.move", false, Pre::NONE, node::node_move);
    add("node.resize", false, Pre::NONE, node::node_resize_or_minimize);
    add("node.minimize", false, Pre::NONE, node::node_resize_or_minimize);
    add("node.color", false, Pre::NONE, node::node_color);
    add("port.add", false, Pre::NONE, graph::port_add_or_remove);
    add("port.remove", false, Pre::NONE, graph::port_add_or_remove);
    add("group.create", false, Pre::NONE, graph::group_create);
    add("group.remove", false, Pre::NONE, graph::group_remove);
    add("node.press", false, Pre::above(above_uid), node::node_press);
    add("history.undo", false, Pre::NONE, session::history_undo);
    add("history.redo", false, Pre::NONE, session::history_redo);
    add("history.begin", false, Pre::NONE, session::history_begin);
    add("history.end", false, Pre::NONE, session::history_end);
    add("history.mark_clean", false, Pre::NONE, session::history_mark_clean);
    add("graph.evaluate", false, Pre::above(above_roots), graph::graph_evaluate);
    add("node.request", false, Pre::above(above_uid), node::node_request_or_cached);
    // `node.cached` computes nothing: it reads what is there already.
    add("node.cached", false, Pre::NONE, node::node_request_or_cached);
    add("node.trigger", false, Pre::above(above_uid), node::node_trigger);
    add("session.save", false, Pre::NONE, session::session_save);
    add("session.load", false, Pre::reload(), session::session_load);

    // ── weave-control 1.1-draft ─────────────────────────────────────────
    add("plugins.list", true, Pre::NONE, plugins::plugins_list);
    add("plugins.load", true, Pre::NONE, plugins::plugins_load);
    add("plugins.reload", true, Pre::NONE, plugins::plugins_reload);
    add("plugins.unload", true, Pre::NONE, plugins::plugins_unload);
    add("plugins.pins", true, Pre::NONE, plugins::plugins_pins);
    add("plugins.pin", true, Pre::NONE, plugins::plugins_pin);
    add("plugins.unpin", true, Pre::NONE, plugins::plugins_unpin);
    add("plugins.install", true, Pre::NONE, plugins::plugins_install);
    add("plugins.ensure", true, Pre::NONE, plugins::plugins_ensure);
    add("document.reconcile", true, Pre::NONE, graph::document_reconcile);
    add("types.connects", true, Pre::NONE, graph::types_connects);
    add("types.describe", true, Pre::NONE, kind::types_describe);
    add("kind.describe", true, Pre::NONE, kind::kind_describe);
    add("kind.preview", true, Pre::NONE, kind::kind_preview);
    add("kind.icons", true, Pre::NONE, kind::kind_icons);
    add("node.timing", true, Pre::NONE, node::node_timing);
    add("node.form", true, Pre::NONE, node::node_form);
    add("node.table", true, Pre::NONE, node::node_table);
    add("node.collapse_ports", true, Pre::NONE, node::node_collapse_ports);
    add("session.clear", true, Pre::reload(), session::session_clear);
    add("group.update", true, Pre::NONE, graph::group_update);
    add("param.remember", true, Pre::NONE, graph::param_remember);
    add("param.drag", true, Pre::NONE, graph::param_drag);
    add("fs.list", true, Pre::NONE, fs::fs_list);
    add("graph.start", true, Pre::NONE, graph::graph_start);
    add("node.state", true, Pre::NONE, node::node_state);
    add("view.select", true, Pre::NONE, view::view_select);
    add("view.focus", true, Pre::NONE, view::view_focus);
    add("app.request_relaunch", true, Pre::NONE, view::app_request_relaunch);

    table
}

// ── what the handlers share ──────────────────────────────────────────────

/// The choice options a control *name* has in declaration *rows*, as
/// `{value, label}` objects, when the row is a choice.
fn choice_options(rows: &[J], name: &str) -> Option<J> {
    let row = rows.iter().find(|r| r["name"].as_str() == Some(name))?;
    if row["kind"] != "choice" {
        return None;
    }
    let options: Vec<J> = row["options"]
        .as_array()?
        .iter()
        .map(|o| {
            json!({"value": o.get("value").cloned().unwrap_or(J::Null),
                        "label": o.get("label").cloned().unwrap_or(J::Null)})
        })
        .collect();
    Some(J::Array(options))
}

/// Refuse *value* when control *name* of *kind* is a `choice` whose options
/// do not include it, naming the allowed `{value, label}` rows. A dynamic
/// node's current rows (from `Session::controls`) take precedence over the
/// declaration's static row; *kinds* is the cached declaration list.
pub(crate) fn check_choice_with(
    s: &mut dyn Session,
    kinds: &[J],
    kind: &str,
    facts: &J,
    name: &str,
    value: &Value,
) -> Result<(), RpcError> {
    let mut options = None;
    if let Some(rows) = s.controls(kind, facts)? {
        options = choice_options(&rows, name);
    }
    if options.is_none() {
        let decl = kinds
            .iter()
            .find(|d| d["kind"].as_str() == Some(kind))
            .or_else(|| kinds.iter().find(|d| d["module"].as_str() == Some(kind)));
        if let Some(decl) = decl {
            options = decl.get("controls").and_then(J::as_array).and_then(|rows| choice_options(rows, name));
        }
    }
    let Some(options) = options else { return Ok(()) };
    let given = value.to_json().unwrap_or(J::Null);
    if options.as_array().is_some_and(|opts| opts.iter().any(|o| o["value"] == given)) {
        return Ok(());
    }
    let names: Vec<String> = options
        .as_array()
        .into_iter()
        .flatten()
        .map(|o| {
            let v = o["value"].as_str().map(str::to_string).unwrap_or_else(|| o["value"].to_string());
            let l = o["label"].as_str().unwrap_or("").to_string();
            if l.is_empty() || l == v { v } else { format!("{v} ({l})") }
        })
        .collect();
    Err(RpcError::new(
        RpcError::REFUSED,
        format!("{kind}.{name}: {given} is not a choice value; allowed: {}", names.join(", ")),
    )
    .with_data(json!({"control": name, "value": given, "options": options})))
}

/// [`check_choice_with`] with the declaration list fetched for this call.
pub(crate) fn check_choice(
    s: &mut dyn Session,
    kind: &str,
    facts: &J,
    name: &str,
    value: &Value,
) -> Result<(), RpcError> {
    let kinds = s.kinds()?;
    check_choice_with(s, &kinds, kind, facts, name, value)
}

/// The values with no JSON form met while a closure held the graph, resolved
/// through the session once it is released.
#[derive(Default)]
pub(crate) struct Pending(Vec<Value>);

impl Pending {
    pub(crate) fn put(&mut self, v: &Value) -> J {
        match v.to_json() {
            Some(j) => j,
            None => {
                self.0.push(v.clone());
                json!({"$pending": self.0.len() - 1})
            }
        }
    }

    pub(crate) fn resolve(self, out: &mut J, session: &mut dyn Session) {
        if self.0.is_empty() {
            return;
        }
        let values: Vec<J> = self.0.iter().map(|v| session.value_json(v)).collect();
        fn walk(j: &mut J, values: &[J]) {
            match j {
                J::Object(map) => {
                    if map.len() == 1
                        && let Some(i) = map.get("$pending").and_then(J::as_u64)
                    {
                        *j = values[i as usize].clone();
                        return;
                    }
                    map.values_mut().for_each(|v| walk(v, values));
                }
                J::Array(items) => items.iter_mut().for_each(|v| walk(v, values)),
                _ => {}
            }
        }
        walk(out, &values);
    }
}

/// Under the draft, a node that failed in the background says it waits
/// (`"waiting": true`): it does not run again until an edit or a `run`.
/// Left out otherwise.
pub(crate) fn mark_waiting(node: &mut J, waiting: bool) {
    if waiting {
        node["waiting"] = json!(true);
    }
}

/// The history's state, as `history.state` and `graph.describe` report it.
pub(crate) fn history_state_json(doc: &Document) -> J {
    let h = doc.history();
    json!({
        "can_undo": h.can_undo(), "can_redo": h.can_redo(),
        "undo_label": h.next_undo_label(), "redo_label": h.next_redo_label(),
        "undo_depth": h.undo_len(), "redo_depth": h.redo_len(),
        "revision": h.revision(), "generation": h.generation(),
        "dirty": h.is_dirty(), "in_macro": h.in_macro(), "restoring": h.restoring(),
    })
}

/// The uids a call names: `"uid"`, or `"uids"`.
pub(crate) fn uid_list(p: &Fields<'_>) -> Result<Vec<String>, RpcError> {
    if let Some(uid) = p.opt_str("uid")? {
        return Ok(vec![uid]);
    }
    uid_list_key(p, "uids")
}

/// The uids under *key*.
pub(crate) fn uid_list_key(p: &Fields<'_>, key: &str) -> Result<Vec<String>, RpcError> {
    match p.get(key) {
        Some(J::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| RpcError::params(format!("\"{key}\" holds uids (strings)")))
            })
            .collect(),
        _ => Err(RpcError::params(format!("{}: \"{key}\" must be a list of uids", p.what))),
    }
}

// ── tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{draft_method_specs, method_specs, methods};

    /// The served methods, in the order `weave.methods` lists them.
    fn served() -> Vec<&'static str> {
        method_specs().into_iter().chain(draft_method_specs()).map(|m| m.name).collect()
    }

    /// What a request does before its handler runs, as one word: `-` for
    /// nothing, `wait:uid` or `wait:roots` for the two waits (they differ in
    /// the parameter they read), `reload` for a load that starts the flight
    /// over.
    fn policy(name: &str) -> &'static str {
        let pre = pre_dispatch(name);
        if pre.restart {
            return "reload";
        }
        let Some(above) = pre.above else { return "-" };
        let params = json!({"uid": "u", "roots": ["r"]});
        let fields = Fields::of(name, &params).expect("an object");
        match above(&fields) {
            Ok(WaitAbove::Above(uids)) if uids == ["u".to_string()] => "wait:uid",
            Ok(WaitAbove::Above(uids)) if uids == ["r".to_string()] => "wait:roots",
            _ => "unknown",
        }
    }

    /// The `match` the registry replaced did exactly this before a handler
    /// ran: these six landed the flight and waited for the runs computing
    /// elsewhere above the nodes they name (`graph.evaluate`'s roots, the
    /// one node a `node.request`, `node.press` or `node.trigger` names), and
    /// a load or a clear did, then started the flight over. Nothing else
    /// asked anything of the graph first.
    #[test]
    fn the_pre_dispatch_policy_is_the_one_the_dispatcher_replaced() {
        let names = served();
        assert_eq!(names.len(), 64, "every built-in method has a row here");

        let mut expected: HashMap<&'static str, &'static str> = names.iter().map(|n| (*n, "-")).collect();
        expected.insert("graph.evaluate", "wait:roots");
        for name in ["node.request", "node.press", "node.trigger"] {
            expected.insert(name, "wait:uid");
        }
        for name in ["session.load", "session.clear"] {
            expected.insert(name, "reload");
        }
        // Provisioning writes plugin artifacts to disk. It neither swaps a
        // live component nor changes the session graph or its active flight.
        for name in ["plugins.install", "plugins.ensure"] {
            expected.insert(name, "-");
        }

        for name in &names {
            assert_eq!(policy(name), expected[name], "{name}: what a request does before its handler");
        }
        let landing: Vec<&str> = names.iter().copied().filter(|n| pre_dispatch(n).land).collect();
        assert_eq!(
            landing,
            ["node.press", "graph.evaluate", "node.request", "node.trigger", "session.load", "session.clear"],
            "the methods that wait for the background flight"
        );
        let restarting: Vec<&str> = names.iter().copied().filter(|n| pre_dispatch(n).restart).collect();
        assert_eq!(restarting, ["session.load", "session.clear"], "a load replaces the graph");
    }

    /// A session whose dynamic control rows are present only for one
    /// structure-key fact shape.
    struct DynamicControls;

    impl Session for DynamicControls {
        fn now(&self) -> u64 {
            0
        }
        fn graph(&mut self, _: &mut crate::GraphFn<'_>) -> Result<(), RpcError> {
            unreachable!("check_choice_with only asks controls")
        }
        fn controls(&mut self, kind: &str, facts: &J) -> Result<Option<Vec<J>>, RpcError> {
            assert_eq!(kind, "DynamicKind");
            Ok((facts["dynamic"] == true).then(|| {
                vec![json!({
                    "name": "mode",
                    "kind": "choice",
                    "options": [{"value": "from_facts", "label": "From facts"}],
                })]
            }))
        }
    }

    #[test]
    fn dynamic_control_rows_win_over_the_static_choice() {
        let kinds = vec![json!({
            "kind": "DynamicKind",
            "controls": [{
                "name": "mode",
                "kind": "choice",
                "options": [{"value": "static", "label": "Static"}],
            }],
        })];
        let mut session = DynamicControls;
        let facts = json!({"dynamic": true});
        assert!(
            check_choice_with(&mut session, &kinds, "DynamicKind", &facts, "mode", &Value::str("from_facts"))
                .is_ok()
        );
        let refused =
            check_choice_with(&mut session, &kinds, "DynamicKind", &facts, "mode", &Value::str("static"))
                .unwrap_err();
        assert_eq!(refused.code, RpcError::REFUSED);
        let options = refused.data.as_ref().and_then(|d| d["options"].as_array()).expect("options");
        assert_eq!(options[0]["value"], "from_facts");

        let static_facts = json!({});
        assert!(
            check_choice_with(
                &mut session,
                &kinds,
                "DynamicKind",
                &static_facts,
                "mode",
                &Value::str("static")
            )
            .is_ok()
        );
        assert!(
            check_choice_with(
                &mut session,
                &kinds,
                "DynamicKind",
                &static_facts,
                "mode",
                &Value::str("from_facts")
            )
            .is_err()
        );
    }

    /// One handler per served method, no handler for anything else, and the
    /// registry's draft flag is `methods::is_draft`'s.
    #[test]
    fn the_registry_holds_every_served_method_and_nothing_else() {
        let names = served();
        for name in &names {
            let builtin = get(name).unwrap_or_else(|| panic!("{name} has no handler"));
            assert_eq!(builtin.draft, methods::is_draft(name), "{name}: the draft flag");
        }
        for name in REGISTRY.keys() {
            assert!(names.contains(name), "{name} has a handler but is in no method table");
        }
        for name in ["", "graph", "graph.nope", "silk.custom", "no.such.method"] {
            assert!(get(name).is_none(), "{name}");
            assert!(!is_draft(name), "{name}");
            assert_eq!(policy(name), "-", "{name}: a method nobody serves waits for nothing");
        }
    }
}

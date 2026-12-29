// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `node.*`: one node's form, its table, its state and its ports' values,
//! and the node descriptions every front end draws.

use super::{Pending, mark_waiting, uid_list};
use crate::*;

pub(crate) fn node_state(c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let uid = p.str("uid")?;
    let mut out = J::Null;
    let flight = &c.flight;
    s.graph(&mut |eng, doc| {
        let id = doc.resolve(eng, &uid)?;
        let state = eng.node(id)?.state();
        let computing = eng.node(id)?.is_computing();
        // A job out, or a run computing elsewhere, is what an
        // agent waiting on this node is waiting for.
        let name =
            if state == NodeState::Normal && computing { NodeState::Computing.name() } else { state.name() };
        let error = match eng.node(id)?.last_error() {
            Some(error) => {
                let mut obj = json!({"message": &error.message, "traceback": &error.traceback});
                if error.upstream {
                    obj["upstream"] = json!(true);
                }
                obj
            }
            None => J::Null,
        };
        out = json!({
            "uid": eng.node(id)?.uid(),
            "state": name,
            "dirty": eng.node(id)?.is_dirty(),
            "computing": computing,
            "detached": eng.node(id)?.is_detached(),
            "inputs_changed": eng.node(id)?.inputs_changed(),
            // Busy now, or failed in the background and waiting
            // for an edit before it runs again.
            "waiting": computing || flight.waits(id),
            "error": error,
        });
        Ok(())
    })?;
    Ok(out)
}

pub(crate) fn node_timing(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let uid = p.str("uid")?;
    let reset = p.bool_or("reset", false)?;
    let mut out = J::Null;
    s.graph(&mut |eng, doc| {
        let id = doc.resolve(eng, &uid)?;
        let t = eng.node(id)?.timing();
        let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
        out = json!({"uid": uid, "runs": t.runs, "last_ms": ms(t.last), "mean_ms": ms(t.mean()),
                     "min_ms": ms(t.min), "total_ms": ms(t.total)});
        if reset {
            eng.node_mut(id)?.reset_timing();
        }
        Ok(())
    })?;
    Ok(out)
}

pub(crate) fn node_form(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let (uid, kind) = (p.opt_str("uid")?, p.opt_str("kind")?);
    let mut values = Map::new();
    let mut enabled = Map::new();
    let mut kind_of = kind.clone();
    let mut dynamic = false;
    let mut pending = Pending::default();
    if let Some(uid) = &uid {
        s.graph(&mut |eng, doc| {
            let id = doc.resolve(eng, uid)?;
            kind_of = Some(eng.node(id)?.class_name().to_string());
            dynamic = eng.node(id)?.is_dynamic();
            for (name, param) in eng.node(id)?.params() {
                values.insert(name.clone(), pending.put(&param.value));
                enabled.insert(name.clone(), json!(param.enabled));
            }
            Ok(())
        })?;
    }
    let Some(kind) = kind_of else {
        return Err(RpcError::params("node.form: give \"uid\" or \"kind\""));
    };
    let decl = s.kinds()?.into_iter().find(|d| d["kind"].as_str() == Some(kind.as_str()));
    let Some(decl) = decl else {
        return Err(RpcError::new(RpcError::DOCUMENT, format!("no declaration of {kind:?} (graph.kinds)")));
    };
    let controls = decl.get("controls").cloned().unwrap_or_else(|| json!([]));
    if uid.is_none() {
        for row in controls.as_array().into_iter().flatten() {
            if let (Some(name), Some(default)) = (row["name"].as_str(), row.get("default")) {
                values.insert(name.to_string(), default.clone());
                enabled.insert(name.to_string(), json!(true));
            }
        }
    }
    let mut controls = controls;
    mark_visible(&mut controls, &values);
    let mut out = json!({"uid": uid, "kind": kind, "controls": controls,
                         "values": values, "enabled": enabled, "dynamic": dynamic});
    pending.resolve(&mut out, s);
    Ok(out)
}

pub(crate) fn node_describe(c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let uid = p.str("uid")?;
    let mut out = J::Null;
    let mut pending = Pending::default();
    // Under the draft, an array table display is read by window
    // (`node.table`); a 1.0 client gets every display whole.
    let mut arrays = Vec::new();
    let drafts = c.drafts;
    let flight = &c.flight;
    s.graph(&mut |eng, doc| {
        let id = doc.resolve(eng, &uid)?;
        out = node_detail(eng, doc, id, &mut pending, drafts.then_some(&mut arrays))?;
        mark_waiting(&mut out, drafts && flight.waits(id));
        Ok(())
    })?;
    std::mem::take(&mut pending).resolve(&mut out, s);
    settle_array_displays(&mut out, arrays, s)?;
    // Under the draft, a dynamic node's current rows: the form
    // its shape has now, not its kind's `dynamic` marker. A
    // shape the host cannot build leaves the declared rows.
    if drafts && out["dynamic"] == json!(true) {
        let kind = out["kind"].as_str().unwrap_or_default().to_string();
        if let Ok(Some(rows)) = s.controls(&kind, &out["facts"]) {
            out["controls"] = J::Array(rows);
        }
    }
    Ok(out)
}

pub(crate) fn node_table(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let uid = p.str("uid")?;
    let name = p.str("name")?;
    let count = |key: &str| -> Result<Option<usize>, RpcError> {
        match p.int(key)? {
            Some(n) if n < 0 => Err(RpcError::params(format!("node.table: \"{key}\" must be ≥ 0"))),
            n => Ok(n.map(|n| n as usize)),
        }
    };
    let (row, rows, col, cols) = (count("row")?, count("rows")?, count("column")?, count("columns")?);
    let mut shown: Option<Value> = None;
    let mut kind = String::new();
    s.graph(&mut |eng, doc| {
        let id = doc.resolve(eng, &uid)?;
        kind = eng.node(id)?.class_name().to_string();
        shown = eng.node(id)?.displays().get(&name).cloned();
        Ok(())
    })?;
    let Some(shown) = shown else {
        return Err(RpcError::params(format!("node.table: {uid} has no display {name:?}")));
    };
    let declared =
        declared_tables(s, &kind)?.into_iter().find(|(t, _)| *t == name).map(|(_, c)| c).unwrap_or_default();
    let (row, col) = (row.unwrap_or(0), col.unwrap_or(0));
    if let Some(t) = table::native_table(&shown) {
        return Ok(table::table_window(t, row, rows, col, cols));
    }
    let native = table::with_native_rows(&shown);
    Ok(match table::table_array(native.as_ref().unwrap_or(&shown)) {
        Some((a, given)) => table::array_window(a, &given, &declared, row, rows, col, cols),
        None => table::rows_window(&s.value_json(&shown), &declared, row, rows, col, cols),
    })
}

pub(crate) fn node_add(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let kind = p.str("kind")?;
    let pos = p.pair("pos")?.unwrap_or_default();
    let title = p.opt_str("title")?;
    let params: Vec<(String, Value)> = match p.get("params") {
        None => Vec::new(),
        Some(J::Object(m)) => m.iter().map(|(k, v)| (k.clone(), Value::from_json(v))).collect(),
        Some(other) => {
            return Err(RpcError::params(format!("node.add: \"params\" must be an object, got {other}")));
        }
    };
    let mut snap: Option<NodeSnapshot> = None;
    s.graph(&mut |_eng, doc| {
        snap = Some(doc.new_node(&kind, pos)?);
        Ok(())
    })?;
    let mut snap = snap.expect("made");
    if let Some(title) = title {
        snap.title = title;
    }
    let facts = snap.facts.to_json().unwrap_or(J::Null);
    for (name, value) in &params {
        super::check_choice(s, &snap.class_name, &facts, name, value)?;
    }
    let (uid, label) = (snap.uid.clone(), format!("Add {}", snap.title));
    let mut ops = vec![Op::AddNode(Box::new(snap))];
    ops.extend(params.into_iter().map(|(name, value)| Op::SetParam { uid: uid.clone(), name, value }));
    s.edit(&label, Kind::Structure, ops)?;
    Ok(json!({"uid": uid}))
}

pub(crate) fn node_remove(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let uids = uid_list(&p)?;
    let mut ops = Vec::new();
    s.graph(&mut |eng, doc| {
        for uid in &uids {
            doc.resolve(eng, uid)?;
            if let Some(group) = doc.group_of(uid) {
                let op_uid = group.uid.clone();
                if !ops.iter().any(|o| matches!(o, Op::RemoveGroup { uid } if *uid == op_uid)) {
                    ops.push(Op::RemoveGroup { uid: op_uid });
                }
            }
        }
        Ok(())
    })?;
    ops.extend(uids.iter().map(|u| Op::RemoveNode { uid: u.clone() }));
    let label =
        if uids.len() == 1 { "Remove node".to_string() } else { format!("Remove {} nodes", uids.len()) };
    s.edit(&label, Kind::Structure, ops)?;
    Ok(json!({"removed": uids}))
}

pub(crate) fn node_rename(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let (uid, title) = (p.str("uid")?, p.str("title")?);
    s.edit("Rename node", Kind::Ui, vec![Op::SetTitle { uid, title }])?;
    Ok(json!({}))
}

pub(crate) fn node_set_state(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let uid = p.str("uid")?;
    let state = p.state("state")?.ok_or_else(|| RpcError::params("node.set_state: \"state\" is missing"))?;
    if matches!(state, NodeState::Computing | NodeState::Error) {
        return Err(RpcError::params("node.set_state: COMPUTING and ERROR are the engine's, not an edit"));
    }
    s.edit("Change node state", Kind::Structure, vec![Op::SetState { uid, state }])?;
    Ok(json!({}))
}

pub(crate) fn node_move(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let moves = match p.get("moves") {
        Some(J::Object(m)) => m.clone(),
        _ => return Err(RpcError::params("node.move: \"moves\" must be {uid: [x, y]}")),
    };
    let mut ops = Vec::new();
    s.graph(&mut |eng, doc| {
        for (uid, pos) in &moves {
            doc.resolve(eng, uid)?;
            let pos = match pos.as_array().map(Vec::as_slice) {
                Some([x, y]) if x.is_number() && y.is_number() => {
                    (x.as_f64().unwrap_or(0.0), y.as_f64().unwrap_or(0.0))
                }
                _ => return Err(RpcError::params(format!("node.move: {uid}: [x, y], got {pos}"))),
            };
            let meta = doc.meta(uid);
            ops.push(Op::SetMeta { uid: uid.clone(), meta: weave_core::document::NodeMeta { pos, ..meta } });
        }
        Ok(())
    })?;
    s.edit("Move nodes", Kind::Ui, ops)?;
    Ok(json!({}))
}

pub(crate) fn node_resize_or_minimize(
    _c: &mut Control,
    s: &mut dyn Session,
    p: Fields<'_>,
) -> Result<J, RpcError> {
    let uid = p.str("uid")?;
    let size = p.pair("size")?;
    let minimized = p.get("minimized").and_then(J::as_bool);
    if p.what == "node.resize" && size.is_none() {
        return Err(RpcError::params("node.resize: \"size\" is missing"));
    }
    let mut meta = None;
    s.graph(&mut |eng, doc| {
        doc.resolve(eng, &uid)?;
        let mut m = doc.meta(&uid);
        if let Some(size) = size {
            m.size = Some(size);
        }
        if let Some(min) = minimized {
            m.minimized = min;
        }
        meta = Some(m);
        Ok(())
    })?;
    let label = if p.what == "node.resize" { "Resize node" } else { "Toggle minimize" };
    s.edit(label, Kind::Ui, vec![Op::SetMeta { uid, meta: meta.expect("read") }])?;
    Ok(json!({}))
}

pub(crate) fn node_collapse_ports(
    _c: &mut Control,
    s: &mut dyn Session,
    p: Fields<'_>,
) -> Result<J, RpcError> {
    let uid = p.str("uid")?;
    let collapsed = p
        .get("collapsed")
        .and_then(J::as_bool)
        .ok_or_else(|| RpcError::params("node.collapse_ports: \"collapsed\" is missing"))?;
    let minimized = p.get("minimized").and_then(J::as_bool);
    let mut meta = None;
    s.graph(&mut |eng, doc| {
        doc.resolve(eng, &uid)?;
        let mut m = doc.meta(&uid);
        m.ports_collapsed = collapsed;
        if let Some(min) = minimized {
            m.minimized = min;
        }
        meta = Some(m);
        Ok(())
    })?;
    // Qt's `CollapsePortsCommand`, or its "Expand node" macro.
    let label = match (minimized, collapsed) {
        (Some(false), _) => "Expand node",
        (Some(true), _) => "Toggle minimize",
        (None, true) => "Collapse ports",
        (None, false) => "Expand ports",
    };
    s.edit(label, Kind::Ui, vec![Op::SetMeta { uid, meta: meta.expect("read") }])?;
    Ok(json!({}))
}

pub(crate) fn node_color(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let uid = p.str("uid")?;
    let color = p.int("color")?;
    s.edit("Header colour", Kind::Ui, vec![Op::SetColor { uid, color }])?;
    Ok(json!({}))
}

pub(crate) fn node_press(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let (uid, action) = (p.str("uid")?, p.str("action")?);
    let recorded = s.press(&uid, &action)?;
    Ok(json!({"recorded": recorded}))
}

pub(crate) fn node_request_or_cached(
    _c: &mut Control,
    s: &mut dyn Session,
    p: Fields<'_>,
) -> Result<J, RpcError> {
    let (uid, port) = (p.str("uid")?, p.str("port")?);
    let value = s.request(&uid, &port, p.what == "node.request")?;
    let mut status = J::Null;
    s.graph(&mut |eng, doc| {
        let id = doc.resolve(eng, &uid)?;
        let error = eng.node(id)?.last_error().map(|e| e.message.clone());
        status =
            json!({"state": eng.node(id)?.state().name(), "dirty": eng.node(id)?.is_dirty(), "error": error});
        Ok(())
    })?;
    let mut out = status;
    out["value"] = s.value_json(&value);
    Ok(out)
}

pub(crate) fn node_trigger(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let uid = p.str("uid")?;
    s.graph(&mut |eng, doc| {
        let id = doc.resolve(eng, &uid)?;
        eng.trigger(id)?;
        Ok(())
    })?;
    Ok(json!({}))
}
fn pair_json(p: (f64, f64)) -> J {
    json!([p.0, p.1])
}

/// Mark each named row of a `node.form` with `"visible"`, by the `show_when`
/// rule as Qt's `WidgetCore._apply_visibility_rules` applies it: a row with
/// a rule is shown only while its trigger holds one of the row's values.
/// The trigger's value is the node's current one, else the trigger row's
/// default; a row whose trigger has neither stays shown.
fn mark_visible(controls: &mut J, values: &Map<String, J>) {
    let Some(rows) = controls.as_array_mut() else { return };
    let defaults: BTreeMap<String, J> = rows
        .iter()
        .filter_map(|r| Some((r.get("name")?.as_str()?.to_string(), r.get("default")?.clone())))
        .collect();
    for row in rows.iter_mut() {
        if row.get("name").and_then(J::as_str).is_none() {
            continue;
        }
        let mut visible = true;
        if let (Some(trigger), Some(vals)) =
            (row["show_when"]["control"].as_str(), row["show_when"]["values"].as_array())
            && let Some(current) = values.get(trigger).or_else(|| defaults.get(trigger))
        {
            visible = vals.contains(current);
        }
        row["visible"] = json!(visible);
    }
}

pub(crate) fn node_summary(eng: &Engine, doc: &Document, id: NodeId) -> Result<J, RpcError> {
    let uid = eng.node(id)?.uid().to_string();
    let meta = doc.meta(&uid);
    let node = eng.node(id)?;
    let inputs: Vec<J> = node
        .inputs()
        .into_iter()
        .map(|(name, datatype)| {
            let type_label =
                node.port_type(&name, false).map_or(datatype.as_str(), |ty| eng.types.display_name(ty));
            let connected = node.source_of(&name).is_some();
            json!({"name": name, "datatype": datatype, "type_label": type_label, "connected": connected})
        })
        .collect();
    let outputs: Vec<J> = node
        .outputs()
        .into_iter()
        .map(|(name, datatype)| {
            let type_label =
                node.port_type(&name, true).map_or(datatype.as_str(), |ty| eng.types.display_name(ty));
            let connected = !node.targets_of(&name).is_empty();
            json!({"name": name, "datatype": datatype, "type_label": type_label, "connected": connected})
        })
        .collect();
    Ok(json!({
        "uid": uid,
        "kind": eng.node(id)?.class_name(),
        "title": eng.node(id)?.title(),
        // A job out (`graph.start`) shows as computing, as a Qt worker does;
        // so does a run computing elsewhere (`KernelOutput::Detached`).
        "state": match eng.node(id)?.state() {
            NodeState::Normal if eng.node(id)?.is_computing() => NodeState::Computing.name(),
            state => state.name(),
        },
        // Computing elsewhere, so no compute thread is held; and *inputs
        // changed* when an edit came in while it runs (the node offers
        // *stop and re-run*, the run is not cancelled).
        "detached": eng.node(id)?.is_detached(),
        "inputs_changed": eng.node(id)?.inputs_changed(),
        "dirty": eng.node(id)?.is_dirty(),
        "pos": pair_json(meta.pos),
        "size": meta.size.map(pair_json),
        "minimized": meta.minimized,
        "ports_collapsed": meta.ports_collapsed,
        "color": meta.color,
        "inputs": inputs,
        "outputs": outputs,
        "group": doc.group_of(&uid).map(|g| g.uid.clone()),
    }))
}

/// The table displays of *kind*'s declaration, with their declared column
/// names (`format: "table"` display rows).
fn declared_tables(s: &mut dyn Session, kind: &str) -> Result<Vec<(String, Vec<String>)>, RpcError> {
    let Some(decl) = s.kinds()?.into_iter().find(|d| d["kind"].as_str() == Some(kind)) else {
        return Ok(Vec::new());
    };
    let rows = decl.get("controls").and_then(J::as_array).cloned().unwrap_or_default();
    Ok(rows
        .iter()
        .filter(|r| r["kind"] == "display" && r["format"] == "table")
        .filter_map(|r| {
            let names =
                r["columns"].as_array().map(|c| c.iter().map(table::json_text).collect()).unwrap_or_default();
            Some((r["name"].as_str()?.to_string(), names))
        })
        .collect())
}

/// `node.describe`'s displays once the graph is released: a display
/// holding an array (set aside in *arrays*) is described by its size only
/// when it is a table display; any other gets its value. A host object set
/// aside there is read now: a NumPy array in a table display is described
/// by its size too.
fn settle_array_displays(
    out: &mut J,
    arrays: Vec<(String, Value)>,
    s: &mut dyn Session,
) -> Result<(), RpcError> {
    if arrays.is_empty() {
        return Ok(());
    }
    let kind = out["kind"].as_str().unwrap_or_default().to_string();
    let tables = declared_tables(s, &kind)?;
    for (name, value) in arrays {
        let shown = if tables.iter().any(|(t, _)| *t == name) {
            let native = table::with_native_rows(&value);
            match table::table_array(native.as_ref().unwrap_or(&value)) {
                Some((a, columns)) => table::summary(a, &columns),
                None => s.value_json(&value),
            }
        } else {
            s.value_json(&value)
        };
        out["displays"][name.as_str()] = shown;
    }
    Ok(())
}

/// One node in full. With *arrays* (a client that may read `node.table`),
/// a display holding an array is described by its size and set aside
/// there, not sent whole.
fn node_detail(
    eng: &Engine,
    doc: &Document,
    id: NodeId,
    pending: &mut Pending,
    mut arrays: Option<&mut Vec<(String, Value)>>,
) -> Result<J, RpcError> {
    let mut out = node_summary(eng, doc, id)?;
    let uid = eng.node(id)?.uid();
    for input in out["inputs"].as_array_mut().into_iter().flatten() {
        let name = input["name"].as_str().unwrap_or("").to_string();
        input["source"] = match eng.node(id).ok().and_then(|n| n.source_of(&name)) {
            Some((src, port)) => json!([eng.node(src)?.uid(), port]),
            None => J::Null,
        };
    }
    for output in out["outputs"].as_array_mut().into_iter().flatten() {
        let name = output["name"].as_str().unwrap_or("").to_string();
        let targets: Vec<J> = eng
            .node(id)?
            .targets_of(&name)
            .into_iter()
            .filter_map(|(dst, port)| Some(json!([eng.node(dst).map(|n| n.uid()).ok()?, port])))
            .collect();
        output["targets"] = J::Array(targets);
    }
    let params: Vec<J> = eng
        .node(id)?
        .params()
        .iter()
        .map(|(name, p)| {
            let mut row = json!({"name": name, "role": p.role.name(), "value": pending.put(&p.value),
                   "default": pending.put(&p.default), "enabled": p.enabled,
                   "persisted": p.persist, "backs_input": p.role.backs_input()});
            // A path control with a history: its recent paths, newest first.
            if p.history > 0 {
                row["recent"] = json!(p.recent);
            }
            row
        })
        .collect();
    let mut displays = Map::new();
    for (k, v) in eng.node(id)?.displays() {
        let shown = match (arrays.as_deref_mut(), table::table_array(v)) {
            // A native table (a DataFrame): by its size, read here.
            (Some(_), None) if table::native_table(v).is_some() => {
                table::table_summary(table::native_table(v).expect("checked"))
            }
            (Some(set_aside), Some((a, columns))) => {
                set_aside.push((k.clone(), v.clone()));
                table::summary(a, &columns)
            }
            // A host object that may be a NumPy array: read once the graph
            // is released (`settle_array_displays`).
            (Some(set_aside), None) if table::may_hold_host_array(v) => {
                set_aside.push((k.clone(), v.clone()));
                J::Null
            }
            _ => pending.put(v),
        };
        displays.insert(k.clone(), shown);
    }
    let error = eng.node(id)?.last_error().map(|e| {
        let mut obj = json!({"message": e.message, "traceback": e.traceback});
        if e.upstream {
            obj["upstream"] = json!(true);
        }
        obj
    });
    out["params"] = J::Array(params);
    out["displays"] = J::Object(displays);
    out["error"] = error.unwrap_or(J::Null);
    out["manual"] = json!(eng.node(id)?.is_manual());
    out["dynamic"] = json!(eng.node(id)?.is_dynamic());
    out["facts"] = eng.node(id)?.facts().to_json().unwrap_or(J::Null);
    out["progress"] = json!(eng.node(id)?.progress());
    out["busy"] = json!(eng.node(id)?.activity());
    out["actions"] = json!(eng.node(id)?.actions());
    let _ = uid;
    Ok(out)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_when_rows_follow_their_trigger_as_qt_does() {
        let form = |op: Option<&str>| {
            let mut rows = json!([
                {"name": "op", "kind": "choice", "default": "scale"},
                {"name": "slider", "show_when": {"control": "op", "values": ["scale"]}},
                {"name": "offset", "show_when": {"control": "op", "values": ["add", "sub"]}},
                {"name": "free"},
                {"name": "orphan", "show_when": {"control": "missing", "values": [1]}},
                {"kind": "separator"},
            ]);
            let mut values = Map::new();
            if let Some(op) = op {
                values.insert("op".into(), json!(op));
            }
            mark_visible(&mut rows, &values);
            rows
        };
        let shown = |rows: &J, name: &str| {
            rows.as_array().unwrap().iter().find(|r| r["name"] == name).unwrap()["visible"].as_bool().unwrap()
        };
        let scale = form(Some("scale"));
        assert!(shown(&scale, "slider") && !shown(&scale, "offset"));
        let add = form(Some("add"));
        assert!(!shown(&add, "slider") && shown(&add, "offset"));
        // A value no rule names still hides every row whose list lacks it.
        let other = form(Some("mul"));
        assert!(!shown(&other, "slider") && !shown(&other, "offset"));
        // No value yet: the trigger's default decides.
        let fresh = form(None);
        assert!(shown(&fresh, "slider") && !shown(&fresh, "offset"));
        // Rows without a rule, or whose trigger is unknown, stay shown;
        // layout rows get no flag.
        assert!(shown(&other, "free") && shown(&other, "orphan") && shown(&other, "op"));
        assert!(other[5].get("visible").is_none());
    }
}

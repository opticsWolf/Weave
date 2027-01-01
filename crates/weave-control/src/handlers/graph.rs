// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The graph itself: `graph.*`, `ops.*`, `wire.*`, `param.*`, `port.*`,
//! `group.*`, `types.*` and `document.*` -- the document read, edited and
//! evaluated as one graph, and the op schema it is edited through.

use super::kind;
use super::node::node_summary;
use super::{Pending, history_state_json, mark_waiting, uid_list, uid_list_key};
use crate::*;

pub(crate) fn graph_start(c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let run = match p.get("run") {
        None | Some(J::Null) => Vec::new(),
        Some(_) => uid_list_key(&p, "run")?,
    };
    let press = match p.get("press") {
        None | Some(J::Null) => None,
        Some(press) => {
            let word = |key: &str| {
                press[key].as_str().map(str::to_string).ok_or_else(|| {
                    RpcError::new(
                        RpcError::INVALID_PARAMS,
                        format!("graph.start: press needs a string {key:?}"),
                    )
                })
            };
            Some((word("uid")?, word("action")?))
        }
    };
    if !s.runs_jobs() {
        if let Some((uid, action)) = &press {
            s.press(uid, action)?;
        }
        // A canvas evaluates by itself; what was asked to run
        // runs now, as node.trigger does.
        s.graph(&mut |eng, doc| {
            for uid in &run {
                let id = doc.resolve(eng, uid)?;
                eng.trigger(id)?;
            }
            Ok(())
        })?;
        return Ok(json!({"started": [], "finished": [], "running": [], "host": true}));
    }
    let mut asked = Vec::new();
    if let Some((uid, action)) = &press {
        // An edit, as node.press is: what failed may run again.
        c.flight.edited();
        s.graph(&mut |eng, _| {
            eng.defer_runs(true);
            Ok(())
        })?;
        let pressed = s.press(uid, action);
        s.graph(&mut |eng, _| {
            asked = eng.defer_runs(false);
            Ok(())
        })?;
        pressed?;
    }
    let mut step = flight::Step::default();
    let flight = &mut c.flight;
    s.graph(&mut |eng, doc| {
        for id in asked.drain(..) {
            flight.run(eng, id);
        }
        let ids = run.iter().map(|u| doc.resolve(eng, u)).collect::<Result<Vec<_>, _>>()?;
        for id in ids {
            flight.run(eng, id);
        }
        step = flight.step(eng);
        Ok(())
    })?;
    c.log_live_updates(s, &step.live);
    for uid in &step.started {
        c.log_event(json!({"kind": "computing", "uid": uid}));
    }
    Ok(flight::report(&step, &c.flight))
}

pub(crate) fn document_reconcile(
    _c: &mut Control,
    s: &mut dyn Session,
    _p: Fields<'_>,
) -> Result<J, RpcError> {
    s.reconcile()
}

pub(crate) fn types_connects(_c: &mut Control, s: &mut dyn Session, _p: Fields<'_>) -> Result<J, RpcError> {
    let mut out = J::Null;
    s.graph(&mut |eng, _doc| {
        let ids = eng.types.ids();
        let name = |id| eng.types.name(id).to_lowercase();
        let names: Vec<String> = ids.iter().map(|&i| name(i)).collect();
        let connects: Map<String, J> = ids
            .iter()
            .map(|&a| {
                let to: Vec<String> =
                    ids.iter().filter(|&&b| eng.types.can_connect(a, b)).map(|&b| name(b)).collect();
                (name(a), json!(to))
            })
            .collect();
        out = json!({"types": names, "connects": connects, "generic": name(0)});
        Ok(())
    })?;
    Ok(out)
}

pub(crate) fn graph_describe(c: &mut Control, s: &mut dyn Session, _p: Fields<'_>) -> Result<J, RpcError> {
    let mut out = J::Null;
    let (flight, drafts) = (&c.flight, c.drafts);
    s.graph(&mut |eng, doc| {
        let nodes = eng
            .graph()
            .node_ids()
            .into_iter()
            .map(|id| {
                let mut n = node_summary(eng, doc, id)?;
                mark_waiting(&mut n, drafts && flight.waits(id));
                Ok(n)
            })
            .collect::<Result<Vec<_>, RpcError>>()?;
        let wires: Vec<J> = eng
            .graph()
            .connections()
            .into_iter()
            .filter_map(|(s, o, d, i)| {
                Some(json!([eng.node(s).map(|n| n.uid()).ok()?, o, eng.node(d).map(|n| n.uid()).ok()?, i]))
            })
            .collect();
        let groups: Vec<J> = doc.groups().map(|g| g.spec.clone()).collect();
        out = json!({"nodes": nodes, "wires": wires, "groups": groups, "history": history_state_json(doc)});
        Ok(())
    })?;
    Ok(out)
}

pub(crate) fn graph_kinds(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let query = p.opt_str("query")?.unwrap_or_default();
    let class = p.opt_str("class")?;
    let detail = p.opt_str("detail")?.unwrap_or_else(|| "index".into());
    if detail != "index" && detail != "full" {
        return Err(RpcError::params(format!(
            "graph.kinds: \"detail\" must be \"index\" or \"full\", got {detail:?}"
        )));
    }
    let limit = p.int("limit")?;
    let offset = p.int("offset")?;
    if limit.is_some_and(|n| n < 0) {
        return Err(RpcError::params("graph.kinds: \"limit\" must be ≥ 0"));
    }
    if offset.is_some_and(|n| n < 0) {
        return Err(RpcError::params("graph.kinds: \"offset\" must be ≥ 0"));
    }
    let mut kinds = s.kinds()?;
    if let Some(v) = p.get("only")
        && !v.is_null()
    {
        let only = v.as_array().ok_or_else(|| RpcError::params("graph.kinds: \"only\" must be a list"))?;
        let only: Vec<&str> = only
            .iter()
            .map(|item| {
                item.as_str()
                    .ok_or_else(|| RpcError::params("graph.kinds: \"only\" must be a list of strings"))
            })
            .collect::<Result<_, _>>()?;
        kinds.retain(|d| d["kind"].as_str().is_some_and(|k| only.contains(&k)));
    }
    if let Some(class) = class.filter(|c| !c.trim().is_empty()) {
        let class = class.trim();
        kinds.retain(|d| d["meta"]["class"].as_str().is_some_and(|c| c.eq_ignore_ascii_case(class)));
    }
    if !query.trim().is_empty() {
        kinds.retain(|d| kind::query_matches(d, &query));
    }
    let total = kinds.len();
    let offset = offset.unwrap_or(0) as usize;
    let limit = limit.map(|n| n as usize).unwrap_or(usize::MAX);
    let mut page: Vec<J> = kinds.into_iter().skip(offset).take(limit).collect();
    if detail == "full" {
        // The GUI palette's declarations: everything but the examples.
        for d in &mut page {
            if let Some(obj) = d.as_object_mut() {
                obj.remove("examples");
            }
        }
        return Ok(json!({"kinds": page, "total": total}));
    }
    let mut rows = Vec::with_capacity(page.len());
    for d in &page {
        let kind = d["kind"].as_str().unwrap_or("").to_string();
        let availability = s.kind_availability(&kind)?;
        rows.push(kind::index_row(d, &availability));
    }
    Ok(json!({"kinds": rows, "total": total}))
}

pub(crate) fn graph_apply(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    // `origin` says which agent drove the step (`"silk:run-1"`),
    // so the undo menu reads "Undo Agent: place node" and a
    // person tells its edits from their own (D79, §17.3).
    let given = p.opt_str("label")?;
    let origin = p.opt_str("origin")?.filter(|o| !o.trim().is_empty());
    let agent = origin.as_deref().is_some_and(|o| o.starts_with("silk:"));
    let blank = given.as_deref().is_none_or(|l| l.trim().is_empty());
    let label = if agent {
        match &given {
            Some(label) if label.starts_with("Agent:") => label.clone(),
            Some(label) if !blank => format!("Agent: {label}"),
            _ => "Agent: edit".to_string(),
        }
    } else {
        given.unwrap_or_else(|| "Edit graph".into())
    };
    let ops = match p.get("ops") {
        Some(J::Array(items)) => items.iter().map(op_from_json).collect::<Result<Vec<_>, _>>()?,
        _ => return Err(RpcError::params("graph.apply: \"ops\" must be a list of ops")),
    };
    if ops.is_empty() {
        return Err(RpcError::params("graph.apply: no ops"));
    }
    // Choice values are refused before any op applies, with the allowed
    // `{value, label}` rows. Both nodes added earlier in the same batch and
    // existing nodes track their facts across the batch as SetParam ops
    // change structure keys (composing chained multi-key edits).
    struct TargetFacts {
        uid: String,
        kind: String,
        facts: J,
        snapshot: Option<weave_core::document::NodeSnapshot>,
        overrides: Vec<(String, Value)>,
    }
    let kinds = s.kinds()?;
    let mut targets: Vec<TargetFacts> = Vec::new();
    let update_facts = |s: &mut dyn Session,
                        targets: &mut Vec<TargetFacts>,
                        uid: &str,
                        name: &str,
                        value: &Value|
     -> Result<(), RpcError> {
        let Some(index) = targets.iter().position(|target| target.uid == uid) else { return Ok(()) };
        targets[index].overrides.push((name.to_string(), value.clone()));
        let snapshot = targets[index].snapshot.clone();
        let overrides = targets[index].overrides.clone();
        let mut next_facts = None;
        s.graph(&mut |eng, doc| {
            let computed = match &snapshot {
                Some(snap) => doc.facts_after_snapshot_params(snap, &overrides),
                None => doc.resolve(eng, uid).ok().and_then(|id| eng.facts_after_params(id, &overrides)),
            };
            if let Some(facts) = computed {
                next_facts = facts.to_json();
            }
            Ok(())
        })?;
        if let Some(facts) = next_facts {
            targets[index].facts = facts;
        }
        Ok(())
    };
    for op in &ops {
        match op {
            Op::AddNode(snap) => {
                let facts = snap.facts.to_json().unwrap_or(J::Null);
                for (name, value) in &snap.params {
                    super::check_choice_with(s, &kinds, &snap.class_name, &facts, name, value)?;
                }
                targets.push(TargetFacts {
                    uid: snap.uid.clone(),
                    kind: snap.class_name.clone(),
                    facts,
                    snapshot: Some((**snap).clone()),
                    overrides: Vec::new(),
                });
            }
            Op::SetParam { uid, name, value } => {
                if let Some(index) = targets.iter().position(|target| target.uid == *uid) {
                    let (kind, facts) = (targets[index].kind.clone(), targets[index].facts.clone());
                    super::check_choice_with(s, &kinds, &kind, &facts, name, value)?;
                    update_facts(s, &mut targets, uid, name, value)?;
                } else {
                    let mut target = None;
                    s.graph(&mut |eng, doc| {
                        let id = doc.resolve(eng, uid)?;
                        let kind = eng.node(id)?.class_name().to_string();
                        let facts = eng.node(id)?.facts().to_json().unwrap_or(J::Null);
                        target = Some((kind, facts));
                        Ok(())
                    })?;
                    let Some((kind, facts)) = target else { continue };
                    super::check_choice_with(s, &kinds, &kind, &facts, name, value)?;
                    targets.push(TargetFacts {
                        uid: uid.clone(),
                        kind,
                        facts,
                        snapshot: None,
                        overrides: Vec::new(),
                    });
                    update_facts(s, &mut targets, uid, name, value)?;
                }
            }
            _ => {}
        }
    }
    let created: Vec<String> = ops
        .iter()
        .filter_map(|op| match op {
            Op::AddNode(snap) => Some(snap.uid.clone()),
            _ => None,
        })
        .collect();
    let kind = if ops.iter().all(|op| {
        matches!(
            op,
            Op::SetMeta { .. }
                | Op::SetColor { .. }
                | Op::SetTitle { .. }
                | Op::AddGroup(_)
                | Op::RemoveGroup { .. }
        )
    }) {
        Kind::Ui
    } else {
        Kind::Structure
    };
    let applied = ops.len();
    s.edit(&label, kind, ops)?;
    let mut out = json!({"applied": applied, "created": created});
    if let Some(origin) = &origin {
        out["origin"] = json!(origin);
    }
    Ok(out)
}

pub(crate) fn wire_connect(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let (src, output, dst, input) = (p.str("src")?, p.str("output")?, p.str("dst")?, p.str("input")?);
    let check = p.bool_or("check_types", true)?;
    let replace = p.bool_or("replace", true)?;
    s.graph(&mut |eng, doc| {
        let (sid, did) = (doc.resolve(eng, &src)?, doc.resolve(eng, &dst)?);
        let out_ty = eng.node(sid)?.outputs().into_iter().find(|(n, _)| *n == output).map(|(_, t)| t);
        let in_ty = eng.node(did)?.inputs().into_iter().find(|(n, _)| *n == input).map(|(_, t)| t);
        let out_ty =
            out_ty.ok_or_else(|| EngineError::NoPort { node: sid, port: output.clone(), kind: "output" })?;
        let in_ty =
            in_ty.ok_or_else(|| EngineError::NoPort { node: did, port: input.clone(), kind: "input" })?;
        if check {
            let (a, b) = (eng.types.resolve(&out_ty), eng.types.resolve(&in_ty));
            if !eng.types.can_connect(a, b) {
                return Err(RpcError::engine(EngineError::TypeMismatch {
                    source_type: eng.types.display_name(a).into(),
                    target_type: eng.types.display_name(b).into(),
                }));
            }
        }
        if !replace && eng.node(did).ok().and_then(|n| n.source_of(&input)).is_some() {
            return Err(RpcError::new(RpcError::REFUSED, format!("{dst}.{input} is already connected")));
        }
        Ok(())
    })?;
    s.edit(
        "Connect",
        Kind::Structure,
        vec![Op::Connect {
            src: src.clone(),
            output: output.clone(),
            dst: dst.clone(),
            input: input.clone(),
        }],
    )?;
    Ok(json!({"wire": [src, output, dst, input]}))
}

pub(crate) fn wire_disconnect(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let (dst, input) = (p.str("dst")?, p.str("input")?);
    let mut source = J::Null;
    s.graph(&mut |eng, doc| {
        let did = doc.resolve(eng, &dst)?;
        if !eng.node(did)?.inputs().iter().any(|(n, _)| *n == input) {
            return Err(RpcError::engine(EngineError::NoPort {
                node: did,
                port: input.clone(),
                kind: "input",
            }));
        }
        if let Some((src, port)) = eng.node(did).ok().and_then(|n| n.source_of(&input)) {
            source = json!([eng.node(src)?.uid(), port]);
        }
        Ok(())
    })?;
    if source.is_null() {
        return Ok(json!({"removed": J::Null}));
    }
    s.edit("Disconnect", Kind::Structure, vec![Op::Disconnect { dst: dst.clone(), input: input.clone() }])?;
    Ok(json!({"removed": [source[0], source[1], dst, input]}))
}

pub(crate) fn param_set(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let coalesce = match p.opt_str("coalesce")?.as_deref() {
        None | Some("window") => Coalesce::Window,
        Some("run") => Coalesce::Run,
        Some("run_break") => Coalesce::RunBreak,
        Some(other) => return Err(RpcError::params(format!("param.set: unknown coalesce {other:?}"))),
    };
    set_param(s, &p, coalesce)
}

/// `param.drag`: a `param.set` that belongs to a gesture.
pub(crate) fn param_drag(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let gesture = p
        .int("gesture")?
        .and_then(|g| u64::try_from(g).ok())
        .ok_or_else(|| RpcError::params("param.drag: \"gesture\" must be a number from 0".to_string()))?;
    let mut out = set_param(s, &p, Coalesce::Gesture(gesture))?;
    if p.bool_or("cancel", false)? {
        let mut dropped = false;
        s.graph(&mut |_, doc| {
            // The step above is part of the gesture's entry once it is closed.
            crate::close_step(doc);
            dropped = doc.history_mut().drop_gesture(gesture);
            Ok(())
        })?;
        out["dropped"] = json!(dropped);
    }
    Ok(out)
}

/// Set one control's value as an edit that folds the way *coalesce* says.
fn set_param(s: &mut dyn Session, p: &Fields<'_>, coalesce: Coalesce) -> Result<J, RpcError> {
    let (uid, name) = (p.str("uid")?, p.str("name")?);
    let value = p.value("value")?;
    let mut same = false;
    let mut kind_name = String::new();
    let mut facts = J::Null;
    s.graph(&mut |eng, doc| {
        let id = doc.resolve(eng, &uid)?;
        let param = eng
            .node(id)?
            .params()
            .get(&name)
            .cloned()
            .ok_or_else(|| EngineError::NoParam(id, name.clone()))?;
        if matches!(param.role, Role::Display | Role::Output | Role::Action) {
            return Err(RpcError::new(
                RpcError::REFUSED,
                format!("{name:?} is a {} control, not a value", param.role.name().to_lowercase()),
            ));
        }
        if !param.enabled {
            return Err(RpcError::engine(EngineError::Disabled(id, name.clone())));
        }
        kind_name = eng.node(id)?.class_name().to_string();
        facts = eng.node(id)?.facts().to_json().unwrap_or(J::Null);
        same = std::mem::discriminant(&param.value) == std::mem::discriminant(&value) && param.value == value;
        Ok(())
    })?;
    super::check_choice(s, &kind_name, &facts, &name, &value)?;
    if !same {
        let kind = Kind::Value { node: uid.clone(), name: name.clone(), coalesce };
        s.edit(
            &format!("Change '{name}'"),
            kind,
            vec![Op::SetParam { uid: uid.clone(), name: name.clone(), value }],
        )?;
    }
    // What the node holds now (a reshape or the node may have
    // normalised it).
    let mut now_value = Value::None;
    s.graph(&mut |eng, doc| {
        let id = doc.resolve(eng, &uid)?;
        now_value = eng.node(id).and_then(|n| n.param(&name))?;
        Ok(())
    })?;
    Ok(json!({"value": s.value_json(&now_value), "changed": !same}))
}

pub(crate) fn param_remember(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let (uid, name) = (p.str("uid")?, p.str("name")?);
    let path = p.opt_str("path")?;
    let mut recent = Vec::new();
    s.graph(&mut |eng, doc| {
        let id = doc.resolve(eng, &uid)?;
        let param =
            eng.node(id)?.params().get(&name).ok_or_else(|| EngineError::NoParam(id, name.clone()))?;
        if param.history == 0 {
            return Err(RpcError::new(
                RpcError::REFUSED,
                format!("{name:?} keeps no history (Path(history=N))"),
            ));
        }
        let picked = match (&path, &param.value) {
            (Some(p), _) => p.clone(),
            (None, Value::Str(v)) => v.to_string(),
            (None, _) => String::new(),
        };
        eng.node_mut(id)?.remember(&name, &picked)?;
        recent = eng.node(id)?.params()[name.as_str()].recent.clone();
        Ok(())
    })?;
    Ok(json!({"recent": recent}))
}

pub(crate) fn port_add_or_remove(
    _c: &mut Control,
    s: &mut dyn Session,
    p: Fields<'_>,
) -> Result<J, RpcError> {
    let (uid, name) = (p.str("uid")?, p.str("name")?);
    let output = p.bool_or("output", false)?;
    let description = p.opt_str("description")?.unwrap_or_default();
    let op = if p.what == "port.add" {
        let datatype = p.opt_str("datatype")?.unwrap_or_else(|| "any".into());
        Op::AddPort { uid, name, datatype, output, description }
    } else {
        Op::RemovePort { uid, name, output, description }
    };
    let label = if p.what == "port.add" { "Add port" } else { "Remove port" };
    s.edit(label, Kind::Structure, vec![op])?;
    Ok(json!({}))
}

pub(crate) fn group_create(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let members = uid_list(&p)?;
    if members.len() < 2 {
        return Err(RpcError::params("group.create: a group needs at least two nodes"));
    }
    let title = p.opt_str("title")?;
    let uid = new_uid();
    let spec = s.group_spec(&uid, &members, title.as_deref())?;
    let group = Group::from_spec(spec)?;
    let label = format!("Group {} nodes", group.members.len());
    s.edit(&label, Kind::Ui, vec![Op::AddGroup(Box::new(group))])?;
    Ok(json!({"uid": uid}))
}

pub(crate) fn group_remove(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let uid = p.str("uid")?;
    s.edit("Ungroup", Kind::Ui, vec![Op::RemoveGroup { uid }])?;
    Ok(json!({}))
}

pub(crate) fn group_update(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let uid = p.str("uid")?;
    let title = p.opt_str("title")?;
    let members = if p.get("members").is_some() { Some(uid_list_key(&p, "members")?) } else { None };
    let mut old = None;
    s.graph(&mut |_eng, doc| {
        old = doc.group(&uid).map(|g| g.spec.clone());
        Ok(())
    })?;
    let old = old.ok_or_else(|| RpcError::params(format!("group.update: no group {uid:?}")))?;
    let spec = updated_group_spec(&old, title.as_deref(), members.as_deref())?;
    if spec == old {
        return Ok(json!({"changed": false}));
    }
    let group = Group::from_spec(spec)?;
    s.edit("Edit group", Kind::Ui, vec![Op::RemoveGroup { uid }, Op::AddGroup(Box::new(group))])?;
    Ok(json!({"changed": true}))
}

pub(crate) fn graph_evaluate(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let roots = match p.get("roots") {
        None => None,
        Some(_) => Some(uid_list_key(&p, "roots")?),
    };
    let parallel = p.bool_or("parallel", false)?;
    s.evaluate(roots.as_deref(), parallel)?;
    let mut out = J::Null;
    s.graph(&mut |eng, _doc| {
        let mut errors: Vec<(bool, J)> = Vec::new();
        let mut dirty = Vec::new();
        for id in eng.graph().node_ids() {
            let uid = eng.node(id)?.uid().to_string();
            if eng.node(id)?.state() == NodeState::Error {
                let err = eng.node(id)?.last_error();
                let message = err.map(|e| e.message.clone()).unwrap_or_default();
                let upstream = err.is_some_and(|e| e.upstream);
                let mut item = json!({"uid": uid, "message": message});
                if upstream {
                    item["upstream"] = json!(true);
                }
                errors.push((upstream, item));
            } else if eng.node(id)?.is_dirty() {
                dirty.push(J::String(uid));
            }
        }
        // Put root causes before follow-up upstream errors.
        errors.sort_by_key(|(upstream, _)| *upstream);
        let errors: Vec<J> = errors.into_iter().map(|(_, item)| item).collect();
        out = json!({"errors": errors, "dirty": dirty});
        Ok(())
    })?;
    Ok(out)
}

pub(crate) fn ops_normalize(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    // The op schema round trip: `ops` as the server reads them
    // (defaults filled in, a new node's uid chosen), nothing
    // applied. A check for clients that build ops.
    let ops = match p.get("ops") {
        Some(J::Array(items)) => items.iter().map(op_from_json).collect::<Result<Vec<_>, _>>()?,
        _ => return Err(RpcError::params("ops.normalize: \"ops\" must be a list")),
    };
    let mut pending = Pending::default();
    let mut out = J::Array(ops.iter().map(|op| op_to_json(op, &mut |v| pending.put(v))).collect());
    pending.resolve(&mut out, s);
    Ok(json!({"ops": out}))
}
/// A group's spec with a new *title* and/or only *members* (a subset of
/// its own, in their order; at least two). What the spec says of a member
/// that leaves goes with it: its exposed ports, its offset and its pane
/// (a split left with one pane is that pane), as the Qt canvas's
/// `restrict_spec` does.
fn updated_group_spec(old: &J, title: Option<&str>, members: Option<&[String]>) -> Result<J, RpcError> {
    let mut spec = old.clone();
    if let Some(title) = title {
        spec["title"] = json!(title);
    }
    let Some(keep) = members else { return Ok(spec) };
    let own: Vec<&str> = old["members"].as_array().into_iter().flatten().filter_map(J::as_str).collect();
    if let Some(stranger) = keep.iter().find(|m| !own.contains(&m.as_str())) {
        return Err(RpcError::params(format!("group.update: {stranger:?} is not a member")));
    }
    let kept: Vec<&str> = own.into_iter().filter(|m| keep.iter().any(|k| k == m)).collect();
    if kept.len() < 2 {
        return Err(RpcError::params(
            "group.update: a group keeps at least two members (group.remove dissolves it)",
        ));
    }
    spec["members"] = json!(kept);
    if let Some(ports) = spec.get_mut("ports").and_then(J::as_array_mut) {
        ports.retain(|e| e["member"].as_str().is_none_or(|m| kept.contains(&m)));
    }
    if let Some(offsets) = spec.get_mut("offsets").and_then(J::as_object_mut) {
        offsets.retain(|m, _| kept.contains(&m.as_str()));
    }
    if let Some(layout) = spec.get("layout").cloned() {
        match prune_split(&layout, &kept) {
            Some(l) => spec["layout"] = l,
            None => {
                spec.as_object_mut().map(|o| o.remove("layout"));
            }
        }
    }
    Ok(spec)
}

/// A split tree (`SplitNode.to_dict()`) without the panes of members not
/// in *kept*; `None` when none is left.
fn prune_split(node: &J, kept: &[&str]) -> Option<J> {
    if let Some(member) = node.get("member").and_then(J::as_str) {
        return kept.contains(&member).then(|| node.clone());
    }
    let children = node.get("children").and_then(J::as_array)?;
    let sizes = node.get("sizes").and_then(J::as_array);
    let mut left = Vec::new();
    let mut left_sizes = Vec::new();
    for (i, child) in children.iter().enumerate() {
        if let Some(c) = prune_split(child, kept) {
            left.push(c);
            if let Some(s) = sizes.and_then(|s| s.get(i)) {
                left_sizes.push(s.clone());
            }
        }
    }
    match left.len() {
        0 => None,
        1 => left.pop(),
        _ => {
            let mut out = node.clone();
            out["children"] = J::Array(left);
            if sizes.is_some() {
                out["sizes"] = J::Array(left_sizes);
            }
            Some(out)
        }
    }
}

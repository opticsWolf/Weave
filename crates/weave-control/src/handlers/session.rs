// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `session.*`, `history.*` and `weave.*`: saving a session, undoing it, and
//! the handshake that names the contract and methods this server serves.

use super::history_state_json;
use crate::*;

pub(crate) fn weave_handshake(c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    if let Some(rev) = p.opt_str("revision")? {
        let major = rev.split('.').next().unwrap_or("");
        if major != REVISION.split('.').next().unwrap_or("") {
            return Err(RpcError::new(
                RpcError::REVISION,
                format!("this server serves {CONTRACT} {REVISION}, not {rev}"),
            ));
        }
        if rev.ends_with("-draft") && !(c.drafts && rev == DRAFT_REVISION) {
            let served =
                if c.drafts { DRAFT_REVISION } else { "no draft (WEAVE_CONTRACT_DRAFTS=1 serves one)" };
            return Err(RpcError::new(
                RpcError::REVISION,
                format!("this server serves {CONTRACT} {REVISION} and {served}, not {rev}"),
            ));
        }
    }
    Ok(json!({
        "contract": CONTRACT, "revision": REVISION, "op_schema": OP_SCHEMA,
        "op_kinds": OP_KINDS, "server": "weave",
        "drafts": if c.drafts { vec![DRAFT_REVISION] } else { Vec::new() },
        "methods": c.method_names(),
        "namespaces": s.namespaces(),
        // Every contract revision this Weave binds (weave-contracts).
        "contracts": weave_contracts::TABLE.iter().filter(|r| r.binds())
            .map(|r| r.name()).collect::<Vec<_>>(),
    }))
}

pub(crate) fn weave_methods(c: &mut Control, _s: &mut dyn Session, _p: Fields<'_>) -> Result<J, RpcError> {
    let mut out: Vec<J> = method_specs().iter().map(MethodSpec::to_json).collect();
    if c.drafts {
        out.extend(draft_method_specs().iter().map(|m| {
            let mut j = m.to_json();
            j["revision"] = json!(DRAFT_REVISION);
            j
        }));
    }
    Ok(J::Array(out))
}

pub(crate) fn history_state(_c: &mut Control, s: &mut dyn Session, _p: Fields<'_>) -> Result<J, RpcError> {
    let mut out = J::Null;
    s.graph(&mut |_eng, doc| {
        out = history_state_json(doc);
        Ok(())
    })?;
    Ok(out)
}

pub(crate) fn history_undo(_c: &mut Control, s: &mut dyn Session, _p: Fields<'_>) -> Result<J, RpcError> {
    Ok(json!({"done": s.undo()?}))
}

pub(crate) fn history_redo(_c: &mut Control, s: &mut dyn Session, _p: Fields<'_>) -> Result<J, RpcError> {
    Ok(json!({"done": s.redo()?}))
}

pub(crate) fn history_begin(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let label = p.opt_str("label")?.unwrap_or_else(|| "Edit".into());
    s.graph(&mut |_eng, doc| {
        doc.begin_macro(&label);
        Ok(())
    })?;
    Ok(json!({}))
}

pub(crate) fn history_end(_c: &mut Control, s: &mut dyn Session, _p: Fields<'_>) -> Result<J, RpcError> {
    s.graph(&mut |_eng, doc| {
        doc.end_macro();
        doc.history_mut().force_close_macro();
        Ok(())
    })?;
    s.settle()?;
    Ok(json!({}))
}

pub(crate) fn history_mark_clean(
    _c: &mut Control,
    s: &mut dyn Session,
    _p: Fields<'_>,
) -> Result<J, RpcError> {
    s.graph(&mut |_eng, doc| {
        doc.history_mut().mark_clean();
        Ok(())
    })?;
    Ok(json!({}))
}

pub(crate) fn session_save(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let sections = p.get("sections").cloned().unwrap_or(J::Null);
    Ok(json!({"text": s.save(sections)?}))
}

pub(crate) fn session_load(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let text = p.str("text")?;
    s.load(&text)
}

pub(crate) fn session_clear(_c: &mut Control, s: &mut dyn Session, _p: Fields<'_>) -> Result<J, RpcError> {
    s.clear()
}

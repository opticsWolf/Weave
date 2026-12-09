// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `view.*` and `app.*` (weave-control 1.1-draft): what the shell's view
//! shows, and the restart an agent asks a person for.

use super::uid_list_key;
use crate::*;

pub(crate) fn view_select(c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let uids = uid_list_key(&p, "uids")?;
    s.graph(&mut |eng, doc| {
        for uid in &uids {
            doc.resolve(eng, uid)?;
        }
        Ok(())
    })?;
    c.log_event(json!({"kind": "view.select", "uids": uids}));
    Ok(json!({"ok": true, "uids": uids}))
}

pub(crate) fn view_focus(c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let uid = p.str("uid")?;
    s.graph(&mut |eng, doc| {
        doc.resolve(eng, &uid)?;
        Ok(())
    })?;
    c.log_event(json!({"kind": "view.focus", "uid": uid}));
    Ok(json!({"ok": true, "uid": uid}))
}

pub(crate) fn app_request_relaunch(
    c: &mut Control,
    _s: &mut dyn Session,
    p: Fields<'_>,
) -> Result<J, RpcError> {
    let reason = p.str("reason")?;
    if reason.trim().is_empty() {
        return Err(RpcError::params("app.request_relaunch: \"reason\" must say why a restart is asked for"));
    }
    // Never restarts by itself (D79): the person answers the
    // banner the shell shows for this event.
    c.log_event(json!({"kind": "app.relaunch_requested", "reason": reason}));
    Ok(json!({"ok": true, "requested": true, "reason": reason}))
}

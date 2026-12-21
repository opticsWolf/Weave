// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `plugins.*` (weave-control 1.1-draft): the plugin sets the host loaded,
//! and the builds a person approved for good.

use super::uid_list_key;
use crate::*;

pub(crate) fn plugins_list(_c: &mut Control, s: &mut dyn Session, _p: Fields<'_>) -> Result<J, RpcError> {
    s.plugins_list()
}

pub(crate) fn plugins_load(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let roots = match p.get("roots") {
        None | Some(J::Null) => None,
        Some(_) => Some(uid_list_key(&p, "roots")?),
    };
    s.plugins_load(roots)
}

pub(crate) fn plugins_reload(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let (set, component) = (p.opt_str("set")?, p.opt_str("component")?);
    if set.is_some() != component.is_some() {
        return Err(RpcError::params("plugins.reload: give both \"set\" and \"component\", or neither"));
    }
    s.plugins_reload(set.as_deref(), component.as_deref())
}

pub(crate) fn plugins_unload(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let set = p.opt_str("set")?.ok_or_else(|| RpcError::params("plugins.unload: \"set\" is required"))?;
    s.plugins_unload(&set)
}

pub(crate) fn plugins_pins(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    s.plugins_pins(p.opt_str("set")?.as_deref())
}

pub(crate) fn plugins_pin(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let need = |k: &str| -> Result<String, RpcError> {
        p.opt_str(k)?.ok_or_else(|| RpcError::params(format!("plugins.pin: \"{k}\" is required")))
    };
    let (set, component, sha256) = (need("set")?, need("component")?, need("sha256")?);
    s.plugins_pin(&set, &component, &sha256)
}

pub(crate) fn plugins_unpin(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let set = p.opt_str("set")?.ok_or_else(|| RpcError::params("plugins.unpin: \"set\" is required"))?;
    s.plugins_unpin(&set, p.opt_str("component")?.as_deref(), p.opt_str("sha256")?.as_deref())
}

pub(crate) fn plugins_install(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let id = p.opt_str("id")?.ok_or_else(|| RpcError::params("plugins.install: \"id\" is required"))?;
    s.plugins_install(&id)
}

pub(crate) fn plugins_ensure(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let set = p.opt_str("set")?.ok_or_else(|| RpcError::params("plugins.ensure: \"set\" is required"))?;
    s.plugins_ensure(&set)
}

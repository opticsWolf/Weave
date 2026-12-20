// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `fs.*` (weave-control 1.1-draft): one folder's entries, for a permission
//! tree drawn where the disk cannot be read.
use crate::*;

pub(crate) fn fs_list(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let (uid, name, path) = (p.str("uid")?, p.str("name")?, p.str("path")?);
    let mut shown: Option<Value> = None;
    s.graph(&mut |eng, doc| {
        let id = doc.resolve(eng, &uid)?;
        shown = eng.node(id)?.displays().get(&name).cloned();
        Ok(())
    })?;
    let roots = shown.map(|v| fs::scope_roots(&s.value_json(&v))).unwrap_or_default();
    fs::list(&roots, &path).map_err(|why| RpcError::new(RpcError::REFUSED, format!("fs.list: {why}")))
}

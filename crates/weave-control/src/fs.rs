// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `fs.list` (weave-control 1.1-draft): one folder's entries, for a front
//! end drawing a permission tree it cannot read the disk for.
//!
//! The host lists only inside what the node itself shows: the `roots` of
//! the scope its tree's display holds (`{"roots": [...], "ceiling": ...}`,
//! the display of the control's own name). The asked path and every root
//! are resolved on disk first (symlinks, `..`), so no spelling of a path
//! reaches outside them. Entries come back under the path as asked, so
//! they key the same rules the node wrote.

use std::path::{Path, PathBuf};

use serde_json::{json, Value as J};

/// *path* with forward slashes and no trailing slash (a bare root such as
/// `/` or `C:/` keeps its own).
fn posix(path: &str) -> String {
    let p = path.trim().replace('\\', "/");
    let trimmed = p.trim_end_matches('/');
    if trimmed.is_empty() || trimmed.ends_with(':') {
        format!("{trimmed}/")
    } else {
        trimmed.to_string()
    }
}

/// *path* resolved on disk, without Windows' `\\?\` prefix.
fn canonical(path: &str) -> Option<PathBuf> {
    let c = std::fs::canonicalize(path).ok()?;
    let s = c.to_string_lossy();
    Some(match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => c,
    })
}

/// The roots a scope display names (anything else: none).
pub fn scope_roots(scope: &J) -> Vec<String> {
    scope
        .get("roots")
        .and_then(J::as_array)
        .map(|r| {
            r.iter().filter_map(J::as_str).filter(|s| !s.trim().is_empty()).map(str::to_string).collect()
        })
        .unwrap_or_default()
}

fn hidden(name: &str, _meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN: u32 = 0x2;
        if _meta.file_attributes() & HIDDEN != 0 {
            return true;
        }
    }
    name.starts_with('.')
}

/// The entries of folder *path*, when it is one of *roots* or inside one:
/// `{"path", "entries": [{"name", "path", "dir"}]}`, folders first, each
/// group by name ignoring case; hidden entries left out. `Err` says why
/// not (outside the roots, not a folder, unreadable).
pub fn list(roots: &[String], path: &str) -> Result<J, String> {
    let asked = posix(path);
    let Some(real) = canonical(&asked) else { return Err(format!("{asked:?} does not exist")) };
    let inside = roots.iter().filter_map(|r| canonical(r)).any(|r| real.starts_with(&r));
    if !inside {
        return Err(format!("{asked:?} is not under a root the node shows"));
    }
    if !real.is_dir() {
        return Err(format!("{asked:?} is not a folder"));
    }
    let read = std::fs::read_dir(&real).map_err(|e| format!("{asked:?}: {e}"))?;
    let mut entries: Vec<(bool, String)> = Vec::new();
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(meta) = entry.metadata() else { continue };
        if hidden(&name, &meta) {
            continue;
        }
        // A link to a folder lists as a folder (it is resolved when opened).
        let dir = meta.is_dir() || (meta.file_type().is_symlink() && Path::new(&entry.path()).is_dir());
        entries.push((dir, name));
    }
    entries.sort_by(|(da, a), (db, b)| db.cmp(da).then_with(|| a.to_lowercase().cmp(&b.to_lowercase())));
    let base = asked.trim_end_matches('/');
    Ok(json!({
        "path": asked,
        "entries": entries
            .into_iter()
            .map(|(dir, name)| json!({"name": name, "path": format!("{base}/{name}"), "dir": dir}))
            .collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listing_stays_inside_the_roots() {
        let tmp = std::env::temp_dir().join(format!("weave-fs-list-{}", std::process::id()));
        let root = tmp.join("root");
        std::fs::create_dir_all(root.join("Sub")).unwrap();
        std::fs::create_dir_all(root.join("a_dir")).unwrap();
        std::fs::write(root.join("b.txt"), "x").unwrap();
        std::fs::write(root.join("A.txt"), "x").unwrap();
        std::fs::write(root.join(".hidden"), "x").unwrap();
        std::fs::create_dir_all(tmp.join("outside")).unwrap();
        let r = posix(&root.to_string_lossy());
        let roots = vec![r.clone()];

        let out = list(&roots, &r).unwrap();
        let names: Vec<&str> =
            out["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            ["a_dir", "Sub", "A.txt", "b.txt"],
            "folders first, by name ignoring case, no hidden"
        );
        assert_eq!(out["entries"][0]["path"], json!(format!("{r}/a_dir")));
        assert_eq!(out["entries"][0]["dir"], json!(true));
        assert!(list(&roots, &format!("{r}/Sub")).unwrap()["entries"].as_array().unwrap().is_empty());

        assert!(
            list(&roots, &posix(&tmp.join("outside").to_string_lossy())).is_err(),
            "a sibling is outside"
        );
        assert!(list(&roots, &format!("{r}/../outside")).is_err(), "so is a way round to it");
        assert!(list(&roots, &format!("{r}/b.txt")).is_err(), "a file is not a folder");
        assert!(list(&roots, &format!("{r}/missing")).is_err());
        assert!(list(&[], &r).is_err(), "no roots: nothing lists");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

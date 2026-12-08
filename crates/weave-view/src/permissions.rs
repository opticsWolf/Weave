// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Access modes for paths: the rules a `permission_tree` control holds.
//!
//! The same logic as Python's `weave.library.file_access`; keep the two in
//! step. Every path has one of three modes, in ascending order: `blocked`
//! (no rule means blocked), `read`, `read_write`. A rule covers its path's
//! whole subtree and the longest matching rule wins, so a rule on a file
//! beats its folder's. A *ceiling* (a downselect: the upstream grant) caps
//! every path at the mode it grants; there a path with no rule of its own
//! keeps its ceiling.
//!
//! Paths are compared as written, with forward slashes, component by
//! component (no disk, no case folding): the tree only ever holds paths
//! the host listed.

use std::collections::BTreeMap;

use serde_json::{json, Value as J};

/// Access modes, least access first.
pub const MODE_ORDER: [&str; 3] = ["blocked", "read", "read_write"];

/// `{path: mode}`.
pub type Modes = BTreeMap<String, String>;

fn index(mode: &str) -> usize {
    MODE_ORDER.iter().position(|m| *m == mode).unwrap_or(0)
}

/// *path* with forward slashes and no trailing slash (a bare root such as
/// `/` or `C:/` keeps its own).
pub fn posix(path: &str) -> String {
    let p = path.trim().replace('\\', "/");
    let trimmed = p.trim_end_matches('/');
    if trimmed.is_empty() || trimmed.ends_with(':') {
        format!("{trimmed}/")
    } else {
        trimmed.to_string()
    }
}

fn parts(path: &str) -> Vec<&str> {
    path.split('/').filter(|s| !s.is_empty()).collect()
}

/// Whether *path* is *root* or inside it.
pub fn is_under(path: &str, root: &str) -> bool {
    let (p, r) = (posix(path), posix(root));
    let (p, r) = (parts(&p), parts(&r));
    p.len() >= r.len() && p[..r.len()] == r[..]
}

/// The lower of two modes.
pub fn min_mode<'a>(a: &'a str, b: &'a str) -> &'a str {
    if index(a) <= index(b) {
        a
    } else {
        b
    }
}

/// The mode of the longest rule covering *path*, if any covers it.
pub fn resolve_or_none<'a>(modes: &'a Modes, path: &str) -> Option<&'a str> {
    modes
        .iter()
        .filter(|(key, _)| is_under(path, key))
        .max_by_key(|(key, _)| parts(key).len())
        .map(|(_, mode)| mode.as_str())
}

/// The mode the rules give *path* (uncovered: blocked).
pub fn resolve(modes: &Modes, path: &str) -> String {
    resolve_or_none(modes, path).unwrap_or("blocked").to_string()
}

/// The most *path* may be given: its ceiling's mode (none: `read_write`).
pub fn ceiling_for(ceiling: Option<&Modes>, path: &str) -> String {
    ceiling.map_or_else(|| "read_write".to_string(), |c| resolve(c, path))
}

/// The mode a tree shows for *path*: the rules (default blocked) or, with
/// a ceiling, the rule capped at it (default: the ceiling).
pub fn effective(modes: &Modes, ceiling: Option<&Modes>, path: &str) -> String {
    let Some(_) = ceiling else { return resolve(modes, path) };
    let cap = ceiling_for(ceiling, path);
    match resolve_or_none(modes, path) {
        None => cap,
        Some(decided) => min_mode(decided, &cap).to_string(),
    }
}

/// The mode a click gives *path*: blocked, up to its ceiling, round again.
pub fn cycle(modes: &Modes, ceiling: Option<&Modes>, path: &str) -> String {
    let limit = index(&ceiling_for(ceiling, path));
    if limit == 0 {
        return "blocked".into();
    }
    let now = index(&effective(modes, ceiling, path));
    MODE_ORDER[(now + 1) % (limit + 1)].to_string()
}

/// *modes* with *path* set to *mode* (capped at its ceiling); a rule that
/// only repeats what the path resolves to anyway is dropped.
pub fn apply(modes: &Modes, ceiling: Option<&Modes>, path: &str, mode: &str) -> Modes {
    let path = posix(path);
    let cap = ceiling_for(ceiling, &path);
    let mode = min_mode(mode, &cap).to_string();
    let mut out = modes.clone();
    out.remove(&path);
    if mode != effective(&out, ceiling, &path) {
        out.insert(path, mode);
    }
    out
}

/// *modes* after a click on *path*'s box.
pub fn click(modes: &Modes, ceiling: Option<&Modes>, path: &str) -> Modes {
    apply(modes, ceiling, path, &cycle(modes, ceiling, &posix(path)))
}

/// *modes* with *path* and everything below it at *mode*: the rules under
/// it go, and one rule on it (capped at its ceiling) is left, so paths made
/// there later follow it too.
pub fn set_subtree(modes: &Modes, ceiling: Option<&Modes>, path: &str, mode: &str) -> Modes {
    let path = posix(path);
    let kept: Modes =
        modes.iter().filter(|(p, _)| !is_under(p, &path)).map(|(p, m)| (p.clone(), m.clone())).collect();
    apply(&kept, ceiling, &path, mode)
}

/// *modes* with every root's whole tree at *mode* (see [`set_subtree`]).
pub fn set_all(modes: &Modes, ceiling: Option<&Modes>, roots: &[String], mode: &str) -> Modes {
    roots.iter().fold(modes.clone(), |m, root| set_subtree(&m, ceiling, root, mode))
}

/// A rule list (`[{"path", "mode"}]`) as `{path: mode}`; rules without a
/// path or with an unknown mode are dropped.
pub fn modes_of(entries: &J) -> Modes {
    let mut out = Modes::new();
    for e in entries.as_array().into_iter().flatten() {
        let Some(path) = e.get("path").and_then(J::as_str).filter(|p| !p.is_empty()) else { continue };
        let mode = e.get("mode").and_then(J::as_str).unwrap_or("read");
        if MODE_ORDER.contains(&mode) {
            out.insert(posix(path), mode.to_string());
        }
    }
    out
}

/// `{path: mode}` as a rule list, sorted by path.
pub fn entries_of(modes: &Modes) -> J {
    J::Array(modes.iter().map(|(p, m)| json!({"path": p, "mode": m})).collect())
}

/// What a node shows its tree (its display of the control's own name):
/// the folders, and for a downselect the upstream rules as the ceiling.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scope {
    pub roots: Vec<String>,
    pub ceiling: Option<Modes>,
}

impl Scope {
    /// From `{"roots": [...], "ceiling": null | [rules]}`; anything else is
    /// an empty scope.
    pub fn parse(value: &J) -> Scope {
        let roots = value
            .get("roots")
            .and_then(J::as_array)
            .map(|r| r.iter().filter_map(J::as_str).filter(|s| !s.trim().is_empty()).map(posix).collect())
            .unwrap_or_default();
        let ceiling = value.get("ceiling").filter(|c| !c.is_null()).map(modes_of);
        Scope { roots, ceiling }
    }

    /// Whether *path* is one of the roots or under one.
    pub fn contains(&self, path: &str) -> bool {
        self.roots.iter().any(|r| is_under(path, r))
    }

    pub fn to_json(&self) -> J {
        json!({"roots": self.roots, "ceiling": self.ceiling.as_ref().map(entries_of)})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pairs: &[(&str, &str)]) -> Modes {
        pairs.iter().map(|(p, m)| (p.to_string(), m.to_string())).collect()
    }

    #[test]
    fn the_longest_rule_wins_and_no_rule_is_blocked() {
        let modes = m(&[("D:/data", "read_write"), ("D:/data/a/x.txt", "blocked")]);
        assert_eq!(resolve(&modes, "D:/data/a/y.txt"), "read_write");
        assert_eq!(resolve(&modes, "D:/data/a/x.txt"), "blocked");
        assert_eq!(resolve(&modes, "D:/database"), "blocked", "a prefix of a name is not a folder");
        assert_eq!(resolve(&modes, "D:\\data\\b"), "read_write", "backslashes read as slashes");
    }

    #[test]
    fn a_click_cycles_and_drops_rules_that_repeat_their_folder() {
        let modes = click(&Modes::new(), None, "D:/data");
        assert_eq!(modes, m(&[("D:/data", "read")]));
        let modes = click(&modes, None, "D:/data");
        assert_eq!(modes, m(&[("D:/data", "read_write")]));
        // A child set to its folder's mode is no rule of its own.
        let modes = apply(&modes, None, "D:/data/a", "read_write");
        assert_eq!(modes, m(&[("D:/data", "read_write")]));
        let modes = click(&modes, None, "D:/data/a");
        assert_eq!(modes, m(&[("D:/data", "read_write"), ("D:/data/a", "blocked")]));
        let modes = click(&modes, None, "D:/data");
        assert_eq!(modes, m(&[("D:/data/a", "blocked")]));
    }

    #[test]
    fn a_ceiling_keeps_its_grant_and_caps_every_click() {
        let ceiling = m(&[("D:/w", "read")]);
        let c = Some(&ceiling);
        assert_eq!(effective(&Modes::new(), c, "D:/w/a"), "read", "no rule: keep the grant");
        assert_eq!(effective(&Modes::new(), c, "E:/elsewhere"), "blocked");
        // read -> blocked -> read: never read_write.
        let modes = click(&Modes::new(), c, "D:/w/a");
        assert_eq!(modes, m(&[("D:/w/a", "blocked")]));
        let modes = click(&modes, c, "D:/w/a");
        assert!(modes.is_empty(), "back at the grant: no rule");
        assert_eq!(cycle(&Modes::new(), c, "E:/x"), "blocked", "a blocked ceiling pins");
        assert_eq!(apply(&Modes::new(), c, "D:/w/a", "read_write"), Modes::new(), "capped to the grant");
    }

    #[test]
    fn a_level_is_set_as_one_rule_capped_at_its_ceiling() {
        let modes = m(&[
            ("D:/w", "read"),
            ("D:/w/a", "blocked"),
            ("D:/w/a/x", "read_write"),
            ("D:/w/b", "read_write"),
        ]);
        // A folder and below: its own rules go, one rule stays.
        let out = set_subtree(&modes, None, "D:/w/a", "read_write");
        assert_eq!(out, m(&[("D:/w", "read"), ("D:/w/a", "read_write"), ("D:/w/b", "read_write")]));
        // Set to what it inherits: no rule at all.
        assert_eq!(
            set_subtree(&modes, None, "D:/w/a", "read"),
            m(&[("D:/w", "read"), ("D:/w/b", "read_write")])
        );
        // Every root.
        let roots = ["D:/w".to_string(), "E:/v".to_string()];
        assert_eq!(
            set_all(&modes, None, &roots, "read_write"),
            m(&[("D:/w", "read_write"), ("E:/v", "read_write")])
        );
        assert!(set_all(&modes, None, &roots, "blocked").is_empty(), "blocked is no rule");
        // Under a ceiling: capped as set; blocking is a rule, keeping the grant is none.
        let ceiling = m(&[("D:/w", "read")]);
        let c = Some(&ceiling);
        assert!(
            set_all(&Modes::new(), c, &roots, "read_write").is_empty(),
            "rw capped to the read grant: kept"
        );
        assert_eq!(
            set_all(&Modes::new(), c, &roots, "blocked"),
            m(&[("D:/w", "blocked")]),
            "E:/v is blocked anyway"
        );
    }

    #[test]
    fn a_scope_reads_its_display() {
        let s = Scope::parse(&json!({"roots": ["D:\\a\\", " ", "E:/b"], "ceiling": null}));
        assert_eq!(s.roots, ["D:/a", "E:/b"]);
        assert!(s.ceiling.is_none() && s.contains("D:/a/x") && !s.contains("D:/ab"));
        let s = Scope::parse(
            &json!({"roots": ["D:/a"], "ceiling": [{"path": "D:/a", "mode": "read"}, {"mode": "read"}]}),
        );
        assert_eq!(s.ceiling, Some(m(&[("D:/a", "read")])));
        assert_eq!(Scope::parse(&json!("junk")), Scope::default());
        assert_eq!(posix("C:\\"), "C:/");
        assert_eq!(posix("/"), "/");
    }
}

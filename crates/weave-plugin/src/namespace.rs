// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Registry namespaces: every node kind belongs to one plugin set.
//!
//! A kind's full name is `<set id>:<name>` (`veil:VeilSolveNode`,
//! `weave:PythonArithmeticNode` for the host's own). Graph files keep the
//! bare name they always saved, which stays unambiguous because a bare
//! name has exactly one owner: a set that would register a name another
//! set owns is refused (`WL316`), instead of silently replacing the other
//! set's class as a flat registry would.

use std::collections::BTreeMap;

/// The namespace of the kinds the host itself provides.
pub const HOST: &str = "weave";

/// `"veil:VeilSolveNode"`.
pub fn qualify(set: &str, name: &str) -> String {
    format!("{set}:{name}")
}

/// `"veil:VeilSolveNode"` → `(Some("veil"), "VeilSolveNode")`; a bare name
/// has no set.
pub fn split(kind: &str) -> (Option<&str>, &str) {
    match kind.split_once(':') {
        Some((set, name)) => (Some(set), name),
        None => (None, kind),
    }
}

/// Who owns which name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Namespaces {
    owner: BTreeMap<String, String>,
}

/// A name another set already owns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Taken {
    pub name: String,
    pub owner: String,
}

impl Namespaces {
    pub fn new() -> Self {
        Self::default()
    }

    /// The set that owns the bare *name*.
    pub fn owner(&self, name: &str) -> Option<&str> {
        self.owner.get(name).map(String::as_str)
    }

    /// Give *set* every one of *names*, or none of them: the names some
    /// other set owns come back.
    pub fn claim(&mut self, set: &str, names: &[String]) -> Result<(), Vec<Taken>> {
        let taken: Vec<Taken> = names
            .iter()
            .filter_map(|n| match self.owner.get(n) {
                Some(o) if o != set => Some(Taken { name: n.clone(), owner: o.clone() }),
                _ => None,
            })
            .collect();
        if !taken.is_empty() {
            return Err(taken);
        }
        for n in names {
            self.owner.insert(n.clone(), set.to_string());
        }
        Ok(())
    }

    /// Drop every name *set* owns; returns them.
    pub fn release(&mut self, set: &str) -> Vec<String> {
        let names: Vec<String> =
            self.owner.iter().filter(|(_, o)| *o == set).map(|(n, _)| n.clone()).collect();
        for n in &names {
            self.owner.remove(n);
        }
        names
    }

    /// Release one kind of *set* (a reload that added it failed).
    pub fn release_kind(&mut self, set: &str, name: &str) {
        if self.owner.get(name).is_some_and(|o| o == set) {
            self.owner.remove(name);
        }
    }

    /// The bare name a kind refers to, if it is registered: a full name
    /// must name the right set; a bare name is looked up as it is.
    pub fn resolve<'k>(&self, kind: &'k str) -> Option<&'k str> {
        let (set, name) = split(kind);
        match (set, self.owner.get(name)) {
            (Some(s), Some(o)) if s == o => Some(name),
            (None, Some(_)) => Some(name),
            _ => None,
        }
    }

    /// The full name of a registered bare name.
    pub fn qualified(&self, name: &str) -> Option<String> {
        self.owner.get(name).map(|o| qualify(o, name))
    }

    /// Every kind *set* owns, by full name.
    pub fn kinds(&self, set: &str) -> Vec<String> {
        self.owner.iter().filter(|(_, o)| *o == set).map(|(n, o)| qualify(o, n)).collect()
    }

    /// Every set that owns at least one kind.
    pub fn sets(&self) -> Vec<String> {
        let mut out: Vec<String> = self.owner.values().cloned().collect();
        out.sort();
        out.dedup();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_owner_per_name() {
        let mut ns = Namespaces::new();
        ns.claim("veil", &["VeilSolveNode".into(), "VeilGridNode".into()]).unwrap();
        ns.claim("veil", &["VeilSolveNode".into()]).unwrap();
        let taken = ns.claim("silk", &["AgentNode".into(), "VeilGridNode".into()]).unwrap_err();
        assert_eq!(taken, [Taken { name: "VeilGridNode".into(), owner: "veil".into() }]);
        assert_eq!(ns.owner("AgentNode"), None, "all or nothing");
        assert_eq!(ns.resolve("veil:VeilSolveNode"), Some("VeilSolveNode"));
        assert_eq!(ns.resolve("VeilSolveNode"), Some("VeilSolveNode"));
        assert_eq!(ns.resolve("silk:VeilSolveNode"), None);
        assert_eq!(ns.qualified("VeilGridNode").as_deref(), Some("veil:VeilGridNode"));
        assert_eq!(ns.release("veil").len(), 2);
        assert!(ns.claim("silk", &["VeilGridNode".into()]).is_ok());
    }
}

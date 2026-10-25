//! Capabilities: what a set asks for, and what a project granted.
//!
//! A plugin set lists what its code needs beyond compute (manifest rule 4)
//! -- paths, hosts, named secrets, threads, a GPU, processes, the control
//! API, IPC. The host grants them at load, per project: [`Grants`] records
//! each answer in the project's `.weave/grants.json`, and only what is new
//! since the last answer is asked again. A capability once refused stays
//! refused (the set does not load) until the record is changed.
//!
//! What a grant enforces depends on the provider: a WASM component (P4)
//! gets exactly its grants as imports; in-process Python and native code
//! cannot be fenced, so for them the grant is the person's informed yes,
//! recorded, and the declaration lint holds each node's own `capabilities`
//! to what its set asked for (`WL319`).

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value as J};

/// The capability names, as `weave-lint` lists them.
pub use weave_lint::CAPABILITIES as NAMES;

/// A set of capabilities.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// Paths read or written (`$PLUGIN_DATA`, `$PROJECT`, `$HOME` expand).
    pub fs: BTreeSet<String>,
    /// Hosts reached.
    pub net: BTreeSet<String>,
    /// Named credentials read.
    pub secrets: BTreeSet<String>,
    pub threads: bool,
    pub gpu: bool,
    pub subprocess: bool,
    pub control_api: bool,
    pub ipc: bool,
}

impl Capabilities {
    pub fn is_empty(&self) -> bool {
        *self == Capabilities::default()
    }

    /// What `self` has that `other` does not.
    pub fn minus(&self, other: &Capabilities) -> Capabilities {
        Capabilities {
            fs: self.fs.difference(&other.fs).cloned().collect(),
            net: self.net.difference(&other.net).cloned().collect(),
            secrets: self.secrets.difference(&other.secrets).cloned().collect(),
            threads: self.threads && !other.threads,
            gpu: self.gpu && !other.gpu,
            subprocess: self.subprocess && !other.subprocess,
            control_api: self.control_api && !other.control_api,
            ipc: self.ipc && !other.ipc,
        }
    }

    /// What either has.
    pub fn union(&self, other: &Capabilities) -> Capabilities {
        Capabilities {
            fs: self.fs.union(&other.fs).cloned().collect(),
            net: self.net.union(&other.net).cloned().collect(),
            secrets: self.secrets.union(&other.secrets).cloned().collect(),
            threads: self.threads || other.threads,
            gpu: self.gpu || other.gpu,
            subprocess: self.subprocess || other.subprocess,
            control_api: self.control_api || other.control_api,
            ipc: self.ipc || other.ipc,
        }
    }

    /// What both have.
    pub fn intersect(&self, other: &Capabilities) -> Capabilities {
        self.minus(&self.minus(other))
    }

    /// Whether every capability in `self` is in `other`.
    pub fn within(&self, other: &Capabilities) -> bool {
        self.minus(other).is_empty()
    }

    /// The names of the kinds of capability present (`["fs", "net"]`).
    pub fn names(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        for (name, on) in [
            ("fs", !self.fs.is_empty()),
            ("net", !self.net.is_empty()),
            ("secrets", !self.secrets.is_empty()),
            ("threads", self.threads),
            ("gpu", self.gpu),
            ("subprocess", self.subprocess),
            ("control-api", self.control_api),
            ("ipc", self.ipc),
        ] {
            if on {
                out.push(name);
            }
        }
        out
    }

    /// One line per capability, for a person deciding.
    pub fn describe(&self) -> Vec<String> {
        // `*` is "any": a set that talks to whatever endpoint its user
        // configures says so, and the person reads it as such.
        let list = |s: &BTreeSet<String>, any: &str| {
            if s.contains("*") {
                any.to_string()
            } else {
                s.iter().cloned().collect::<Vec<_>>().join(", ")
            }
        };
        let mut out = Vec::new();
        if !self.fs.is_empty() {
            out.push(format!("read and write files in {}", list(&self.fs, "any folder")));
        }
        if !self.net.is_empty() {
            out.push(format!("reach {}", list(&self.net, "any host")));
        }
        if !self.secrets.is_empty() {
            let any = self.secrets.contains("*");
            out.push(format!("read {}", if any { "any credential you name".to_string() }
                                        else { format!("the credentials {}", list(&self.secrets, "")) }));
        }
        for (on, text) in [
            (self.threads, "run threads of its own"),
            (self.gpu, "use the GPU"),
            (self.subprocess, "start processes"),
            (self.control_api, "drive this Weave through the control API"),
            (self.ipc, "talk to other processes"),
        ] {
            if on {
                out.push(text.to_string());
            }
        }
        out
    }

    /// A node declaration's `capabilities` (names only, as `["net", "fs"]`):
    /// every kind it names, with a wildcard for the lists.
    pub fn from_names(names: &[String]) -> Capabilities {
        let mut c = Capabilities::default();
        for n in names {
            match n.as_str() {
                "fs" => {
                    c.fs.insert("*".into());
                }
                "net" => {
                    c.net.insert("*".into());
                }
                "secrets" => {
                    c.secrets.insert("*".into());
                }
                "threads" => c.threads = true,
                "gpu" => c.gpu = true,
                "subprocess" => c.subprocess = true,
                "control-api" => c.control_api = true,
                "ipc" => c.ipc = true,
                _ => {}
            }
        }
        c
    }

    /// Whether the kinds `self` names are all kinds `other` has (a node's
    /// `["net"]` is within a set that asks for any host).
    pub fn kinds_within(&self, other: &Capabilities) -> bool {
        let theirs = other.names();
        self.names().iter().all(|n| theirs.contains(n))
    }

    pub fn to_json(&self) -> J {
        let mut out = Map::new();
        for (key, set) in [("fs", &self.fs), ("net", &self.net), ("secrets", &self.secrets)] {
            if !set.is_empty() {
                out.insert(key.into(), json!(set));
            }
        }
        for (key, on) in [
            ("threads", self.threads),
            ("gpu", self.gpu),
            ("subprocess", self.subprocess),
            ("control-api", self.control_api),
            ("ipc", self.ipc),
        ] {
            if on {
                out.insert(key.into(), J::Bool(true));
            }
        }
        J::Object(out)
    }

    /// Read `{fs: [...], threads: true, ...}`. Problems come back as
    /// `(key, rule, message)`: an unknown name is `WL313`, a wrong type
    /// `WL302`.
    pub fn from_json(value: &J) -> (Capabilities, Vec<(String, &'static str, String)>) {
        let mut c = Capabilities::default();
        let mut problems = Vec::new();
        let Some(obj) = value.as_object() else {
            problems.push((String::new(), "WL302", "capabilities are a table".to_string()));
            return (c, problems);
        };
        for (key, v) in obj {
            let list = |problems: &mut Vec<(String, &'static str, String)>| -> BTreeSet<String> {
                match v.as_array() {
                    Some(items) => items
                        .iter()
                        .filter_map(|i| match i.as_str() {
                            Some(s) => Some(s.to_string()),
                            None => {
                                problems.push((key.clone(), "WL302", format!("{key} is a list of strings")));
                                None
                            }
                        })
                        .collect(),
                    None => {
                        problems.push((key.clone(), "WL302", format!("{key} is a list of strings")));
                        BTreeSet::new()
                    }
                }
            };
            let flag = |problems: &mut Vec<(String, &'static str, String)>| -> bool {
                v.as_bool().unwrap_or_else(|| {
                    problems.push((key.clone(), "WL302", format!("{key} is true or false")));
                    false
                })
            };
            match key.as_str() {
                "fs" => c.fs = list(&mut problems),
                "net" => {
                    c.net = list(&mut problems);
                    for bad in c.net.iter().filter_map(|e| NetEntry::parse(e).err()) {
                        problems.push(("net".into(), "WL322", bad));
                    }
                }
                "secrets" => c.secrets = list(&mut problems),
                "threads" => c.threads = flag(&mut problems),
                "gpu" => c.gpu = flag(&mut problems),
                "subprocess" => c.subprocess = flag(&mut problems),
                "control-api" => c.control_api = flag(&mut problems),
                "ipc" => c.ipc = flag(&mut problems),
                other => problems.push((
                    other.to_string(),
                    "WL313",
                    format!("unknown capability {other:?} (known: {})", NAMES.join(", ")),
                )),
            }
        }
        (c, problems)
    }
}

/// One `net` entry: `*`, a host (`example.org`, `example.org:443`), every
/// name under a domain (`*.example.org`), an address (`192.0.2.7`,
/// `[2001:db8::1]:8080`) or a network (`10.0.0.0/8`). A WASM component is
/// held to them host by host (`weave_provider::net`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetEntry {
    Any,
    /// A host name (lower case, no trailing dot).
    Name { name: String, port: Option<u16> },
    /// Names ending in `.suffix`.
    Under { suffix: String, port: Option<u16> },
    /// Addresses in `addr/prefix`.
    Net { addr: IpAddr, prefix: u8, port: Option<u16> },
}

fn net_port(text: &str) -> Result<u16, String> {
    text.parse::<u16>().ok().filter(|p| *p != 0).ok_or_else(|| format!("{text:?} is not a port"))
}

pub fn normal_host(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

pub fn host_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|l| {
            !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-')
                && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
}

impl NetEntry {
    /// Read one entry of a `net` list.
    pub fn parse(text: &str) -> Result<NetEntry, String> {
        let t = text.trim();
        if t == "*" {
            return Ok(NetEntry::Any);
        }
        // [v6] or [v6]:port
        if let Some(rest) = t.strip_prefix('[') {
            let (inside, after) = rest.split_once(']').ok_or_else(|| format!("{text:?}: no closing ]"))?;
            let addr: IpAddr = inside.parse().map_err(|_| format!("{text:?}: {inside:?} is not an address"))?;
            let port = match after {
                "" => None,
                p => Some(net_port(p.strip_prefix(':').ok_or_else(|| format!("{text:?}: expected :port after ]"))?)?),
            };
            return Ok(NetEntry::Net { addr, prefix: if addr.is_ipv4() { 32 } else { 128 }, port });
        }
        // A network.
        if let Some((a, p)) = t.split_once('/') {
            let addr: IpAddr = a.parse().map_err(|_| format!("{text:?}: {a:?} is not an address"))?;
            let max = if addr.is_ipv4() { 32 } else { 128 };
            let prefix = p.parse::<u8>().ok().filter(|p| *p <= max).ok_or_else(|| format!("{text:?}: bad prefix {p:?}"))?;
            return Ok(NetEntry::Net { addr, prefix, port: None });
        }
        // A bare address (v6 has more than one colon).
        if let Ok(addr) = t.parse::<IpAddr>() {
            return Ok(NetEntry::Net { addr, prefix: if addr.is_ipv4() { 32 } else { 128 }, port: None });
        }
        let (host, port) = match t.rsplit_once(':') {
            Some((h, p)) => (h, Some(net_port(p).map_err(|e| format!("{text:?}: {e}"))?)),
            None => (t, None),
        };
        if let Ok(addr) = host.parse::<std::net::Ipv4Addr>() {
            return Ok(NetEntry::Net { addr: IpAddr::V4(addr), prefix: 32, port });
        }
        if let Some(suffix) = host.strip_prefix("*.") {
            let suffix = normal_host(suffix);
            if !host_name(&suffix) {
                return Err(format!("{text:?}: {suffix:?} is not a domain"));
            }
            return Ok(NetEntry::Under { suffix, port });
        }
        let name = normal_host(host);
        if !host_name(&name) {
            return Err(format!("{text:?} is not a host, a domain (*.example.org), an address or a network"));
        }
        Ok(NetEntry::Name { name, port })
    }
}

/// One set's recorded answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grant {
    /// The set's version when last answered.
    pub version: String,
    pub granted: Capabilities,
    pub refused: Capabilities,
}

/// What a project granted, set by set (`.weave/grants.json`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grants {
    /// Where it is kept; `None` keeps it in memory (a test, a one-off run).
    pub path: Option<PathBuf>,
    pub sets: BTreeMap<String, Grant>,
}

/// The format of the grants file.
pub const GRANTS_FORMAT: &str = "weave-grants 1";

impl Grants {
    /// A project's grants, from `<project>/.weave/grants.json` (empty if
    /// there is none yet).
    pub fn for_project(project: &Path) -> Result<Grants, String> {
        Grants::open(&project.join(".weave").join("grants.json"))
    }

    pub fn open(path: &Path) -> Result<Grants, String> {
        let mut grants = Grants { path: Some(path.to_path_buf()), sets: BTreeMap::new() };
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let value: J = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
                grants.read_json(&value)?;
                Ok(grants)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(grants),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn in_memory() -> Grants {
        Grants::default()
    }

    fn read_json(&mut self, value: &J) -> Result<(), String> {
        if value.get("format").and_then(J::as_str) != Some(GRANTS_FORMAT) {
            return Err(format!("not a grants file (format {GRANTS_FORMAT})"));
        }
        for (id, entry) in value.get("sets").and_then(J::as_object).into_iter().flatten() {
            let version = entry.get("version").and_then(J::as_str).unwrap_or("").to_string();
            let granted = Capabilities::from_json(entry.get("granted").unwrap_or(&json!({}))).0;
            let refused = Capabilities::from_json(entry.get("refused").unwrap_or(&json!({}))).0;
            self.sets.insert(id.clone(), Grant { version, granted, refused });
        }
        Ok(())
    }

    pub fn to_json(&self) -> J {
        let sets: Map<String, J> = self
            .sets
            .iter()
            .map(|(id, g)| {
                (id.clone(), json!({"version": g.version, "granted": g.granted.to_json(), "refused": g.refused.to_json()}))
            })
            .collect();
        json!({"format": GRANTS_FORMAT, "sets": sets})
    }

    /// Write the record back, if it has a place.
    pub fn save(&self) -> Result<(), String> {
        let Some(path) = &self.path else { return Ok(()) };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let text = serde_json::to_string_pretty(&self.to_json()).unwrap() + "\n";
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// What set *id* asks for that was granted before.
    pub fn granted(&self, id: &str) -> Capabilities {
        self.sets.get(id).map(|g| g.granted.clone()).unwrap_or_default()
    }

    /// What set *id* asks for that was refused before.
    pub fn refused(&self, id: &str, wanted: &Capabilities) -> Capabilities {
        self.sets.get(id).map(|g| wanted.intersect(&g.refused)).unwrap_or_default()
    }

    /// What set *id* asks for that nobody has answered yet.
    pub fn unanswered(&self, id: &str, wanted: &Capabilities) -> Capabilities {
        match self.sets.get(id) {
            None => wanted.clone(),
            Some(g) => wanted.minus(&g.granted).minus(&g.refused),
        }
    }

    /// Record an answer about *asked*.
    pub fn answer(&mut self, id: &str, version: &str, asked: &Capabilities, yes: bool) {
        let entry = self.sets.entry(id.to_string()).or_default();
        entry.version = version.to_string();
        if yes {
            entry.granted = entry.granted.union(asked);
            entry.refused = entry.refused.minus(asked);
        } else {
            entry.refused = entry.refused.union(asked);
            entry.granted = entry.granted.minus(asked);
        }
    }

    /// Take back everything granted to *id* (the person changed their mind).
    /// Move the record kept under *from* (a short id, as grants were kept
    /// before sets had publishers) to *to* (the set's full id), when *to*
    /// has none. Whether anything moved.
    pub fn adopt(&mut self, from: &str, to: &str) -> bool {
        if from == to || self.sets.contains_key(to) {
            return false;
        }
        match self.sets.remove(from) {
            Some(g) => {
                self.sets.insert(to.to_string(), g);
                true
            }
            None => false,
        }
    }

    pub fn revoke(&mut self, id: &str) {
        self.sets.remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(value: J) -> Capabilities {
        let (c, problems) = Capabilities::from_json(&value);
        assert!(problems.is_empty(), "{problems:?}");
        c
    }

    #[test]
    fn only_what_is_new_is_asked_again() {
        let mut g = Grants::in_memory();
        let v1 = caps(json!({"net": ["refractiveindex.info"], "threads": true}));
        assert_eq!(g.unanswered("veil", &v1), v1);
        g.answer("veil", "0.1.0", &v1, true);
        assert!(g.unanswered("veil", &v1).is_empty());
        let v2 = caps(json!({"net": ["refractiveindex.info", "example.org"], "threads": true, "fs": ["$PROJECT"]}));
        let new = g.unanswered("veil", &v2);
        assert_eq!(new, caps(json!({"net": ["example.org"], "fs": ["$PROJECT"]})));
        g.answer("veil", "0.2.0", &new, false);
        assert!(g.unanswered("veil", &v2).is_empty(), "a refusal is an answer");
        assert_eq!(g.refused("veil", &v2), new);
        assert_eq!(g.granted("veil"), v1);
        let round = {
            let mut r = Grants::in_memory();
            r.read_json(&g.to_json()).unwrap();
            r
        };
        assert_eq!(round.sets, g.sets);
    }

    #[test]
    fn a_net_entry_that_is_no_host_domain_address_or_network_is_wl322() {
        let (caps, problems) =
            Capabilities::from_json(&json!({"net": ["example.org:443", "*.example.org", "10.0.0.0/8", "[::1]:80", "a b", "x.org:0"]}));
        assert_eq!(caps.net.len(), 6, "kept as asked; they grant nothing");
        let bad: Vec<_> = problems.iter().filter(|p| p.1 == "WL322").map(|p| p.2.clone()).collect();
        assert_eq!(bad.len(), 2, "{bad:?}");
        assert!(bad.iter().any(|m| m.contains("\"a b\"")) && bad.iter().any(|m| m.contains("x.org:0")));
    }

    #[test]
    fn unknown_names_and_types_are_problems() {
        let (_, problems) = Capabilities::from_json(&json!({"telepathy": true, "net": "everything", "gpu": 1}));
        let rules: Vec<&str> = problems.iter().map(|p| p.1).collect();
        assert_eq!(rules.iter().filter(|r| **r == "WL313").count(), 1);
        assert_eq!(rules.iter().filter(|r| **r == "WL302").count(), 2);
    }

    #[test]
    fn a_nodes_capability_kinds_fit_its_sets() {
        let set = caps(json!({"net": ["api.openai.com"], "secrets": ["openai"]}));
        assert!(Capabilities::from_names(&["net".into()]).kinds_within(&set));
        assert!(!Capabilities::from_names(&["fs".into()]).kinds_within(&set));
        assert_eq!(set.describe(), ["reach api.openai.com", "read the credentials openai"]);
        let open = caps(json!({"net": ["*"], "secrets": ["*"]}));
        assert_eq!(open.describe(), ["reach any host", "read any credential you name"]);
    }
}

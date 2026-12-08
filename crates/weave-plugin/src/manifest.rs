// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-plugin.toml`, read (`weave-plugin 1.0`, and `1.1`, which
//! adds `[plugin] publisher`: a set's full id is `publisher/id`, D1).
//!
//! The reader is lenient where the format may grow and strict where a
//! mistake would load the wrong thing: an unknown key is a warning
//! (`WL301`), a missing or ill-typed required key, an id that is not an id
//! or a version that is not semver is an error, and the set is refused.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use semver::{Version, VersionReq};
use serde_json::{json, Value as J};
use weave_contracts::{ContractRef, Policy};
use weave_lint::{Finding, Severity};

use crate::capability::Capabilities;

/// The file a plugin set has at its root.
pub const FILE_NAME: &str = "weave-plugin.toml";

/// Where a component's kernels run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProviderKind {
    /// Rust kernels compiled into this Weave (later: a library, a child).
    Native,
    /// A WebAssembly component of `weave:node` (P4).
    Wasm,
    /// Python classes, run by the embedded interpreter.
    Python,
    /// A child process speaking the contract over a pipe (later).
    Process,
}

impl ProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderKind::Native => "native",
            ProviderKind::Wasm => "wasm",
            ProviderKind::Python => "python",
            ProviderKind::Process => "process",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "native" => ProviderKind::Native,
            "wasm" => ProviderKind::Wasm,
            "python" => ProviderKind::Python,
            "process" => ProviderKind::Process,
            _ => return None,
        })
    }
}

/// Another set this one needs, and which of its versions.
#[derive(Clone, Debug, PartialEq)]
pub struct Requirement {
    pub id: String,
    pub versions: VersionReq,
}

/// One provider artefact.
#[derive(Clone, Debug, PartialEq)]
pub struct Component {
    pub id: String,
    pub provider: ProviderKind,
    /// `native`: the kernel crate compiled in.
    pub crate_name: Option<String>,
    /// `wasm`, `process`, a native library: the artefact, relative to the set.
    pub path: Option<String>,
    /// `python`: the package whose import registers the classes.
    pub module: Option<String>,
    /// The kernel contract revision it was built against.
    pub contract: ContractRef,
    /// The kinds it provides (kernel kinds, or class names).
    pub nodes: Vec<String>,
    /// The artefact's SHA-256, checked at verify.
    pub sha256: Option<String>,
}

/// Opt-in static Rust crate source for `weave-dev compile` (`[build.static]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaticBuild {
    /// Optional Cargo package/crate name (defaults to Cargo.toml's `[package].name`).
    pub crate_name: Option<String>,
    /// Path to the crate directory (containing `Cargo.toml`), relative to the plugin set directory.
    pub path: String,
}

/// A port type the set adds.
#[derive(Clone, Debug, PartialEq)]
pub struct TypeDecl {
    pub name: String,
    pub schema: Option<String>,
    pub arrow: Vec<String>,
    pub base: Option<String>,
    pub description: Option<String>,
}

/// The publisher of a 1.0 manifest, which names none.
pub const LOCAL_PUBLISHER: &str = "local";

/// The publisher reserved for sets shipped with Weave (first-party):
/// only sets under the host's first-party roots may name it (`WL323`).
pub const FIRST_PARTY: &str = "weave";

/// A whole manifest.
#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    pub format: ContractRef,
    /// Who publishes the set (`weave-plugin 1.1`); `local` for a 1.0
    /// manifest. With the id it makes the set's full id.
    pub publisher: String,
    /// The short id: menus and the palette show it, component ids start
    /// with it, and it may repeat across publishers.
    pub id: String,
    pub version: Version,
    pub weave: VersionReq,
    pub name: Option<String>,
    pub description: Option<String>,
    pub license: Option<String>,
    pub requires: Vec<Requirement>,
    pub capabilities: Capabilities,
    pub components: Vec<Component>,
    pub types: Vec<TypeDecl>,
    pub state_manifest: Option<String>,
    pub provenance: Option<J>,
    /// `[build.static]`: the crate `weave-dev compile` links in instead of
    /// refusing the set with `WC002`.
    pub static_build: Option<StaticBuild>,
}

impl Manifest {
    /// The display name, or the id.
    pub fn title(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }

    /// `publisher/id`: what the host keys the set by.
    pub fn full_id(&self) -> String {
        full_id(&self.publisher, &self.id)
    }

    pub fn to_json(&self) -> J {
        json!({
            "format": self.format.to_string(),
            "publisher": self.publisher,
            "full_id": self.full_id(),
            "id": self.id,
            "version": self.version.to_string(),
            "weave": self.weave.to_string(),
            "name": self.name,
            "description": self.description,
            "license": self.license,
            "requires": self.requires.iter().map(|r| json!({"id": r.id, "versions": r.versions.to_string()}))
                .collect::<Vec<_>>(),
            "capabilities": self.capabilities.to_json(),
            "components": self.components.iter().map(|c| json!({
                "id": c.id, "provider": c.provider.as_str(), "crate": c.crate_name, "path": c.path,
                "module": c.module, "contract": c.contract.to_string(), "nodes": c.nodes, "sha256": c.sha256,
            })).collect::<Vec<_>>(),
            "types": self.types.iter().map(|t| json!({
                "name": t.name, "schema": t.schema, "arrow": t.arrow, "base": t.base, "description": t.description,
            })).collect::<Vec<_>>(),
            "state_manifest": self.state_manifest,
            "provenance": self.provenance,
            "build": self.static_build.as_ref().map(|s| json!({ "static": { "crate": s.crate_name, "path": s.path } })),
        })
    }
}

/// Every rule the manifest reader and the loader report.
pub const RULES: &[(&str, Severity, &str)] = &[
    ("WL300", Severity::Error, "the manifest cannot be read, or names a format this Weave does not read"),
    ("WL301", Severity::Warning, "an unknown key in the manifest"),
    ("WL302", Severity::Error, "a required key is missing or has the wrong type"),
    ("WL303", Severity::Error, "a set or component id is not an id"),
    ("WL304", Severity::Error, "a version or version range is not semver"),
    ("WL305", Severity::Error, "the set does not run on this Weave's version"),
    ("WL306", Severity::Error, "a set it requires is missing, refused, or the wrong version"),
    ("WL307", Severity::Error, "sets that require each other"),
    ("WL308", Severity::Error, "two sets with one id"),
    ("WL309", Severity::Error, "a component id outside the set's id, or used twice"),
    (
        "WL310",
        Severity::Error,
        "a provider this Weave does not know, or a component missing its artefact key",
    ),
    ("WL311", Severity::Error, "a provider or native crate this Weave does not have"),
    ("WL312", Severity::Error, "an artefact is missing or its digest differs"),
    ("WL313", Severity::Warning, "an unknown capability"),
    ("WL314", Severity::Error, "a capability the project did not grant"),
    ("WL315", Severity::Error, "a component failed to start"),
    ("WL316", Severity::Error, "a node kind another set has registered"),
    (
        "WL317",
        Severity::Warning,
        "a node kind the component lists but does not provide, or provides but does not list",
    ),
    ("WL318", Severity::Error, "a port type's schema is missing or not JSON"),
    ("WL319", Severity::Error, "a node asks for a capability its set does not request"),
    (
        "WL320",
        Severity::Error,
        "a reload this host cannot make (not loaded, a pinned artefact, a kind removed)",
    ),
    (
        "WL321",
        Severity::Error,
        "a reload the open nodes refused (still computing, or their state does not migrate)",
    ),
    ("WL322", Severity::Error, "a net entry that is not a host, a domain, an address or a network"),
    ("WL323", Severity::Error, "the publisher `weave` on a set outside Weave's first-party roots"),
    ("WL324", Severity::Info, "a weave-plugin 1.0 manifest names no publisher: the set loads as local/<id>"),
    ("WL325", Severity::Error, "a short set id that names more than one loaded set"),
];

/// `"acme/tools"`.
pub fn full_id(publisher: &str, id: &str) -> String {
    format!("{publisher}/{id}")
}

/// `"acme/tools"` -> `(Some("acme"), "tools")`; a short id has no publisher.
pub fn split_id(id: &str) -> (Option<&str>, &str) {
    match id.split_once('/') {
        Some((p, s)) => (Some(p), s),
        None => (None, id),
    }
}

/// Whether *id* is a short id, or a full one (`publisher/id`).
pub fn is_set_ref(id: &str) -> bool {
    match split_id(id) {
        (Some(p), s) => is_id(p) && is_id(s),
        (None, s) => is_id(s),
    }
}

pub(crate) fn finding(
    rule: &str,
    severity: Severity,
    plugin: &str,
    location: &str,
    message: impl Into<String>,
) -> Finding {
    Finding {
        rule: rule.into(),
        severity,
        plugin: plugin.into(),
        kind: String::new(),
        location: location.into(),
        message: message.into(),
        fix: None,
    }
}

/// Whether *id* is a set id: lower-case dotted segments.
pub fn is_id(id: &str) -> bool {
    !id.is_empty()
        && id.split('.').all(|seg| {
            let mut chars = seg.chars();
            matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
                && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        })
}

/// A Cargo-style version range: `">=0.1, <0.2"`, `"=1"`, `"0.7"`.
pub fn parse_range(text: &str) -> Result<VersionReq, String> {
    VersionReq::parse(text).map_err(|e| format!("{text:?} is not a version range: {e}"))
}

/// A requirement: `"veil"`, `"weave.numpy >=1"` or, naming the publisher,
/// `"weave/veil >=0.2"`.
pub fn parse_requirement(text: &str) -> Result<Requirement, String> {
    let text = text.trim();
    let (id, range) = match text.find(char::is_whitespace) {
        Some(at) => (&text[..at], text[at..].trim()),
        None => (text, "*"),
    };
    if !is_set_ref(id) {
        return Err(format!("{id:?} is not a set id"));
    }
    Ok(Requirement { id: id.to_string(), versions: parse_range(range)? })
}

struct Reader<'a> {
    plugin: String,
    format: String,
    out: &'a mut Vec<Finding>,
    fatal: bool,
}

impl Reader<'_> {
    fn error(&mut self, rule: &str, location: &str, message: impl Into<String>) {
        self.fatal = true;
        self.out.push(finding(rule, Severity::Error, &self.plugin, location, message));
    }
    fn warn(&mut self, rule: &str, location: &str, message: impl Into<String>) {
        self.out.push(finding(rule, Severity::Warning, &self.plugin, location, message));
    }
    fn unknown_keys(&mut self, table: &toml::Table, known: &[&str], location: &str) {
        for key in table.keys() {
            if !known.contains(&key.as_str()) {
                let at = if location.is_empty() { key.clone() } else { format!("{location}.{key}") };
                self.warn("WL301", &at, format!("unknown key {key:?} (in {})", self.format));
            }
        }
    }
    fn str(&mut self, table: &toml::Table, key: &str, location: &str, required: bool) -> Option<String> {
        match table.get(key) {
            Some(toml::Value::String(s)) => Some(s.clone()),
            Some(other) => {
                self.error(
                    "WL302",
                    &format!("{location}.{key}"),
                    format!("{key} is a string, not {}", other.type_str()),
                );
                None
            }
            None if required => {
                self.error("WL302", location, format!("{location} needs {key:?}"));
                None
            }
            None => None,
        }
    }
    fn strings(&mut self, table: &toml::Table, key: &str, location: &str) -> Vec<String> {
        match table.get(key) {
            None => Vec::new(),
            Some(toml::Value::Array(items)) => {
                let mut out = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    match item.as_str() {
                        Some(s) => out.push(s.to_string()),
                        None => self.error("WL302", &format!("{location}.{key}[{i}]"), "a list of strings"),
                    }
                }
                out
            }
            Some(_) => {
                self.error("WL302", &format!("{location}.{key}"), format!("{key} is a list of strings"));
                Vec::new()
            }
        }
    }
}

fn to_json(value: &toml::Value) -> J {
    match value {
        toml::Value::String(s) => J::String(s.clone()),
        toml::Value::Integer(i) => J::from(*i),
        toml::Value::Float(f) => J::from(*f),
        toml::Value::Boolean(b) => J::Bool(*b),
        toml::Value::Datetime(d) => J::String(d.to_string()),
        toml::Value::Array(items) => J::Array(items.iter().map(to_json).collect()),
        toml::Value::Table(t) => J::Object(t.iter().map(|(k, v)| (k.clone(), to_json(v))).collect()),
    }
}

/// Read a manifest's text. Returns the manifest if it has no error, and
/// every finding either way.
pub fn parse(text: &str, policy: Policy) -> (Option<Manifest>, Vec<Finding>) {
    let mut out = Vec::new();
    let table: toml::Table = match text.parse() {
        Ok(t) => t,
        Err(e) => {
            out.push(finding("WL300", Severity::Error, "", FILE_NAME, format!("not TOML: {e}")));
            return (None, out);
        }
    };
    let plugin_id =
        table.get("plugin").and_then(|p| p.get("id")).and_then(toml::Value::as_str).unwrap_or("").to_string();
    let mut r =
        Reader { plugin: plugin_id.clone(), format: "weave-plugin 1.0".into(), out: &mut out, fatal: false };
    r.unknown_keys(
        &table,
        &["format", "plugin", "capabilities", "component", "types", "lint", "provenance", "build"],
        "",
    );

    let format = match r.str(&table, "format", "", false) {
        None => ContractRef::new("weave-plugin", 1, 0),
        Some(text) => match text.parse::<ContractRef>() {
            Ok(f) => f,
            Err(e) => {
                r.error("WL300", "format", e.message);
                ContractRef::new("weave-plugin", 1, 0)
            }
        },
    };
    if format.contract != "weave-plugin" {
        r.error("WL300", "format", format!("{format} is not a plugin manifest format"));
    } else if let Err(e) = weave_contracts::bind(&format, policy) {
        r.error("WL300", "format", e.message);
    }
    r.format = format.to_string();
    // 1.1 adds [plugin] publisher.
    let has_publisher = format.contract == "weave-plugin" && (format.major, format.minor) >= (1, 1);

    // [plugin]
    let empty = toml::Table::new();
    let plugin = match table.get("plugin") {
        Some(toml::Value::Table(t)) => t,
        _ => {
            r.error("WL302", "plugin", "a manifest has a [plugin] table");
            &empty
        }
    };
    let keys: &[&str] = if has_publisher {
        &["publisher", "id", "version", "weave", "name", "description", "license", "requires"]
    } else {
        &["id", "version", "weave", "name", "description", "license", "requires"]
    };
    r.unknown_keys(plugin, keys, "plugin");
    let publisher = if has_publisher {
        let p = r.str(plugin, "publisher", "plugin", true).unwrap_or_default();
        if !p.is_empty() && !is_id(&p) {
            r.error(
                "WL303",
                "plugin.publisher",
                format!("{p:?} is not a publisher id (lower-case dotted segments, as \"acme\")"),
            );
        }
        p
    } else {
        r.out.push(finding(
            "WL324",
            Severity::Info,
            &plugin_id,
            "plugin",
            format!("{} names no publisher: the set loads as {LOCAL_PUBLISHER}/{plugin_id}", r.format),
        ));
        LOCAL_PUBLISHER.to_string()
    };
    let id = r.str(plugin, "id", "plugin", true).unwrap_or_default();
    if !id.is_empty() && !is_id(&id) {
        r.error(
            "WL303",
            "plugin.id",
            format!("{id:?} is not a set id (lower-case dotted segments, as \"veil\" or \"weave.numpy\")"),
        );
    }
    let version = r.str(plugin, "version", "plugin", true).and_then(|v| match Version::parse(&v) {
        Ok(v) => Some(v),
        Err(e) => {
            r.error("WL304", "plugin.version", format!("{v:?} is not a semver version: {e}"));
            None
        }
    });
    let weave = r.str(plugin, "weave", "plugin", true).and_then(|v| match parse_range(&v) {
        Ok(v) => Some(v),
        Err(e) => {
            r.error("WL304", "plugin.weave", e);
            None
        }
    });
    let mut requires = Vec::new();
    for (i, text) in r.strings(plugin, "requires", "plugin").into_iter().enumerate() {
        match parse_requirement(&text) {
            Ok(req) if req.id == id || req.id == full_id(&publisher, &id) => {
                r.error("WL307", &format!("plugin.requires[{i}]"), "a set cannot require itself")
            }
            Ok(req) => requires.push(req),
            Err(e) => r.error("WL304", &format!("plugin.requires[{i}]"), e),
        }
    }
    let name = r.str(plugin, "name", "plugin", false);
    let description = r.str(plugin, "description", "plugin", false);
    let license = r.str(plugin, "license", "plugin", false);

    // [capabilities]
    let capabilities = match table.get("capabilities") {
        None => Capabilities::default(),
        Some(toml::Value::Table(t)) => {
            let (caps, problems) = Capabilities::from_json(&to_json(&toml::Value::Table(t.clone())));
            for (location, rule, message) in problems {
                if rule == "WL313" {
                    r.warn(rule, &format!("capabilities.{location}"), message);
                } else {
                    r.error(rule, &format!("capabilities.{location}"), message);
                }
            }
            caps
        }
        Some(_) => {
            r.error("WL302", "capabilities", "[capabilities] is a table");
            Capabilities::default()
        }
    };

    // [[component]]
    let mut components = Vec::new();
    let raw_components = match table.get("component") {
        Some(toml::Value::Array(items)) if !items.is_empty() => items.clone(),
        Some(toml::Value::Array(_)) | None => {
            r.error("WL302", "component", "a set has at least one [[component]]");
            Vec::new()
        }
        Some(_) => {
            r.error("WL302", "component", "[[component]] is an array of tables");
            Vec::new()
        }
    };
    let mut seen = BTreeSet::new();
    for (i, raw) in raw_components.iter().enumerate() {
        let at = format!("component[{i}]");
        let Some(c) = raw.as_table() else {
            r.error("WL302", &at, "a component is a table");
            continue;
        };
        r.unknown_keys(c, &["id", "provider", "crate", "path", "module", "contract", "nodes", "sha256"], &at);
        let cid = r.str(c, "id", &at, true).unwrap_or_default();
        if !cid.is_empty() {
            let inside = cid.strip_prefix(&id).and_then(|rest| rest.strip_prefix('.')).is_some_and(is_id);
            if !inside {
                r.error(
                    "WL309",
                    &format!("{at}.id"),
                    format!("{cid:?} is not under the set's id ({id}.<name>)"),
                );
            } else if !seen.insert(cid.clone()) {
                r.error("WL309", &format!("{at}.id"), format!("{cid:?} is used twice"));
            }
        }
        let provider = r.str(c, "provider", &at, true).and_then(|p| match ProviderKind::parse(&p) {
            Some(k) => Some(k),
            None => {
                r.error(
                    "WL310",
                    &format!("{at}.provider"),
                    format!("{p:?} is not a provider (native, wasm, python, process)"),
                );
                None
            }
        });
        let crate_name = r.str(c, "crate", &at, false);
        let path = r.str(c, "path", &at, false);
        let module = r.str(c, "module", &at, false);
        let missing = match provider {
            Some(ProviderKind::Native) if crate_name.is_none() && path.is_none() => Some("crate or path"),
            Some(ProviderKind::Python) if module.is_none() => Some("module"),
            Some(ProviderKind::Wasm | ProviderKind::Process) if path.is_none() => Some("path"),
            _ => None,
        };
        if let (Some(key), Some(p)) = (missing, provider) {
            r.error("WL310", &at, format!("a {} component needs {key}", p.as_str()));
        }
        let contract = r.str(c, "contract", &at, true).and_then(|text| match text.parse::<ContractRef>() {
            Ok(cr) if cr.contract == "weave-node" => Some(cr),
            Ok(cr) => {
                r.error(
                    "WL401",
                    &format!("{at}.contract"),
                    format!("{cr}: a component is built against weave-node"),
                );
                None
            }
            Err(e) => {
                r.error(e.rule, &format!("{at}.contract"), e.message);
                None
            }
        });
        let nodes = r.strings(c, "nodes", &at);
        let sha256 = r.str(c, "sha256", &at, false);
        if let Some(digest) = &sha256 {
            if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                r.error("WL312", &format!("{at}.sha256"), "a lower-case hex SHA-256");
            }
        }
        if let (Some(provider), Some(contract)) = (provider, contract) {
            components.push(Component {
                id: cid,
                provider,
                crate_name,
                path,
                module,
                contract,
                nodes,
                sha256,
            });
        }
    }

    // [types]
    let mut types = Vec::new();
    if let Some(raw) = table.get("types") {
        match raw.as_table() {
            None => r.error("WL302", "types", "[types] is a table"),
            Some(t) => {
                for (name, decl) in t {
                    let at = format!("types.{name}");
                    let Some(d) = decl.as_table() else {
                        r.error("WL302", &at, "a type is a table ({ schema = \"...\" })");
                        continue;
                    };
                    r.unknown_keys(d, &["schema", "arrow", "base", "description"], &at);
                    types.push(TypeDecl {
                        name: name.clone(),
                        schema: r.str(d, "schema", &at, false),
                        arrow: r.strings(d, "arrow", &at),
                        base: r.str(d, "base", &at, false),
                        description: r.str(d, "description", &at, false),
                    });
                }
            }
        }
    }

    // [build.static]: opt-in static Rust crate source for `weave-dev compile`.
    let mut static_build = None;
    if let Some(raw) = table.get("build") {
        match raw.as_table() {
            None => r.error("WL302", "build", "[build] is a table"),
            Some(b) => {
                r.unknown_keys(b, &["static"], "build");
                if let Some(raw) = b.get("static") {
                    match raw.as_table() {
                        None => r.error("WL302", "build.static", "[build.static] is a table"),
                        Some(s) => {
                            r.unknown_keys(s, &["crate", "path"], "build.static");
                            let path = r.str(s, "path", "build.static", true);
                            if path.as_deref().is_some_and(|p| p.trim().is_empty()) {
                                r.error("WL302", "build.static.path", "path is a crate directory, not empty");
                            }
                            let crate_name = r.str(s, "crate", "build.static", false);
                            if crate_name.as_deref().is_some_and(|c| c.trim().is_empty()) {
                                r.error("WL302", "build.static.crate", "crate is a package name, not empty");
                            }
                            if let Some(path) = path {
                                static_build = Some(StaticBuild { crate_name, path });
                            }
                        }
                    }
                }
            }
        }
    }

    // [lint], [provenance]
    let mut state_manifest = None;
    if let Some(raw) = table.get("lint") {
        match raw.as_table() {
            None => r.error("WL302", "lint", "[lint] is a table"),
            Some(t) => {
                r.unknown_keys(t, &["state_manifest"], "lint");
                state_manifest = r.str(t, "state_manifest", "lint", false);
            }
        }
    }
    let provenance = table.get("provenance").map(to_json);

    let fatal = r.fatal;
    if fatal {
        return (None, out);
    }
    let (Some(version), Some(weave)) = (version, weave) else {
        return (None, out);
    };
    let manifest = Manifest {
        format,
        publisher,
        id: plugin_id,
        version,
        weave,
        name,
        description,
        license,
        requires,
        capabilities,
        components,
        types,
        state_manifest,
        provenance,
        static_build,
    };
    (Some(manifest), out)
}

/// A set found on disk: its directory and what its manifest says.
#[derive(Clone, Debug)]
pub struct FoundSet {
    pub dir: PathBuf,
    pub manifest: Option<Manifest>,
    pub findings: Vec<Finding>,
}

impl FoundSet {
    /// Read `<dir>/weave-plugin.toml`.
    pub fn read(dir: &Path, policy: Policy) -> FoundSet {
        let file = dir.join(FILE_NAME);
        match std::fs::read_to_string(&file) {
            Ok(text) => {
                let (manifest, findings) = parse(&text, policy);
                FoundSet { dir: dir.to_path_buf(), manifest, findings }
            }
            Err(e) => FoundSet {
                dir: dir.to_path_buf(),
                manifest: None,
                findings: vec![finding(
                    "WL300",
                    Severity::Error,
                    "",
                    &file.display().to_string(),
                    e.to_string(),
                )],
            },
        }
    }

    /// The set's full id (`publisher/id`), or its folder's name when the
    /// manifest did not read.
    pub fn id(&self) -> String {
        self.manifest.as_ref().map(|m| m.full_id()).unwrap_or_else(|| {
            self.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        })
    }
}

/// Every set under *roots*: a root that holds a manifest is a set, and so
/// is each directory directly inside a root that holds one. Sorted by
/// directory, each set once.
pub fn discover(roots: &[PathBuf], policy: Policy) -> Vec<FoundSet> {
    let mut dirs: BTreeMap<PathBuf, ()> = BTreeMap::new();
    for root in roots {
        if root.join(FILE_NAME).is_file() {
            dirs.insert(root.canonicalize().unwrap_or_else(|_| root.clone()), ());
            continue;
        }
        let Ok(entries) = std::fs::read_dir(root) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if path.is_dir()
                && !name.to_string_lossy().starts_with(['.', '_'])
                && path.join(FILE_NAME).is_file()
            {
                dirs.insert(path.canonicalize().unwrap_or(path), ());
            }
        }
    }
    dirs.into_keys().map(|d| FoundSet::read(&d, policy)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const VEIL: &str = r#"
[plugin]
id = "veil"
version = "0.2.0"
weave = ">=0.1, <0.2"
license = "LGPL-3.0-only"
requires = ["weave.numpy >=0.1"]

[capabilities]
fs = ["$PLUGIN_DATA", "$PROJECT"]
net = ["refractiveindex.info"]
threads = true

[[component]]
id = "veil.kernels"
provider = "native"
crate = "veil-kernels"
contract = "weave-node 1.0"
nodes = ["veil.solve"]

[[component]]
id = "veil.ui"
provider = "python"
module = "veil"
contract = "weave-node 1.0"

[types]
veil_spectra = { schema = "schemas/spectra.json", arrow = ["wavelengths", "channels.*"] }

[lint]
state_manifest = "weave_lint/node_state_manifest.json"
"#;

    #[test]
    fn a_manifest_reads_whole() {
        let (m, findings) = parse(VEIL, Policy::default());
        let rules: Vec<&str> = findings.iter().map(|f| f.rule.as_str()).collect();
        assert_eq!(rules, ["WL324"], "a 1.0 manifest says only that it names no publisher: {findings:?}");
        let m = m.unwrap();
        assert_eq!((m.id.as_str(), m.version.to_string().as_str()), ("veil", "0.2.0"));
        assert_eq!((m.publisher.as_str(), m.full_id().as_str()), ("local", "local/veil"));
        assert!(m.weave.matches(&Version::new(0, 1, 0)) && !m.weave.matches(&Version::new(0, 2, 0)));
        assert_eq!(m.requires[0].id, "weave.numpy");
        assert!(m.capabilities.threads && m.capabilities.net.contains("refractiveindex.info"));
        assert_eq!(m.components.len(), 2);
        assert_eq!(m.components[0].provider, ProviderKind::Native);
        assert_eq!(m.components[1].module.as_deref(), Some("veil"));
        assert_eq!(m.types[0].arrow, ["wavelengths", "channels.*"]);
        assert_eq!(m.state_manifest.as_deref(), Some("weave_lint/node_state_manifest.json"));
        assert_eq!(m.format.to_string(), "weave-plugin 1.0");
    }

    #[test]
    fn a_1_1_manifest_names_its_publisher() {
        let drafts = Policy { drafts: true };
        let v11 = format!(
            "format = \"weave-plugin 1.1\"\n{}",
            VEIL.replace("[plugin]\n", "[plugin]\npublisher = \"acme\"\n")
        );
        let (m, findings) = parse(&v11, drafts);
        assert!(findings.is_empty(), "{findings:?}");
        let m = m.unwrap();
        assert_eq!(m.full_id(), "acme/veil");
        assert_eq!(m.to_json()["full_id"], "acme/veil");
        // 1.1 requires it, and checks it is an id.
        let missing = parse(&v11.replace("publisher = \"acme\"\n", ""), drafts).1;
        assert!(missing.iter().any(|f| f.rule == "WL302" && f.message.contains("publisher")), "{missing:?}");
        let bad = parse(&v11.replace("\"acme\"", "\"Acme Inc\""), drafts).1;
        assert!(bad.iter().any(|f| f.rule == "WL303" && f.location == "plugin.publisher"), "{bad:?}");
        // In 1.0 the key is unknown; a requirement may name a publisher.
        let early =
            parse(&VEIL.replace("[plugin]\n", "[plugin]\npublisher = \"acme\"\n"), Policy::default()).1;
        assert!(early.iter().any(|f| f.rule == "WL301" && f.location == "plugin.publisher"), "{early:?}");
        assert_eq!(parse_requirement("weave/veil >=0.2").unwrap().id, "weave/veil");
        assert!(parse_requirement("weave/Veil").is_err());
        // 1.1 is stable: it reads without drafts, and its draft no longer binds.
        assert!(parse(&v11, Policy::default()).1.is_empty());
        let draft = v11.replace("weave-plugin 1.1", "weave-plugin 1.1-draft");
        assert!(parse(&draft, drafts).1.iter().any(|f| f.rule == "WL300"));
    }

    #[test]
    fn mistakes_are_findings_that_name_the_key() {
        let text = VEIL
            .replace("id = \"veil.ui\"", "id = \"silk.ui\"")
            .replace("version = \"0.2.0\"", "version = \"two\"\nauthor = \"me\"")
            .replace("provider = \"python\"", "provider = \"cobol\"");
        let (m, findings) = parse(&text, Policy::default());
        assert!(m.is_none());
        let rules: Vec<(&str, &str)> =
            findings.iter().map(|f| (f.rule.as_str(), f.location.as_str())).collect();
        assert!(rules.contains(&("WL304", "plugin.version")), "{rules:?}");
        assert!(rules.contains(&("WL301", "plugin.author")), "{rules:?}");
        assert!(rules.contains(&("WL309", "component[1].id")), "{rules:?}");
        assert!(rules.contains(&("WL310", "component[1].provider")), "{rules:?}");
        assert!(findings.iter().all(|f| f.plugin == "veil"));
        let newer = parse(&format!("format = \"weave-plugin 2.0\"\n{VEIL}"), Policy::default()).1;
        assert!(
            newer.iter().any(|f| f.rule == "WL300" && f.message.contains("weave-plugin 2.0")),
            "{newer:?}"
        );
        assert_eq!(parse("[plugin", Policy::default()).1[0].rule, "WL300");
    }

    #[test]
    fn requirements_and_ids() {
        assert!(is_id("veil") && is_id("weave.numpy") && is_id("org.example.my_set2"));
        assert!(!is_id("Veil") && !is_id("veil.") && !is_id("2d") && !is_id("a-b"));
        let r = parse_requirement("weave.numpy >=1, <2").unwrap();
        assert!(r.versions.matches(&Version::new(1, 4, 0)) && !r.versions.matches(&Version::new(2, 0, 0)));
        assert!(parse_requirement("silk").unwrap().versions.matches(&Version::new(9, 9, 9)));
        assert!(parse_requirement("Silk").is_err());
    }

    /// `VEIL` with a `[build]` section appended at the end.
    fn with_build(body: &str) -> String {
        format!("{VEIL}\n{body}\n")
    }

    /// Whether *findings* hold nothing but the 1.0 `WL324` notice: a
    /// `[build]` section adds no warning and no error.
    fn only_info(findings: &[Finding]) -> bool {
        findings.iter().all(|f| f.rule == "WL324")
    }

    #[test]
    fn a_build_static_section_names_the_crate_to_link() {
        let text = with_build("[build.static]\npath = \"crates/veil-kernels\"\ncrate = \"veil-kernels\"");
        let (m, findings) = parse(&text, Policy::default());
        assert!(only_info(&findings), "{findings:?}");
        let m = m.unwrap();
        let build = m.static_build.clone().unwrap();
        assert_eq!(
            (build.path.as_str(), build.crate_name.as_deref()),
            ("crates/veil-kernels", Some("veil-kernels"))
        );
        assert_eq!(
            m.to_json()["build"],
            json!({ "static": { "crate": "veil-kernels", "path": "crates/veil-kernels" } })
        );
        // `crate` is optional: Cargo.toml's `[package].name` is the default.
        let flat = with_build("[build]\nstatic = { path = \"crates/veil-kernels\" }");
        let (m, findings) = parse(&flat, Policy::default());
        assert!(only_info(&findings), "{findings:?}");
        let m = m.unwrap();
        assert_eq!(
            m.static_build,
            Some(StaticBuild { crate_name: None, path: "crates/veil-kernels".into() })
        );
        assert_eq!(
            m.to_json()["build"],
            json!({ "static": { "crate": null, "path": "crates/veil-kernels" } })
        );
        // A set with no [build] reads as before, and says so in its JSON.
        let (m, findings) = parse(VEIL, Policy::default());
        assert!(only_info(&findings), "{findings:?}");
        assert_eq!(m.unwrap().to_json()["build"], J::Null);
    }

    #[test]
    fn a_build_static_section_needs_a_path() {
        let missing = with_build("[build.static]\ncrate = \"veil-kernels\"");
        let (m, findings) = parse(&missing, Policy::default());
        assert!(m.is_none(), "{findings:?}");
        assert!(findings.iter().any(|f| f.rule == "WL302" && f.severity == Severity::Error), "{findings:?}");
        // A path of blanks names no crate directory either.
        for empty in ["", "  "] {
            let text = with_build(&format!("[build.static]\npath = \"{empty}\""));
            let (m, findings) = parse(&text, Policy::default());
            assert!(m.is_none(), "{findings:?}");
            let bad = findings.iter().find(|f| f.location == "build.static.path").expect("{findings:?}");
            assert_eq!((bad.rule.as_str(), bad.severity), ("WL302", Severity::Error), "{findings:?}");
        }
        let blank_crate = with_build("[build.static]\npath = \"crates/veil\"\ncrate = \" \"");
        let (m, findings) = parse(&blank_crate, Policy::default());
        assert!(m.is_none(), "{findings:?}");
        assert!(
            findings.iter().any(|f| f.rule == "WL302" && f.location == "build.static.crate"),
            "{findings:?}"
        );
    }

    #[test]
    fn a_build_section_that_is_not_a_table_is_refused() {
        for (text, at) in [
            (format!("build = \"later\"\n{VEIL}"), "build"),
            (with_build("[build]\nstatic = \"later\""), "build.static"),
            (with_build("[build.static]\npath = 3"), "build.static.path"),
            (with_build("[build.static]\npath = \"crates/veil\"\ncrate = 3"), "build.static.crate"),
        ] {
            let (m, findings) = parse(&text, Policy::default());
            assert!(m.is_none(), "{at}: {findings:?}");
            let bad =
                findings.iter().find(|f| f.location == at).unwrap_or_else(|| panic!("{at}: {findings:?}"));
            assert_eq!((bad.rule.as_str(), bad.severity), ("WL302", Severity::Error), "{findings:?}");
        }
    }

    #[test]
    fn an_unknown_key_in_build_warns_and_still_reads() {
        let text =
            with_build("[build]\nnote = \"hi\"\n\n[build.static]\npath = \"crates/veil\"\nextra = true");
        let (m, findings) = parse(&text, Policy::default());
        let warned: Vec<(&str, &str)> = findings
            .iter()
            .filter(|f| f.rule == "WL301")
            .map(|f| (f.location.as_str(), f.severity.name()))
            .collect();
        assert_eq!(warned, [("build.note", "warning"), ("build.static.extra", "warning")], "{findings:?}");
        assert!(!findings.iter().any(|f| f.severity == Severity::Error), "{findings:?}");
        let m = m.unwrap_or_else(|| panic!("{findings:?}"));
        assert_eq!(m.static_build, Some(StaticBuild { crate_name: None, path: "crates/veil".into() }));
    }
}

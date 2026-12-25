// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-plugin.toml`, read (`weave-plugin 1.0`, and `1.1`, which
//! adds `[plugin] publisher`: a set's full id is `publisher/id`, D1).
//!
//! The reader is lenient where the format may grow and strict where a
//! mistake would load the wrong thing: an unknown key is a warning
//! (`WL301`), a missing or ill-typed required key, an id that is not an id
//! or a version that is not semver is an error, and the set is refused.
//!
//! Reading runs in two passes. `RawManifest` is the document as written:
//! `serde` fills a `Raw` for each key, so "absent" and "written as another
//! type" stay apart instead of arriving as some other crate's error text.
//! `validate` then reads those values in document order and decides, which is
//! the only place a rule is applied.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use semver::{Version, VersionReq};
use serde::{Deserialize, Deserializer};
use serde_json::{Value as J, json};
use weave_contracts::{ContractRef, Policy};
use weave_lint::{Finding, Severity};

use crate::capability::Capabilities;
#[cfg(test)]
use crate::ui::CONTRACT as UI_CONTRACT;
use crate::ui::UiDeclaration;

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
    /// One process shared by the set for its lifetime.
    pub service: bool,
    /// Literal arguments appended to the process command.
    pub args: Vec<String>,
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

/// A port type the set registers (`[[port_type]]`, `weave-plugin 1.3`).
#[derive(Clone, Debug, PartialEq)]
pub struct PortTypeDecl {
    pub name: String,
    pub base: Option<String>,
    pub description: Option<String>,
    pub encoding: Option<String>,
    pub required_keys: Vec<String>,
    pub schema: Option<String>,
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
    pub rpc: Option<String>,
    pub calls: Vec<String>,
    pub ui: Option<UiDeclaration>,
    pub requires: Vec<Requirement>,
    pub capabilities: Capabilities,
    pub components: Vec<Component>,
    pub types: Vec<TypeDecl>,
    /// `[[port_type]]` (`weave-plugin 1.3`): types the host registers on load.
    pub port_types: Vec<PortTypeDecl>,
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
            "rpc": self.rpc,
            "calls": self.calls,
            "ui": self.ui,
            "requires": self.requires.iter().map(|r| json!({"id": r.id, "versions": r.versions.to_string()}))
                .collect::<Vec<_>>(),
            "capabilities": self.capabilities.to_json(),
            "components": self.components.iter().map(|c| json!({
                "id": c.id, "provider": c.provider.as_str(), "crate": c.crate_name, "path": c.path,
                "module": c.module, "contract": c.contract.to_string(), "nodes": c.nodes, "sha256": c.sha256,
                "mode": c.service.then_some("service"), "args": c.args,
            })).collect::<Vec<_>>(),
            "types": self.types.iter().map(|t| json!({
                "name": t.name, "schema": t.schema, "arrow": t.arrow, "base": t.base, "description": t.description,
            })).collect::<Vec<_>>(),
            "port_types": self.port_types.iter().map(|t| json!({
                "name": t.name, "base": t.base, "description": t.description,
                "encoding": t.encoding, "required_keys": t.required_keys, "schema": t.schema,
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
    ("WL326", Severity::Error, "an invalid, reserved, or duplicate RPC namespace"),
    ("WL327", Severity::Error, "the release catalog pairing is incompatible"),
    ("WL328", Severity::Warning, "a native UI surface or control uses its fallback"),
    ("WL329", Severity::Error, "an unsupported UI contract or missing RPC binding"),
    (
        "WL330",
        Severity::Error,
        "a port type declaration is invalid, or a port type collides with another type",
    ),
    ("WL331", Severity::Warning, "a file in icons/ that Weave does not load"),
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

/// A key of the document: absent, written as another type, or read.
///
/// `serde` would fold the last two into one failure. A manifest has to tell
/// them apart: "there is no `version`" and "`version = 2`" are two different
/// mistakes, and `WL302` names each of them its own way -- which type was
/// written comes from `Written`, not from the value.
enum Raw<T> {
    Missing,
    Wrong,
    Value(T),
}

// A derive would ask every `T` to be `Default`; a key that is absent is the
// same whatever the key's type is.
#[allow(clippy::derivable_impls)]
impl<T> Default for Raw<T> {
    fn default() -> Self {
        Raw::Missing
    }
}

impl<T> Raw<T> {
    /// The value, when the key was written as its type.
    fn value(&self) -> Option<&T> {
        match self {
            Raw::Value(value) => Some(value),
            Raw::Missing | Raw::Wrong => None,
        }
    }
}

/// Read a key as its type, and keep "it is there, as another type" apart.
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Raw<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let written = toml::Value::deserialize(deserializer)?;
        Ok(match T::deserialize(written) {
            Ok(value) => Raw::Value(value),
            Err(_) => Raw::Wrong,
        })
    }
}

/// `weave-plugin.toml`, as written.
#[derive(Default, Deserialize)]
struct RawManifest {
    #[serde(default)]
    format: Raw<String>,
    #[serde(default)]
    plugin: Raw<RawPlugin>,
    #[serde(default)]
    capabilities: Raw<toml::Table>,
    #[serde(default)]
    ui: Raw<RawUi>,
    #[serde(default)]
    component: Raw<Vec<Raw<RawComponent>>>,
    #[serde(default)]
    types: Raw<BTreeMap<String, Raw<RawType>>>,
    #[serde(default)]
    port_type: Raw<Vec<Raw<RawPortType>>>,
    #[serde(default)]
    build: Raw<RawBuild>,
    #[serde(default)]
    lint: Raw<RawLint>,
    /// Not a key the reader reads: a set may record anything here, and it is
    /// copied to the load report as written.
    #[serde(default)]
    provenance: Option<toml::Value>,
    /// The document's keys and value types: what `WL301` and `WL302` name.
    #[serde(skip)]
    written: Written,
}

impl RawManifest {
    /// The document as written: `serde` for the values, one pass of its own
    /// for the keys and their types.
    fn read(table: &toml::Table) -> Result<RawManifest, toml::de::Error> {
        let mut raw: RawManifest = toml::Value::Table(table.clone()).try_into()?;
        raw.written = Written::read(table);
        Ok(raw)
    }
}

/// `[plugin]`.
#[derive(Default, Deserialize)]
struct RawPlugin {
    #[serde(default)]
    publisher: Raw<String>,
    #[serde(default)]
    id: Raw<String>,
    #[serde(default)]
    version: Raw<String>,
    #[serde(default)]
    weave: Raw<String>,
    #[serde(default)]
    name: Raw<String>,
    #[serde(default)]
    description: Raw<String>,
    #[serde(default)]
    license: Raw<String>,
    #[serde(default)]
    rpc: Raw<String>,
    #[serde(default)]
    calls: Raw<Vec<Raw<String>>>,
    #[serde(default)]
    requires: Raw<Vec<Raw<String>>>,
}

#[derive(Deserialize)]
struct RawUi {
    #[serde(default)]
    contract: Raw<String>,
    #[serde(default)]
    surfaces: Raw<Vec<Raw<String>>>,
    #[serde(default)]
    controls: Raw<Vec<Raw<String>>>,
}

/// One `[[component]]`.
#[derive(Default, Deserialize)]
struct RawComponent {
    #[serde(default)]
    id: Raw<String>,
    #[serde(default)]
    provider: Raw<String>,
    #[serde(default)]
    mode: Raw<String>,
    #[serde(default)]
    args: Raw<Vec<Raw<String>>>,
    #[serde(default, rename = "crate")]
    crate_name: Raw<String>,
    #[serde(default)]
    path: Raw<String>,
    #[serde(default)]
    module: Raw<String>,
    #[serde(default)]
    contract: Raw<String>,
    #[serde(default)]
    nodes: Raw<Vec<Raw<String>>>,
    #[serde(default)]
    sha256: Raw<String>,
}

/// One `[types.<name>]`.
#[derive(Default, Deserialize)]
struct RawType {
    #[serde(default)]
    schema: Raw<String>,
    #[serde(default)]
    arrow: Raw<Vec<Raw<String>>>,
    #[serde(default)]
    base: Raw<String>,
    #[serde(default)]
    description: Raw<String>,
}

/// One `[[port_type]]` (`weave-plugin 1.3`).
#[derive(Default, Deserialize)]
struct RawPortType {
    #[serde(default)]
    name: Raw<String>,
    #[serde(default)]
    base: Raw<String>,
    #[serde(default)]
    description: Raw<String>,
    #[serde(default)]
    encoding: Raw<String>,
    #[serde(default)]
    required_keys: Raw<Vec<Raw<String>>>,
    #[serde(default)]
    schema: Raw<String>,
}

/// `[build]`.
#[derive(Default, Deserialize)]
struct RawBuild {
    #[serde(default, rename = "static")]
    static_build: Raw<RawStaticBuild>,
}

/// `[build.static]`.
#[derive(Default, Deserialize)]
struct RawStaticBuild {
    #[serde(default, rename = "crate")]
    crate_name: Raw<String>,
    #[serde(default)]
    path: Raw<String>,
}

/// `[lint]`.
#[derive(Default, Deserialize)]
struct RawLint {
    #[serde(default)]
    state_manifest: Raw<String>,
}

/// The document as written, structurally: which keys each table has, and
/// which type each value is.
///
/// It is a pass of its own because `serde` cannot answer either question. It
/// reports the first unknown key, not all of them (`WL301` names each); and it
/// hands a datetime to a string as that datetime's text, so `WL302` would
/// call a date a string unless the document said otherwise.
#[derive(Default)]
struct Written {
    /// The keys of the table at a path: the root is `""`.
    keys: BTreeMap<String, Vec<String>>,
    /// The TOML type of the value at a path, list items indexed (`[0]`).
    kinds: BTreeMap<String, &'static str>,
}

impl Written {
    fn read(table: &toml::Table) -> Written {
        let mut written = Written::default();
        written.table("", table);
        written
    }

    /// Record a table's keys, and every value under it.
    fn table(&mut self, at: &str, table: &toml::Table) {
        self.keys.insert(at.to_string(), table.keys().cloned().collect());
        for (key, value) in table {
            self.value(join(at, key), value);
        }
    }

    fn value(&mut self, at: String, value: &toml::Value) {
        self.kinds.insert(at.clone(), value.type_str());
        match value {
            toml::Value::Table(inner) => self.table(&at, inner),
            toml::Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    self.value(format!("{at}[{index}]"), item);
                }
            }
            _ => {}
        }
    }

    /// The keys the table at *at* wrote.
    fn keys(&self, at: &str) -> &[String] {
        self.keys.get(at).map_or(&[], Vec::as_slice)
    }

    /// The type the value at *at* was written as, when it is there.
    fn kind(&self, at: &str) -> Option<&'static str> {
        self.kinds.get(at).copied()
    }
}

/// `plugin.publisher`: a path, or the key on its own at the root.
fn join(at: &str, key: &str) -> String {
    if at.is_empty() { key.to_string() } else { format!("{at}.{key}") }
}

/// The keys each table of the format knows. Anything else is `WL301`.
const ROOT_KEYS: &[&str] =
    &["format", "plugin", "capabilities", "component", "types", "port_type", "lint", "provenance", "build"];
const PLUGIN_KEYS: &[&str] = &["id", "version", "weave", "name", "description", "license", "requires"];
/// 1.1 adds `publisher`: in a 1.0 manifest the key is unknown, not ignored.
const PLUGIN_KEYS_V11: &[&str] =
    &["publisher", "id", "version", "weave", "name", "description", "license", "requires"];
const COMPONENT_KEYS: &[&str] = &["id", "provider", "crate", "path", "module", "contract", "nodes", "sha256"];
const TYPE_KEYS: &[&str] = &["schema", "arrow", "base", "description"];
const PORT_TYPE_KEYS: &[&str] = &["name", "base", "description", "encoding", "required_keys", "schema"];
const BUILD_KEYS: &[&str] = &["static"];
const BUILD_STATIC_KEYS: &[&str] = &["crate", "path"];
const LINT_KEYS: &[&str] = &["state_manifest"];

/// One reading of one manifest: the findings so far, whether an error has
/// refused the set, and the two things a message names -- the set whose key
/// is wrong, and the format the document claims.
struct Read<'a> {
    written: &'a Written,
    plugin: String,
    format: String,
    findings: Vec<Finding>,
    fatal: bool,
}

impl<'a> Read<'a> {
    fn new(written: &'a Written, plugin: &Raw<RawPlugin>) -> Read<'a> {
        // A finding names the set by the id the document wrote as a string: a
        // datetime is the text `serde` read it as, not one.
        let string_id = written.kind("plugin.id") == Some("string");
        let id = plugin.value().and_then(|plugin| plugin.id.value()).filter(|_| string_id);
        let format = "weave-plugin 1.0".to_string();
        Read { plugin: id.cloned().unwrap_or_default(), written, format, findings: Vec::new(), fatal: false }
    }

    fn error(&mut self, rule: &str, location: &str, message: impl Into<String>) {
        self.fatal = true;
        self.findings.push(finding(rule, Severity::Error, &self.plugin, location, message));
    }

    fn warn(&mut self, rule: &str, location: &str, message: impl Into<String>) {
        self.findings.push(finding(rule, Severity::Warning, &self.plugin, location, message));
    }

    /// `WL301` for every key of a table that is not one the format knows.
    fn unknown(&mut self, table: &str, known: &[&str]) {
        let written = self.written;
        for key in written.keys(table) {
            if known.contains(&key.as_str()) {
                continue;
            }
            let at = join(table, key);
            let message = format!("unknown key {key:?} (in {})", self.format);
            self.warn("WL301", &at, message);
        }
    }

    /// The type the key at *at* was written as, as a finding names it.
    fn kind(&self, at: &str) -> Option<&'static str> {
        self.written.kind(at.strip_prefix('.').unwrap_or(at))
    }

    /// Whether the key at *at* was written as a table.
    ///
    /// `serde` reads a struct out of a list as readily as out of a table
    /// (`[1]` fills its first field), which is not a way a manifest writes
    /// one: a table-shaped key is checked against the document first.
    fn is_table(&self, at: &str) -> bool {
        self.kind(at) == Some("table")
    }

    /// One string key: its value, or the finding that says what is wrong.
    fn str(&mut self, raw: &Raw<String>, key: &str, location: &str, required: bool) -> Option<String> {
        let at = format!("{location}.{key}");
        // A datetime is read as its text, but it is not the string it looks
        // like: the document says which one this key is.
        if self.kind(&at) == Some("datetime") {
            self.error("WL302", &at, format!("{key} is a string, not datetime"));
            return None;
        }
        match raw {
            Raw::Value(value) => Some(value.clone()),
            Raw::Wrong => {
                let written = self.kind(&at).unwrap_or("another type").to_string();
                self.error("WL302", &at, format!("{key} is a string, not {written}"));
                None
            }
            Raw::Missing if required => {
                let message = format!("{location} needs {key:?}");
                self.error("WL302", location, message);
                None
            }
            Raw::Missing => None,
        }
    }

    /// A list of strings, one finding per item that is not one.
    fn strings(&mut self, raw: &Raw<Vec<Raw<String>>>, key: &str, location: &str) -> Vec<String> {
        match raw {
            Raw::Missing => Vec::new(),
            Raw::Wrong => {
                let message = format!("{key} is a list of strings");
                self.error("WL302", &format!("{location}.{key}"), message);
                Vec::new()
            }
            Raw::Value(items) => {
                let mut out = Vec::new();
                for (index, item) in items.iter().enumerate() {
                    let at = format!("{location}.{key}[{index}]");
                    match item {
                        Raw::Value(value) if self.kind(&at) != Some("datetime") => out.push(value.clone()),
                        _ => self.error("WL302", &at, "a list of strings"),
                    }
                }
                out
            }
        }
    }
}

/// Read a manifest's text. Returns the manifest if it has no error, and
/// every finding either way.
pub fn parse(text: &str, policy: Policy) -> (Option<Manifest>, Vec<Finding>) {
    let table: toml::Table = match text.parse() {
        Ok(table) => table,
        Err(e) => return (None, vec![unreadable(e)]),
    };
    match RawManifest::read(&table) {
        Ok(raw) => validate(&raw, policy),
        Err(e) => (None, vec![unreadable(e)]),
    }
}

/// `WL300`: the document is not a manifest this reader can even hold.
fn unreadable(error: toml::de::Error) -> Finding {
    finding("WL300", Severity::Error, "", FILE_NAME, format!("not TOML: {error}"))
}

/// What `[plugin]` says.
struct PluginIr {
    publisher: String,
    id: String,
    version: Option<Version>,
    weave: Option<VersionReq>,
    requires: Vec<Requirement>,
    name: Option<String>,
    description: Option<String>,
    license: Option<String>,
    rpc: Option<String>,
    calls: Vec<String>,
}

/// Everything a manifest says, read from what it wrote: the manifest when no
/// error refused it, and the findings either way.
fn validate(raw: &RawManifest, policy: Policy) -> (Option<Manifest>, Vec<Finding>) {
    let mut read = Read::new(&raw.written, &raw.plugin);
    let format = read_format(&mut read, raw, policy);
    let m5 = format.minor >= 2;
    let v13 = format.contract == "weave-plugin" && format.minor >= 3;
    let mut keys = ROOT_KEYS.to_vec();
    if m5 {
        keys.push("ui");
    }
    if !v13 {
        keys.retain(|key| *key != "port_type");
    }
    read.unknown("", &keys);
    let plugin = read_plugin(&mut read, raw, &format);
    let capabilities = read_capabilities(&mut read, raw, m5);
    let components = read_components(&mut read, raw, &plugin.id, m5);
    let ui = if m5 { read_ui(&mut read, &raw.ui, plugin.rpc.is_some(), policy) } else { None };
    if plugin.rpc.is_some() && !components.iter().any(|component| component.service) {
        read.error("WL326", "plugin.rpc", "an RPC namespace needs a service component");
    }
    let types = read_types(&mut read, raw);
    let port_types = read_port_types(&mut read, raw, v13);
    let static_build = read_build(&mut read, raw);
    let state_manifest = read_lint(&mut read, raw);
    let provenance = raw.provenance.as_ref().map(to_json);
    if read.fatal {
        return (None, read.findings);
    }
    let (Some(version), Some(weave)) = (plugin.version, plugin.weave) else {
        return (None, read.findings);
    };
    let manifest = Manifest {
        format,
        publisher: plugin.publisher,
        id: plugin.id,
        version,
        weave,
        name: plugin.name,
        description: plugin.description,
        license: plugin.license,
        rpc: plugin.rpc,
        calls: plugin.calls,
        ui,
        requires: plugin.requires,
        capabilities,
        components,
        types,
        port_types,
        state_manifest,
        provenance,
        static_build,
    };
    (Some(manifest), read.findings)
}

fn read_ui(
    read: &mut Read<'_>,
    raw: &Raw<RawUi>,
    has_namespace: bool,
    policy: Policy,
) -> Option<UiDeclaration> {
    let ui = match raw {
        Raw::Missing => return None,
        Raw::Value(ui) if read.is_table("ui") => ui,
        _ => {
            read.error("WL302", "ui", "[ui] is a table");
            return None;
        }
    };
    read.unknown("ui", &["contract", "surfaces", "controls"]);
    let contract = read.str(&ui.contract, "contract", "ui", true)?;
    if let Err(e) = weave_contracts::agent_ui::bind_contract(&contract, policy) {
        read.error(e.rule, "ui.contract", e.message);
    }
    if !has_namespace {
        read.error("WL329", "ui.contract", "a UI declaration requires the set's plugin.rpc namespace");
    }
    let surfaces = read.strings(&ui.surfaces, "surfaces", "ui");
    let controls = read.strings(&ui.controls, "controls", "ui");
    for (key, values) in [("surfaces", &surfaces), ("controls", &controls)] {
        let mut seen = BTreeSet::new();
        for value in values {
            if value.is_empty() || !seen.insert(value) {
                read.error("WL302", &format!("ui.{key}"), format!("invalid or repeated kind {value:?}"));
            }
        }
    }
    Some(UiDeclaration { contract, surfaces, controls })
}
/// The format the document claims: reading it first is what tells the 1.1
/// keys from the 1.0 ones.
fn read_format(read: &mut Read<'_>, raw: &RawManifest, policy: Policy) -> ContractRef {
    let format = match read.str(&raw.format, "format", "", false) {
        None => ContractRef::new("weave-plugin", 1, 0),
        Some(text) => match text.parse::<ContractRef>() {
            Ok(format) => format,
            Err(e) => {
                read.error("WL300", "format", e.message);
                ContractRef::new("weave-plugin", 1, 0)
            }
        },
    };
    if format.contract != "weave-plugin" {
        read.error("WL300", "format", format!("{format} is not a plugin manifest format"));
    } else if let Err(e) = weave_contracts::bind(&format, policy) {
        read.error("WL300", "format", e.message);
    }
    read.format = format.to_string();
    format
}

fn read_plugin(read: &mut Read<'_>, raw: &RawManifest, format: &ContractRef) -> PluginIr {
    // 1.1 adds [plugin] publisher.
    let names_publisher = format.contract == "weave-plugin" && (format.major, format.minor) >= (1, 1);
    let empty = RawPlugin::default();
    let plugin = match raw.plugin.value().filter(|_| read.is_table("plugin")) {
        Some(plugin) => plugin,
        None => {
            read.error("WL302", "plugin", "a manifest has a [plugin] table");
            &empty
        }
    };
    let m5 = format.minor >= 2;
    let mut keys = if names_publisher { PLUGIN_KEYS_V11 } else { PLUGIN_KEYS }.to_vec();
    if m5 {
        keys.extend(["rpc", "calls"]);
    }
    read.unknown("plugin", &keys);
    let publisher = read_publisher(read, plugin, names_publisher);
    let id = read.str(&plugin.id, "id", "plugin", true).unwrap_or_default();
    if !id.is_empty() && !is_id(&id) {
        read.error(
            "WL303",
            "plugin.id",
            format!("{id:?} is not a set id (lower-case dotted segments, as \"veil\" or \"weave.numpy\")"),
        );
    }
    let version =
        read.str(&plugin.version, "version", "plugin", true).and_then(|v| match Version::parse(&v) {
            Ok(version) => Some(version),
            Err(e) => {
                read.error("WL304", "plugin.version", format!("{v:?} is not a semver version: {e}"));
                None
            }
        });
    let weave = read.str(&plugin.weave, "weave", "plugin", true).and_then(|v| match parse_range(&v) {
        Ok(range) => Some(range),
        Err(e) => {
            read.error("WL304", "plugin.weave", e);
            None
        }
    });
    let requires = read_requires(read, plugin, &publisher, &id);
    let rpc = if m5 { read.str(&plugin.rpc, "rpc", "plugin", false) } else { None };
    let calls = if m5 { read.strings(&plugin.calls, "calls", "plugin") } else { Vec::new() };
    if let Some(namespace) = rpc.as_deref().filter(|namespace| !is_rpc_namespace(namespace)) {
        read.error("WL326", "plugin.rpc", format!("invalid RPC namespace {namespace:?}"));
    }
    let mut seen = BTreeSet::new();
    for namespace in &calls {
        if !is_rpc_namespace(namespace) || !seen.insert(namespace) {
            read.error("WL326", "plugin.calls", format!("invalid or repeated RPC namespace {namespace:?}"));
        }
    }
    PluginIr {
        publisher,
        id,
        version,
        weave,
        requires,
        rpc,
        calls,
        name: read.str(&plugin.name, "name", "plugin", false),
        description: read.str(&plugin.description, "description", "plugin", false),
        license: read.str(&plugin.license, "license", "plugin", false),
    }
}

pub fn is_rpc_namespace(name: &str) -> bool {
    name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-'))
}

/// `[plugin] publisher`: `weave-plugin 1.1` requires it, and a 1.0 set has
/// none, so it loads as `local/<id>` (`WL324`).
fn read_publisher(read: &mut Read<'_>, plugin: &RawPlugin, names_publisher: bool) -> String {
    if !names_publisher {
        let (format, id) = (read.format.clone(), read.plugin.clone());
        let message = format!("{format} names no publisher: the set loads as {LOCAL_PUBLISHER}/{id}");
        read.findings.push(finding("WL324", Severity::Info, &id, "plugin", message));
        return LOCAL_PUBLISHER.to_string();
    }
    let publisher = read.str(&plugin.publisher, "publisher", "plugin", true).unwrap_or_default();
    if !publisher.is_empty() && !is_id(&publisher) {
        read.error(
            "WL303",
            "plugin.publisher",
            format!("{publisher:?} is not a publisher id (lower-case dotted segments, as \"acme\")"),
        );
    }
    publisher
}

/// `[plugin] requires`: the sets this one needs, none of them itself.
fn read_requires(read: &mut Read<'_>, plugin: &RawPlugin, publisher: &str, id: &str) -> Vec<Requirement> {
    let mut requires = Vec::new();
    let written = read.strings(&plugin.requires, "requires", "plugin");
    for (at, text) in written.into_iter().enumerate() {
        match parse_requirement(&text) {
            Ok(requirement) if requirement.id == id || requirement.id == full_id(publisher, id) => {
                read.error("WL307", &format!("plugin.requires[{at}]"), "a set cannot require itself")
            }
            Ok(requirement) => requires.push(requirement),
            Err(e) => read.error("WL304", &format!("plugin.requires[{at}]"), e),
        }
    }
    requires
}

fn read_capabilities(read: &mut Read<'_>, raw: &RawManifest, m5: bool) -> Capabilities {
    let table = match &raw.capabilities {
        Raw::Missing => return Capabilities::default(),
        Raw::Value(table) if read.is_table("capabilities") => table,
        _ => {
            read.error("WL302", "capabilities", "[capabilities] is a table");
            return Capabilities::default();
        }
    };
    let mut table = table.clone();
    if !m5 && table.remove("control").is_some() {
        read.warn("WL313", "capabilities.control", "scoped control requires weave-plugin 1.2");
    }
    let (capabilities, problems) = Capabilities::from_json(&to_json(&toml::Value::Table(table)));
    for (location, rule, message) in problems {
        if rule == "WL313" {
            read.warn(rule, &format!("capabilities.{location}"), message);
        } else {
            read.error(rule, &format!("capabilities.{location}"), message);
        }
    }
    capabilities
}

/// `[[component]]`: a set has at least one, each with a provider and the
/// artefact that provider runs.
fn read_components(read: &mut Read<'_>, raw: &RawManifest, set: &str, m5: bool) -> Vec<Component> {
    let none = Vec::new();
    let items = match &raw.component {
        Raw::Value(items) if !items.is_empty() => items,
        Raw::Value(_) | Raw::Missing => {
            read.error("WL302", "component", "a set has at least one [[component]]");
            &none
        }
        Raw::Wrong => {
            read.error("WL302", "component", "[[component]] is an array of tables");
            &none
        }
    };
    let mut components = Vec::new();
    let mut seen = BTreeSet::new();
    for (at, item) in items.iter().enumerate() {
        let location = format!("component[{at}]");
        let Some(component) = item.value().filter(|_| read.is_table(&location)) else {
            read.error("WL302", &location, "a component is a table");
            continue;
        };
        if let Some(component) = read_component(read, component, set, &location, &mut seen, m5) {
            components.push(component);
        }
    }
    if components.iter().filter(|component| component.service).count() > 1 {
        read.error("WL310", "component", "a plugin set can declare only one service component");
    }
    components
}

/// One component: its id, its provider, and the key that provider needs.
fn read_component(
    read: &mut Read<'_>,
    component: &RawComponent,
    set: &str,
    location: &str,
    seen: &mut BTreeSet<String>,
    m5: bool,
) -> Option<Component> {
    let mut keys = COMPONENT_KEYS.to_vec();
    if m5 {
        keys.extend(["mode", "args"]);
    }
    read.unknown(location, &keys);
    let id = read.str(&component.id, "id", location, true).unwrap_or_default();
    if !id.is_empty() {
        let inside = id.strip_prefix(set).and_then(|rest| rest.strip_prefix('.')).is_some_and(is_id);
        if !inside {
            let message = format!("{id:?} is not under the set's id ({set}.<name>)");
            read.error("WL309", &format!("{location}.id"), message);
        } else if !seen.insert(id.clone()) {
            read.error("WL309", &format!("{location}.id"), format!("{id:?} is used twice"));
        }
    }
    let provider =
        read.str(&component.provider, "provider", location, true).and_then(|text| match ProviderKind::parse(
            &text,
        ) {
            Some(kind) => Some(kind),
            None => {
                let message = format!("{text:?} is not a provider (native, wasm, python, process)");
                read.error("WL310", &format!("{location}.provider"), message);
                None
            }
        });
    let crate_name = read.str(&component.crate_name, "crate", location, false);
    let path = read.str(&component.path, "path", location, false);
    let module = read.str(&component.module, "module", location, false);
    if let (Some(key), Some(provider)) = (artefact_key(provider, &crate_name, &path, &module), provider) {
        let message = format!("a {} component needs {key}", provider.as_str());
        read.error("WL310", location, message);
    }
    let contract = read.str(&component.contract, "contract", location, true).and_then(|text| match text
        .parse::<ContractRef>(
    ) {
        Ok(contract) if contract.contract == "weave-node" => Some(contract),
        Ok(contract) => {
            let message = format!("{contract}: a component is built against weave-node");
            read.error("WL401", &format!("{location}.contract"), message);
            None
        }
        Err(e) => {
            read.error(e.rule, &format!("{location}.contract"), e.message);
            None
        }
    });
    let nodes = read.strings(&component.nodes, "nodes", location);
    let sha256 = read.str(&component.sha256, "sha256", location, false);
    if let Some(digest) = &sha256
        && (digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
    {
        read.error("WL312", &format!("{location}.sha256"), "a lower-case hex SHA-256");
    }
    // A component missing its provider or contract is not loaded, but every
    // finding above is the caller's either way.
    let provider = provider?;
    let contract = contract?;
    let (service, args) = if m5 {
        read_process_options(read, component, location, provider, &contract)
    } else {
        (false, Vec::new())
    };
    Some(Component { id, provider, service, args, crate_name, path, module, contract, nodes, sha256 })
}

fn read_process_options(
    read: &mut Read<'_>,
    raw: &RawComponent,
    location: &str,
    provider: ProviderKind,
    contract: &ContractRef,
) -> (bool, Vec<String>) {
    let mode = read.str(&raw.mode, "mode", location, false);
    let args = read.strings(&raw.args, "args", location);
    let service = match mode.as_deref() {
        Some("service")
            if provider == ProviderKind::Process
                && (contract.major > 1 || (contract.major == 1 && contract.minor >= 4)) =>
        {
            true
        }
        Some(_) => {
            read.error(
                "WL310",
                &format!("{location}.mode"),
                "service mode requires a weave-node 1.4 or 2.0 process",
            );
            false
        }
        None => false,
    };
    if !matches!(raw.args, Raw::Missing) && provider != ProviderKind::Process {
        read.error("WL310", &format!("{location}.args"), "args are only supported on process components");
    }
    if args.iter().any(|arg| arg.contains('\0')) {
        read.error("WL302", &format!("{location}.args"), "process arguments must not contain NUL");
    }
    (service, args)
}

/// The key a component's provider cannot do without: `crate or path` for a
/// native kernel, `module` for Python, `path` for an artefact.
fn artefact_key(
    provider: Option<ProviderKind>,
    crate_name: &Option<String>,
    path: &Option<String>,
    module: &Option<String>,
) -> Option<&'static str> {
    match provider? {
        ProviderKind::Native if crate_name.is_none() && path.is_none() => Some("crate or path"),
        ProviderKind::Python if module.is_none() => Some("module"),
        ProviderKind::Wasm | ProviderKind::Process if path.is_none() => Some("path"),
        _ => None,
    }
}

fn read_types(read: &mut Read<'_>, raw: &RawManifest) -> Vec<TypeDecl> {
    let mut types = Vec::new();
    match &raw.types {
        Raw::Missing => {}
        Raw::Wrong => read.error("WL302", "types", "[types] is a table"),
        Raw::Value(decls) => {
            for (name, decl) in decls {
                let location = format!("types.{name}");
                let Some(decl) = decl.value().filter(|_| read.is_table(&location)) else {
                    read.error("WL302", &location, "a type is a table ({ schema = \"...\" })");
                    continue;
                };
                read.unknown(&location, TYPE_KEYS);
                types.push(TypeDecl {
                    name: name.clone(),
                    schema: read.str(&decl.schema, "schema", &location, false),
                    arrow: read.strings(&decl.arrow, "arrow", &location),
                    base: read.str(&decl.base, "base", &location, false),
                    description: read.str(&decl.description, "description", &location, false),
                });
            }
        }
    }
    types
}

/// `[[port_type]]` (`weave-plugin 1.3`): the port types the set registers.
fn read_port_types(read: &mut Read<'_>, raw: &RawManifest, enabled: bool) -> Vec<PortTypeDecl> {
    let mut out = Vec::new();
    if !enabled {
        return out;
    }
    let items = match &raw.port_type {
        Raw::Missing => return out,
        Raw::Wrong => {
            read.error("WL302", "port_type", "[[port_type]] is an array of tables");
            return out;
        }
        Raw::Value(items) => items,
    };
    let mut seen = BTreeSet::new();
    for (index, item) in items.iter().enumerate() {
        let location = format!("port_type[{index}]");
        let Some(decl) = item.value().filter(|_| read.is_table(&location)) else {
            read.error("WL302", &location, "a port type is a table ([[port_type]])");
            continue;
        };
        read.unknown(&location, PORT_TYPE_KEYS);
        let name = match read.str(&decl.name, "name", &location, true) {
            Some(name) => name,
            None => continue,
        };
        let valid_name = name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !valid_name {
            read.error(
                "WL330",
                &format!("{location}.name"),
                format!("{name:?} is not a port type name (lower-case, as \"okf_graph\")"),
            );
            continue;
        }
        if !seen.insert(name.to_lowercase()) {
            read.error("WL330", &format!("{location}.name"), format!("port type {name:?} is declared twice"));
            continue;
        }
        let base = read.str(&decl.base, "base", &location, false).and_then(|base| {
            let valid = base.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                && base.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            if valid {
                Some(base)
            } else {
                read.error("WL330", &format!("{location}.base"), format!("{base:?} is not a port type name"));
                None
            }
        });
        let description = read.str(&decl.description, "description", &location, false);
        let encoding = read.str(&decl.encoding, "encoding", &location, false);
        let required_keys = read.strings(&decl.required_keys, "required_keys", &location);
        let mut keys_seen = BTreeSet::new();
        for key in &required_keys {
            if key.is_empty() || !keys_seen.insert(key.as_str()) {
                read.error(
                    "WL330",
                    &format!("{location}.required_keys"),
                    format!("invalid or repeated required key {key:?}"),
                );
            }
        }
        let schema = read.str(&decl.schema, "schema", &location, false);
        out.push(PortTypeDecl { name, base, description, encoding, required_keys, schema });
    }
    out
}

/// `[build.static]`: opt-in static Rust crate source for `weave-dev compile`.
fn read_build(read: &mut Read<'_>, raw: &RawManifest) -> Option<StaticBuild> {
    let build = match &raw.build {
        Raw::Missing => return None,
        Raw::Value(build) if read.is_table("build") => build,
        _ => {
            read.error("WL302", "build", "[build] is a table");
            return None;
        }
    };
    read.unknown("build", BUILD_KEYS);
    let section = match &build.static_build {
        Raw::Missing => return None,
        Raw::Value(section) if read.is_table("build.static") => section,
        _ => {
            read.error("WL302", "build.static", "[build.static] is a table");
            return None;
        }
    };
    read.unknown("build.static", BUILD_STATIC_KEYS);
    let path = read.str(&section.path, "path", "build.static", true);
    if path.as_deref().is_some_and(|path| path.trim().is_empty()) {
        read.error("WL302", "build.static.path", "path is a crate directory, not empty");
    }
    let crate_name = read.str(&section.crate_name, "crate", "build.static", false);
    if crate_name.as_deref().is_some_and(|crate_name| crate_name.trim().is_empty()) {
        read.error("WL302", "build.static.crate", "crate is a package name, not empty");
    }
    path.map(|path| StaticBuild { crate_name, path })
}

fn read_lint(read: &mut Read<'_>, raw: &RawManifest) -> Option<String> {
    let lint = match &raw.lint {
        Raw::Missing => return None,
        Raw::Value(lint) if read.is_table("lint") => lint,
        _ => {
            read.error("WL302", "lint", "[lint] is a table");
            return None;
        }
    };
    read.unknown("lint", LINT_KEYS);
    read.str(&lint.state_manifest, "state_manifest", "lint", false)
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

    const PORT_TYPE_MANIFEST: &str = r#"
format = "weave-plugin 1.3"
[plugin]
publisher = "acme"
id = "okf"
version = "0.1.0"
weave = ">=0.1, <0.2"

[[port_type]]
name = "okf_graph"
base = "dict"
description = "An OKF graph handle."
encoding = "{\"path\": \"graph.okf\"}"
required_keys = ["path"]
schema = "schemas/okf_graph.json"

[[port_type]]
name = "aux_type"

[[component]]
id = "okf.ui"
provider = "python"
module = "okf"
contract = "weave-node 1.0"
"#;

    #[test]
    fn a_1_3_manifest_declares_port_types() {
        let (m, findings) = parse(PORT_TYPE_MANIFEST, Policy::default());
        assert!(findings.is_empty(), "{findings:?}");
        let m = m.unwrap();
        assert_eq!(m.format.to_string(), "weave-plugin 1.3");
        assert_eq!(m.port_types.len(), 2);
        let graph = &m.port_types[0];
        assert_eq!(
            (
                graph.name.as_str(),
                graph.base.as_deref(),
                graph.description.as_deref(),
                graph.encoding.as_deref(),
                graph.schema.as_deref(),
            ),
            (
                "okf_graph",
                Some("dict"),
                Some("An OKF graph handle."),
                Some("{\"path\": \"graph.okf\"}"),
                Some("schemas/okf_graph.json"),
            )
        );
        assert_eq!(graph.required_keys, ["path"]);
        assert_eq!(m.port_types[1].base, None);
        let json = m.to_json();
        assert_eq!(json["port_types"][0]["name"], "okf_graph");
        assert_eq!(json["port_types"][0]["base"], "dict");
        assert_eq!(json["port_types"][0]["required_keys"], serde_json::json!(["path"]));
        assert_eq!(json["port_types"][0]["schema"], "schemas/okf_graph.json");
        assert_eq!(json["port_types"][1]["base"], J::Null);
    }

    #[test]
    fn invalid_port_type_declarations_are_findings() {
        let findings_of = |text: &str| parse(text, Policy::default()).1;
        let bad_name = PORT_TYPE_MANIFEST.replace("name = \"okf_graph\"", "name = \"OKF\"");
        let found = findings_of(&bad_name);
        assert!(found.iter().any(|f| f.rule == "WL330" && f.location == "port_type[0].name"), "{found:?}");
        let duplicate = PORT_TYPE_MANIFEST.replace("name = \"aux_type\"", "name = \"okf_graph\"");
        let found = findings_of(&duplicate);
        assert!(found.iter().any(|f| f.rule == "WL330" && f.location == "port_type[1].name"), "{found:?}");
        let bad_base = PORT_TYPE_MANIFEST.replace("base = \"dict\"", "base = \"Bad-Base\"");
        let found = findings_of(&bad_base);
        assert!(found.iter().any(|f| f.rule == "WL330" && f.location == "port_type[0].base"), "{found:?}");
        for keys in ["[\"path\", \"path\"]", "[\"\"]"] {
            let bad_keys =
                PORT_TYPE_MANIFEST.replace("required_keys = [\"path\"]", &format!("required_keys = {keys}"));
            let found = findings_of(&bad_keys);
            assert!(
                found.iter().any(|f| f.rule == "WL330" && f.location == "port_type[0].required_keys"),
                "{keys}: {found:?}"
            );
        }
        let extra = PORT_TYPE_MANIFEST.replace(
            "schema = \"schemas/okf_graph.json\"",
            "schema = \"schemas/okf_graph.json\"\nextra = true",
        );
        let (m, found) = parse(&extra, Policy::default());
        assert!(m.is_some(), "{found:?}");
        assert!(found.iter().any(|f| f.rule == "WL301" && f.location == "port_type[0].extra"), "{found:?}");

        let malformed = r#"
format = "weave-plugin 1.3"
port_type = "later"
[plugin]
publisher = "acme"
id = "okf"
version = "0.1.0"
weave = ">=0.1, <0.2"
[[component]]
id = "okf.ui"
provider = "python"
module = "okf"
contract = "weave-node 1.0"
"#;
        let found = findings_of(malformed);
        assert!(found.iter().any(|f| f.rule == "WL302" && f.location == "port_type"), "{found:?}");

        // Port types are a 1.3 key: a 1.2 manifest says the key is unknown
        // and registers none.
        let in_1_2 = PORT_TYPE_MANIFEST.replacen("weave-plugin 1.3", "weave-plugin 1.2", 1);
        let (m, found) = parse(&in_1_2, Policy::default());
        assert!(m.is_some(), "{found:?}");
        assert!(m.unwrap().port_types.is_empty());
        assert!(found.iter().any(|f| f.rule == "WL301" && f.location == "port_type"), "{found:?}");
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

    fn agent_ui_manifest(ui: &str) -> String {
        format!(
            "format = \"weave-plugin 1.2\"\n[plugin]\npublisher = \"opticswolf\"\nid = \"agent\"\nrpc = \"agent\"\n\
             version = \"0.1.0\"\nweave = \">=0.1, <0.4\"\n\n[[component]]\nid = \"agent.service\"\n\
             provider = \"process\"\npath = \"agent.exe\"\ncontract = \"weave-node 2.0\"\nmode = \"service\"\n\n\
             [ui]\n{ui}"
        )
    }

    #[test]
    fn a_ui_table_names_the_agent_ui_contract_and_its_six_surfaces() {
        use weave_contracts::agent_ui::{self, Surface};

        assert_eq!(UI_CONTRACT, agent_ui::CONTRACT);
        let surfaces: Vec<String> = Surface::ALL.iter().map(|s| format!("{:?}", s.as_str())).collect();
        let text = agent_ui_manifest(&format!(
            "contract = \"weave-agent-ui/1\"\nsurfaces = [{}]\ncontrols = [\"model_picker\", \"tool_grants\"]\n",
            surfaces.join(", ")
        ));
        let (m, findings) = parse(&text, Policy { drafts: true });
        assert!(!findings.iter().any(|f| f.severity == Severity::Error), "{findings:?}");
        let m = m.unwrap_or_else(|| panic!("{findings:?}"));
        let ui = m.ui.as_ref().unwrap();
        assert_eq!(ui.contract, "weave-agent-ui/1");
        assert_eq!(ui.surfaces, Surface::ALL.iter().map(|s| s.as_str()).collect::<Vec<_>>());
        assert_eq!(ui.controls, ["model_picker", "tool_grants"]);

        // A host that draws every contract surface binds them all natively
        // to the set's namespace; the controls it lacks fall back, named.
        let registry = crate::ui::UiRegistry::with_contract_surfaces(["model_picker"]);
        let mut report = Vec::new();
        let binding =
            registry.bind(&m.full_id(), m.ui.as_ref().unwrap(), m.rpc.as_deref().unwrap(), &mut report);
        assert_eq!(binding.namespace, "agent");
        assert!(binding.surfaces.iter().all(|s| s.fallback.is_none()), "{binding:?}");
        assert_eq!(binding.controls[0].fallback, None);
        assert_eq!(binding.controls[1].fallback, Some(crate::ui::UiFallback::OpaqueControl));
        assert_eq!(report.len(), 1, "{report:?}");
        assert!(report[0].rule == "WL328" && report[0].message.contains("tool_grants"), "{report:?}");
        assert!(!report[0].message.contains("defines no such surface"), "{report:?}");
    }

    #[test]
    fn a_surface_the_contract_does_not_define_is_named_in_its_fallback() {
        let text = agent_ui_manifest(
            "contract = \"weave-agent-ui/1\"\nsurfaces = [\"transcript\", \"new_panel\"]\n",
        );
        let (m, findings) = parse(&text, Policy { drafts: true });
        let m = m.unwrap_or_else(|| panic!("{findings:?}"));
        let registry = crate::ui::UiRegistry::with_contract_surfaces([]);
        let mut report = Vec::new();
        let binding =
            registry.bind(&m.full_id(), m.ui.as_ref().unwrap(), m.rpc.as_deref().unwrap(), &mut report);
        assert_eq!(binding.surfaces[0].fallback, None);
        assert_eq!(binding.surfaces[1].fallback, Some(crate::ui::UiFallback::UnknownDock));
        assert_eq!(report.len(), 1, "{report:?}");
        assert!(
            report[0].message.contains("\"new_panel\" (weave-agent-ui/1 defines no such surface)"),
            "{report:?}"
        );
    }

    #[test]
    fn an_unknown_ui_major_or_a_missing_namespace_is_refused() {
        for contract in ["weave-agent-ui/2", "weave-agent-ui", "weave-agent-ui 1.0", "silk-ui/1"] {
            let text = agent_ui_manifest(&format!("contract = {contract:?}\nsurfaces = [\"composer\"]\n"));
            let (_, findings) = parse(&text, Policy::default());
            assert!(
                findings.iter().any(|f| f.rule == "WL329"
                    && f.severity == Severity::Error
                    && f.message.contains(contract)
                    && f.message.contains("weave-agent-ui/1")),
                "{contract}: {findings:?}"
            );
        }
        let text = agent_ui_manifest("contract = \"weave-agent-ui/1\"\n").replace("rpc = \"agent\"\n", "");
        let (_, findings) = parse(&text, Policy { drafts: true });
        assert!(
            findings.iter().any(|f| f.rule == "WL329" && f.message.contains("plugin.rpc")),
            "{findings:?}"
        );
    }

    #[test]
    fn draft_agent_ui_contract_requires_drafts_policy() {
        let text = agent_ui_manifest("contract = \"weave-agent-ui/1\"\nsurfaces = [\"composer\"]\n");
        let (m, findings) = parse(&text, Policy::default());
        assert!(m.is_none(), "draft UI contract must be refused without Policy::drafts");
        assert!(findings.iter().any(|f| f.rule == "WL402" && f.severity == Severity::Error), "{findings:?}");
        let (m, findings) = parse(&text, Policy { drafts: true });
        assert!(m.is_some(), "{findings:?}");
        assert!(!findings.iter().any(|f| f.severity == Severity::Error), "{findings:?}");
    }
}

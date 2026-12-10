// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-dev`: the node developer's loop with no Python on the machine
//! (RUST_MASTER_PLAN §6.3; it took over from the SDK's retired `rust.py`).
//!
//! * [`scaffold`] writes a node set to start from: a Rust kernel crate, or
//!   (in [`lang`]) a C or C++ library, a TypeScript or a Python process;
//! * [`build_any`] runs cargo for a native library, a child process or a
//!   WASM component (or the C compiler for C and C++), and puts the
//!   artefact where the set's manifest names it;
//! * [`check`] lints without running: the manifest (WL3xx), the declarations
//!   of what is built (tier 1) and the source (tier 3);
//! * `conform`, `prove` and `bench` run what is built (tier 2,
//!   `weave_provider::conform` and `weave_provider::prove`).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value as Json;
use weave_lint::{Finding, Severity};
use weave_plugin::ProviderKind;

pub mod compile;
pub mod conform;
pub mod lang;
pub mod sidecar;
pub use lang::Lang;

/// The `weave-node` SDK this binary was built beside, for a scaffolded
/// crate's path dependency (`WEAVE_NODE_SDK` overrides it).
pub fn sdk_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("WEAVE_NODE_SDK") {
        return PathBuf::from(p);
    }
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/rust/weave-node");
    let canonical = here.canonicalize().unwrap_or(here);
    let clean = canonical.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    PathBuf::from(clean)
}

/// The workspace's lock file, so a scaffolded crate builds the versions
/// Weave was tested with (and builds offline).
fn workspace_lock() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock")
}

/// The `weave` range a set must name to load here, which is also the range
/// every manifest this binary writes names: its own major.minor, open to the
/// next minor (`0.2.5` writes `">=0.2, <0.3"`).
///
/// Derived, never written out: a release bump cannot leave generated sets
/// naming the Weave before last, which refused every set with `WL305` (N13).
pub fn weave_version_range() -> String {
    let mut parts = env!("CARGO_PKG_VERSION").split('.');
    let major = parts.next().unwrap_or("0");
    let minor: u64 = parts.next().and_then(|m| m.parse().ok()).unwrap_or(0);
    format!(">={major}.{minor}, <{major}.{}", minor + 1)
}

/// `WL305` for a set whose `weave` range does not name this Weave -- the
/// finding a host refuses the set with -- or nothing when it does.
pub fn weave_version_findings(manifest: &weave_plugin::Manifest) -> Vec<Finding> {
    let here = env!("CARGO_PKG_VERSION");
    // `host_info` parses the version, so this crate needs no `semver` of its
    // own; the providers and crates are empty because only the version is
    // asked about.
    let host = weave_plugin::host_info(here, &[], &[], weave_contracts::Policy::default())
        .expect("CARGO_PKG_VERSION is a version");
    if manifest.weave.matches(&host.weave) {
        return Vec::new();
    }
    vec![note(
        "WL305",
        Severity::Error,
        &manifest.full_id(),
        "plugin.weave",
        format!(
            "{} {} runs on Weave {}, and this is Weave {here}",
            manifest.id, manifest.version, manifest.weave
        ),
    )]
}

/// A crate name from a folder name: lower case, `-` between words.
pub fn crate_name(dir: &Path) -> String {
    let raw = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut out = String::new();
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    match out.chars().next() {
        None => "weave-node-kernels".into(),
        Some(c) if c.is_ascii_digit() => format!("node-{out}"),
        Some(_) => out,
    }
}

/// A Rust type name from a kind or crate name (`my-gain` -> `MyGain`).
pub fn struct_name(text: &str) -> String {
    let mut out = String::new();
    let mut upper = true;
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(if upper { c.to_ascii_uppercase() } else { c });
            upper = false;
        } else {
            upper = true;
        }
    }
    if out.chars().next().is_none_or(|c| c.is_ascii_digit()) {
        out.insert(0, 'K');
    }
    out
}

/// What `scaffold` wrote.
pub struct Scaffolded {
    pub dir: PathBuf,
    pub crate_name: String,
    pub kind: String,
    pub written: Vec<PathBuf>,
}

fn cargo_toml(name: &str, sdk: &Path) -> String {
    let sdk = sdk.to_string_lossy().replace('\\', "/");
    format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
edition = "2021"
publish = false

[lib]
crate-type = ["cdylib", "rlib"]

[features]
library = []
process = []
check-wasm = ["weave-node/check-wasm"]

[dependencies]
weave-node = {{ path = "{sdk}", features = ["rayon"] }}

[[bin]]
name = "{name}-process"
path = "src/bin/process.rs"
required-features = ["process"]

[profile.release]
codegen-units = 1
lto = "thin"

# Its own workspace: built where it lies, outside Weave's.
[workspace]
"#
    )
}

fn lib_rs(kind: &str) -> String {
    let st = struct_name(kind);
    format!(
        r##"//! `{kind}`: a node kind to start from.
//!
//! Scaffolded by `weave-dev scaffold rust`. The fields are the kind's ports
//! and controls, the `example` its conformance case. Change `compute`, then
//! `weave-dev build . --target library` (or `process`, `wasm`),
//! `weave-dev check .` and `weave-dev conform .`.

use weave_node::prelude::*;

/// Multiplies its input by a gain.
#[derive(Default, Node)]
#[node(
    kind = "{kind}",
    class = "Custom",
    state_api = 1,
    example = r#"{{"inputs": {{"x": 3.0}}, "params": {{"k": 2.0}}, "outputs": {{"y": 6.0}}}}"#
)]
pub struct {st} {{
    #[input(description = "The value to scale")]
    x: f64,
    #[param(default = 2.0, min = -100.0, max = 100.0, step = 0.5, label = "Gain")]
    k: f64,
    #[output(description = "x times the gain")]
    y: f64,
}}

impl Compute for {st} {{
    fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> {{
        self.y = self.x * self.k;
        Ok(())
    }}
}}

weave_node::export!({st});
"##
    )
}

fn process_rs(name: &str) -> String {
    format!(
        "//! The kernels as a child process (`--features process`).\n\nfn main() {{\n    weave_node::process::serve(&{}::WEAVE_NODES);\n}}\n",
        name.replace('-', "_")
    )
}

fn manifest_toml(name: &str, kind: &str) -> String {
    let id = name.replace('-', "_");
    let lib = format!("{}{}{}", std::env::consts::DLL_PREFIX, id, std::env::consts::DLL_SUFFIX);
    let range = weave_version_range();
    format!(
        r#"format = "weave-plugin 1.1"

[plugin]
publisher = "{publisher}"
id = "{id}"
version = "0.1.0"
weave = "{range}"
name = "{name}"

[capabilities]
threads = true

[[component]]
id = "{id}.kernels"
provider = "native"
path = "bin/{lib}"
contract = "{contract}"
nodes = ["{kind}"]
"#,
        contract = CONTRACT,
        publisher = weave_plugin::LOCAL_PUBLISHER,
    )
}

/// The contract a scaffolded crate's component names: the SDK's revision.
const CONTRACT: &str = "weave-node 1.3";

/// Write a Rust kernel crate into *dest*: `Cargo.toml`, `src/lib.rs` with
/// one kind, the process entry point, a set manifest and the workspace's
/// lock file. An existing `src/lib.rs` or manifest is kept unless *force*
/// (the kernel is the author's from the first edit on).
pub fn scaffold(
    lang: &str,
    dest: &Path,
    kind: Option<&str>,
    sdk: &Path,
    force: bool,
) -> Result<Scaffolded, String> {
    let Some(lang) = Lang::parse(lang) else {
        return Err(format!("scaffold: no language {lang:?} (rust, c, cpp, ts, python)"));
    };
    let name = crate_name(dest);
    let kind = kind.map(str::to_string).unwrap_or_else(|| struct_name(&name));
    if lang != Lang::Rust {
        return lang::scaffold(lang, dest, &name, &kind, force);
    }
    let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    std::fs::create_dir_all(dest.join("src").join("bin")).map_err(|e| io(dest, e))?;
    let mut written = Vec::new();
    let mut put = |rel: &str, text: String, keep: bool| -> Result<(), String> {
        let path = dest.join(rel);
        if keep && path.exists() && !force {
            return Ok(());
        }
        std::fs::write(&path, text).map_err(|e| io(&path, e))?;
        written.push(path);
        Ok(())
    };
    put("Cargo.toml", cargo_toml(&name, sdk), false)?;
    put("src/bin/process.rs", process_rs(&name), false)?;
    put("src/lib.rs", lib_rs(&kind), true)?;
    put(weave_plugin::FILE_NAME, manifest_toml(&name, &kind), true)?;
    put(".gitignore", "/target\n".into(), true)?;
    let lock = workspace_lock();
    let dest_lock = dest.join("Cargo.lock");
    if lock.is_file() && !dest_lock.exists() {
        std::fs::copy(&lock, &dest_lock).map_err(|e| io(&dest_lock, e))?;
        written.push(dest_lock);
    }
    Ok(Scaffolded { dir: dest.to_path_buf(), crate_name: name, kind, written })
}

/// What a build makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Library,
    Process,
    Wasm,
}

impl Target {
    pub fn parse(text: &str) -> Option<Target> {
        match text {
            "library" | "native" | "cdylib" => Some(Target::Library),
            "process" => Some(Target::Process),
            "wasm" | "wasm32-wasip2" => Some(Target::Wasm),
            _ => None,
        }
    }
    fn provider(self) -> ProviderKind {
        match self {
            Target::Library => ProviderKind::Native,
            Target::Process => ProviderKind::Process,
            Target::Wasm => ProviderKind::Wasm,
        }
    }
}

/// What `build` made.
pub struct Built {
    pub artefact: PathBuf,
    /// Where it was copied for the set's manifest, if the manifest names it.
    pub placed: Option<PathBuf>,
    /// The set runs from source (a script): nothing was built.
    pub from_source: bool,
}

/// Build the set in *dir* in whatever language it is written: cargo for
/// Rust (*target* says what), the C compiler for C and C++ (always a
/// library), nothing for a TypeScript or Python script.
pub fn build_any(
    dir: &Path,
    target: Target,
    release: bool,
    target_dir: Option<&Path>,
) -> Result<Built, String> {
    match Lang::detect(dir) {
        Some(Lang::Rust) => build(dir, target, release, target_dir),
        Some(l @ (Lang::C | Lang::Cpp)) => {
            if target != Target::Library {
                return Err(format!("a {l:?} set builds a native library only (--target library)"));
            }
            lang::build_c(dir, l == Lang::Cpp, release, target_dir)
        }
        Some(Lang::Ts | Lang::Python) => lang::build_script(dir),
        None => Err(format!(
            "{}: no Cargo.toml, no C/C++ sources under src/ and no script in its manifest",
            dir.display()
        )),
    }
}

fn package_name(crate_dir: &Path) -> Result<String, String> {
    let path = crate_dir.join("Cargo.toml");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut in_package = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_package = t == "[package]";
        } else if in_package {
            if let Some(rest) = t.strip_prefix("name") {
                if let Some(v) = rest.trim_start().strip_prefix('=') {
                    return Ok(v.trim().trim_matches('"').to_string());
                }
            }
        }
    }
    Err(format!("{}: no [package] name", path.display()))
}

/// Build the crate in *crate_dir* with cargo (its diagnostics go to
/// standard error as cargo renders them), and copy the artefact to where
/// the set manifest beside it names that file.
pub fn build(
    crate_dir: &Path,
    target: Target,
    release: bool,
    target_dir: Option<&Path>,
) -> Result<Built, String> {
    let name = package_name(crate_dir)?;
    let mut cmd = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.arg("build")
        .arg("--manifest-path")
        .arg(crate_dir.join("Cargo.toml"))
        .arg("--message-format=json-render-diagnostics");
    if release {
        cmd.arg("--release");
    }
    if let Some(dir) = target_dir {
        cmd.arg("--target-dir").arg(dir);
    }
    match target {
        Target::Library => cmd.args(["--lib", "--features", "library"]),
        Target::Process => cmd.args(["--features", "process", "--bin"]).arg(format!("{name}-process")),
        Target::Wasm => cmd.args(["--lib", "--target", "wasm32-wasip2"]),
    };
    let out = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("cargo: {e} (is cargo installed? https://rustup.rs)"))?;
    if !out.status.success() {
        return Err(format!("cargo build failed ({})", out.status));
    }
    let lib_file = name.replace('-', "_");
    let mut artefact = None;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(msg) = serde_json::from_str::<Json>(line) else { continue };
        if msg["reason"] != "compiler-artifact" {
            continue;
        }
        let tname = msg["target"]["name"].as_str().unwrap_or("");
        let kinds: Vec<&str> = msg["target"]["kind"]
            .as_array()
            .map(|a| a.iter().filter_map(Json::as_str).collect())
            .unwrap_or_default();
        let files: Vec<PathBuf> = msg["filenames"]
            .as_array()
            .map(|a| a.iter().filter_map(Json::as_str).map(PathBuf::from).collect())
            .unwrap_or_default();
        let found = match target {
            Target::Library if tname == lib_file && kinds.contains(&"cdylib") => {
                files.into_iter().find(|f| f.to_string_lossy().ends_with(std::env::consts::DLL_SUFFIX))
            }
            Target::Wasm if tname == lib_file => {
                files.into_iter().find(|f| f.extension().is_some_and(|e| e == "wasm"))
            }
            Target::Process if tname == format!("{name}-process") => {
                msg["executable"].as_str().map(PathBuf::from)
            }
            _ => None,
        };
        if found.is_some() {
            artefact = found;
        }
    }
    let artefact = artefact.ok_or_else(|| format!("cargo built {name} but named no {target:?} artefact"))?;
    let placed = place(crate_dir, target, &artefact)?;
    Ok(Built { artefact, placed, from_source: false })
}

/// Copy *artefact* to the path a component of the set manifest in
/// *crate_dir* names for it (same provider and file name).
fn place(crate_dir: &Path, target: Target, artefact: &Path) -> Result<Option<PathBuf>, String> {
    let file = crate_dir.join(weave_plugin::FILE_NAME);
    let Ok(text) = std::fs::read_to_string(&file) else { return Ok(None) };
    let (Some(manifest), _) = weave_plugin::parse(&text, policy(false)) else { return Ok(None) };
    let Some(file_name) = artefact.file_name() else { return Ok(None) };
    for c in &manifest.components {
        let Some(rel) = c.path.as_deref() else { continue };
        let dest = crate_dir.join(rel);
        if c.provider == target.provider() && dest.file_name() == Some(file_name) {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            std::fs::copy(artefact, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
            return Ok(Some(dest));
        }
    }
    Ok(None)
}

/// The contract policy: drafts bind with `WEAVE_CONTRACT_DRAFTS=1` or *drafts*.
pub fn policy(drafts: bool) -> weave_contracts::Policy {
    weave_contracts::Policy { drafts: drafts || std::env::var("WEAVE_CONTRACT_DRAFTS").as_deref() == Ok("1") }
}

/// What `check` looks at.
#[derive(Clone, Debug, Default)]
pub struct CheckOptions {
    pub plugin: Option<String>,
    pub clippy: bool,
    pub target_dir: Option<PathBuf>,
    pub drafts: bool,
}

fn severity(text: &str) -> Severity {
    match text {
        "error" => Severity::Error,
        "warning" => Severity::Warning,
        _ => Severity::Info,
    }
}

fn note(rule: &str, severity: Severity, plugin: &str, location: &str, message: String) -> Finding {
    Finding {
        rule: rule.into(),
        severity,
        plugin: plugin.into(),
        kind: String::new(),
        location: location.into(),
        message,
        fix: None,
    }
}

/// Lint *dir* without running it: its set manifest (WL3xx) and, for each
/// component already built, the declarations it serves (tier 1); its
/// crate's source (tier 3, and Clippy's findings with `clippy`). A folder
/// with neither a manifest nor a `Cargo.toml` is an error.
pub fn check(dir: &Path, opts: &CheckOptions) -> Result<Vec<Finding>, String> {
    if !dir.is_dir() {
        return Err(format!("{}: not a folder", dir.display()));
    }
    let manifest_file = dir.join(weave_plugin::FILE_NAME);
    let cargo_file = dir.join("Cargo.toml");
    if !manifest_file.is_file() && !cargo_file.is_file() {
        return Err(format!("{}: no {} and no Cargo.toml to check", dir.display(), weave_plugin::FILE_NAME));
    }
    let policy = policy(opts.drafts);
    let mut out = Vec::new();
    let mut plugin = opts.plugin.clone().unwrap_or_default();
    if manifest_file.is_file() {
        let set = weave_plugin::FoundSet::read(dir, policy);
        if plugin.is_empty() {
            plugin = set.id();
        }
        out.extend(set.findings.iter().cloned());
        if let Some(manifest) = &set.manifest {
            for c in manifest.components.iter().filter(|c| weave_provider::serves(c)) {
                let built = c.path.as_deref().map(|p| dir.join(p)).filter(|p| p.exists());
                if built.is_none() {
                    out.push(note(
                        "weave-dev",
                        Severity::Info,
                        &plugin,
                        &c.id,
                        format!(
                            "{} is not built yet, so its declarations are not checked (weave-dev build)",
                            c.id
                        ),
                    ));
                    continue;
                }
                let harness = weave_provider::conform::Options::default();
                match weave_provider::conform::open_set(dir, Some(&c.id), &harness, policy) {
                    Ok((_, opened)) => {
                        let lint_opts = weave_lint::Options { plugin: plugin.clone(), ..Default::default() };
                        for o in opened {
                            out.extend(weave_lint::lint_all(o.backend.declarations(), &lint_opts));
                        }
                    }
                    Err(e) => out.push(note(
                        "weave-dev",
                        Severity::Error,
                        &plugin,
                        &c.id,
                        format!("{} does not start: {e}", c.id),
                    )),
                }
            }
        }
    }
    if cargo_file.is_file() {
        let mut found = weave_lint_rust::lint_crate(dir, &plugin);
        if opts.clippy {
            match weave_lint_rust::clippy(&cargo_file, opts.target_dir.as_deref(), &plugin) {
                Some(more) => found.extend(more),
                None => out.push(note(
                    "weave-dev",
                    Severity::Info,
                    &plugin,
                    "clippy",
                    "cargo clippy is not installed; Weave's rules only".into(),
                )),
            }
        }
        out.extend(found.into_iter().map(|f| Finding {
            rule: f.rule,
            severity: severity(&f.severity),
            plugin: f.plugin,
            kind: f.kind.unwrap_or_default(),
            location: f.location,
            message: f.message,
            fix: f.fix,
        }));
    } else if let Some(lang) = Lang::detect(dir) {
        out.extend(lang::check(dir, lang, &plugin));
    }
    Ok(out)
}

/// Whether any finding is an error.
pub fn has_errors(findings: &[Finding]) -> bool {
    findings.iter().any(|f| f.severity == Severity::Error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_folder() {
        assert_eq!(crate_name(Path::new("/x/My Gain_Node")), "my-gain-node");
        assert_eq!(crate_name(Path::new("/x/3d")), "node-3d");
        assert_eq!(struct_name("my-gain-node"), "MyGainNode");
        assert_eq!(struct_name("3d"), "K3d");
    }

    #[test]
    fn a_generated_set_names_the_weave_that_made_it() {
        // `0.2.5` writes `">=0.2, <0.3"`: every 0.2.x Weave loads the set,
        // and 0.3 refuses it. `">=0.1, <0.2"` refused every 0.2.x Weave with
        // WL305, which is what N13 was.
        let parts: Vec<&str> = env!("CARGO_PKG_VERSION").split('.').collect();
        let (major, minor) = (parts[0], parts[1].parse::<u64>().unwrap());
        let range = weave_version_range();
        assert_eq!(range, format!(">={major}.{minor}, <{major}.{}", minor + 1));

        // What the generators write is what this binary accepts ...
        let carried = manifest_toml("demo-gain", "DemoGain");
        assert!(carried.contains(&format!("weave = \"{range}\"")), "{carried}");
        let (manifest, _) = weave_plugin::parse(&carried, policy(false));
        assert!(weave_version_findings(&manifest.unwrap()).is_empty());

        // ... and the range sets used to be written with is refused here, so
        // the host's WL305 is visible without a host.
        let stale = carried.replace(range.as_str(), ">=0.1, <0.2");
        let (manifest, _) = weave_plugin::parse(&stale, policy(false));
        let found = weave_version_findings(&manifest.unwrap());
        assert!(found.iter().any(|f| f.rule == "WL305" && f.severity == Severity::Error), "{found:?}");
    }

    #[test]
    fn scaffold_writes_a_crate_and_keeps_the_authors_kernel() {
        let dest =
            std::env::temp_dir().join(format!("weave-dev-scaffold-{}", std::process::id())).join("demo_gain");
        let _ = std::fs::remove_dir_all(&dest);
        let made = scaffold("rust", &dest, None, &sdk_dir(), false).unwrap();
        assert_eq!((made.crate_name.as_str(), made.kind.as_str()), ("demo-gain", "DemoGain"));
        let lib = std::fs::read_to_string(dest.join("src/lib.rs")).unwrap();
        assert!(lib.contains("kind = \"DemoGain\"") && lib.contains("pub struct DemoGain"), "{lib}");
        assert!(lib.contains(r#"example = r#"{"inputs": {"x": 3.0}"#), "{lib}");
        let manifest = std::fs::read_to_string(dest.join(weave_plugin::FILE_NAME)).unwrap();
        // Every scaffold writes the range this binary accepts, not a literal
        // that goes stale at the next release (N13).
        let range = format!("weave = \"{}\"", weave_version_range());
        assert!(manifest.contains(&range), "{manifest}");
        let (parsed, findings) = weave_plugin::parse(&manifest, policy(false));
        assert!(parsed.is_some() && !findings.iter().any(|f| f.severity == Severity::Error), "{findings:?}");
        std::fs::write(dest.join("src/lib.rs"), "// mine\n").unwrap();
        scaffold("rust", &dest, None, &sdk_dir(), false).unwrap();
        assert_eq!(std::fs::read_to_string(dest.join("src/lib.rs")).unwrap(), "// mine\n");
        assert!(scaffold("cobol", &dest, None, &sdk_dir(), false).is_err());
        let ts = dest.with_file_name("demo_ts");
        let made = scaffold("ts", &ts, None, &sdk_dir(), false).unwrap();
        assert_eq!(made.kind, "DemoTs");
        assert!(ts.join("src/weave_node.ts").is_file() && ts.join("package.json").is_file());
        // `lang::scaffold`'s manifest names the same range.
        let ts_manifest = std::fs::read_to_string(ts.join(weave_plugin::FILE_NAME)).unwrap();
        assert!(ts_manifest.contains(&range), "{ts_manifest}");
        let _ = std::fs::remove_dir_all(dest.parent().unwrap());
    }

    #[test]
    fn check_lints_the_manifest_and_the_source() {
        let dir = std::env::temp_dir().join(format!("weave-dev-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join(weave_plugin::FILE_NAME),
            format!(
                "[plugin]\nid = \"Bad-ID\"\nversion = \"0.1.0\"\nweave = \"{}\"\n",
                weave_version_range()
            ),
        )
        .unwrap();
        let found = check(&dir, &CheckOptions::default()).unwrap();
        assert!(found.iter().any(|f| f.rule == "WL303" && f.severity == Severity::Error), "{found:?}");
        std::fs::remove_file(dir.join(weave_plugin::FILE_NAME)).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        std::fs::write(dir.join("src/lib.rs"),
            "struct G;\nimpl Compute for G { fn compute(&mut self, _c: &mut Ctx) -> Result<(), String> { println!(\"x\"); Ok(()) } }\n").unwrap();
        let found = check(&dir, &CheckOptions::default()).unwrap();
        assert!(found.iter().any(|f| f.rule == "WL511") && has_errors(&found), "{found:?}");
        assert!(check(&dir.join("nope"), &CheckOptions::default()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Stage 5's second half: the emitted project built by `cargo`, and its
//! artifacts packaged (`docs/M7_COMPILER_PLAN.md` §5.4, §7).
//!
//! Two things make a compile quick to repeat and cheap to keep: one shared
//! target directory (`~/.weave/cache/compile-target`, so `weave-core` and
//! the suites are compiled once on this machine and reused by every graph),
//! and cargo's own JSON messages, which say exactly which file each crate
//! produced -- no guessing where a `.dll`, `.a`, `.rlib` or `.wasm` landed.
//!
//! What leaves here is the packaged target (`<out>/`): the artifact, the
//! `weave-plugin.toml` a host reads for `node` and `wasm`, the
//! `weave-declaration-2` JSON, the C header for `lib`, and the SHA-256 that
//! pins a component.

use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::Digest;

use super::codegen::{EmittedProject, emit_project, lib_ident_of};
use super::{CompileError, CompileOptions, CompilePlan, CompileResult, CompileTarget, WitContract};

/// The shared build cache: `--target-dir`, else `CARGO_TARGET_DIR`, else
/// `~/.weave/cache/compile-target` (§5.4).
pub fn target_cache(opts: &CompileOptions) -> PathBuf {
    if let Some(dir) = &opts.target_dir {
        return dir.clone();
    }
    if let Some(dir) = std::env::var_os("CARGO_TARGET_DIR") {
        let dir = PathBuf::from(dir);
        if !dir.as_os_str().is_empty() {
            return dir;
        }
    }
    match home_dir() {
        Some(home) => home.join(".weave").join("cache").join("compile-target"),
        None => std::env::temp_dir().join("weave-compile-target"),
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

/// Where the packaged artifact goes: `--out`, else `./dist/<graph-stem>`.
pub fn out_dir(opts: &CompileOptions, plan: &CompilePlan) -> PathBuf {
    match &opts.out {
        Some(dir) => dir.clone(),
        None => {
            let stem = opts
                .graph_path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| plan.artifact_name.clone());
            PathBuf::from("dist").join(if stem.is_empty() { plan.artifact_name.clone() } else { stem })
        }
    }
}

/// Write the project (§5.5's first half) without building it.
pub fn emit_only(
    plan: &CompilePlan,
    dir: &Path,
    opts: &CompileOptions,
) -> Result<EmittedProject, CompileError> {
    emit_project(plan, dir, opts).map_err(CompileError::Emit)
}

/// Emit the project, build it with `cargo`, package what it produced into
/// [`out_dir`] and answer its metadata.
pub fn build(plan: &CompilePlan, opts: &CompileOptions) -> Result<CompileResult, CompileError> {
    let cache = target_cache(opts);
    std::fs::create_dir_all(&cache).map_err(|e| CompileError::Build(format!("{}: {e}", cache.display())))?;
    let project_dir = match &opts.emit_project {
        Some(dir) => dir.clone(),
        None => project_dir_of(plan, &cache),
    };
    let emitted = emit_project(plan, &project_dir, opts).map_err(CompileError::Emit)?;
    let built = cargo_build(plan, opts, &emitted, &cache)?;
    package(plan, opts, &emitted, &built)
}

/// Where a build's project lives inside the cache (§5.4).
///
/// The project is named after what it builds -- target *and* contract, since
/// `wasm --wit node` and `wasm --wit fn` are different crates that would
/// otherwise share (and overwrite) a folder. An app gets a short name of its
/// own: the window is a different crate from the headless CLI of the same
/// graph.
fn project_dir_of(plan: &CompilePlan, cache: &Path) -> PathBuf {
    let name = if plan.target == CompileTarget::App {
        format!("{}-app", plan.artifact_name)
    } else {
        format!("{}-{}-{}", plan.artifact_name, plan.target.as_str(), plan.wit.as_str())
    };
    cache.join("projects").join(name)
}

/// What cargo said it made.
struct Built {
    /// The artifact the target is packaged from, as cargo reported it.
    artifact: PathBuf,
    /// Everything else this crate produced (its `.rlib` beside a `.dll`).
    others: Vec<PathBuf>,
    /// Diagnostics cargo rendered (kept for `--json`).
    notes: Vec<String>,
}

/// `cargo build` with the target's flags, parsing its JSON messages.
fn cargo_build(
    plan: &CompilePlan,
    opts: &CompileOptions,
    emitted: &EmittedProject,
    cache: &Path,
) -> Result<Built, CompileError> {
    let manifest = emitted.dir.join("Cargo.toml");
    let mut cmd = Command::new(cargo_binary());
    cmd.arg("build")
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("--message-format=json-render-diagnostics")
        .arg("--target-dir")
        .arg(cache);
    if !opts.debug {
        cmd.arg("--release");
    }
    match plan.target {
        CompileTarget::Exe => {
            cmd.arg("--bin").arg(&plan.artifact_name);
        }
        CompileTarget::App => {
            // The window is a binary of its own, named after the graph.
            cmd.arg("--bin").arg(&plan.artifact_name);
        }
        CompileTarget::Lib => {
            cmd.arg("--lib");
        }
        CompileTarget::Node => {
            cmd.arg("--lib").arg("--features").arg("library");
        }
        CompileTarget::Wasm => {
            cmd.arg("--lib").arg("--target").arg("wasm32-wasip2");
        }
    }

    let out = cmd.output().map_err(|e| CompileError::Build(format!("cargo: {e}")))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        // cargo already rendered the diagnostics; say where the project is,
        // so a `--emit-project` run can be inspected or fixed by hand.
        return Err(CompileError::Build(format!(
            "cargo build failed for {}:\n{}\n(the project is at {})",
            plan.artifact_name,
            stderr.trim(),
            emitted.dir.display()
        )));
    }

    let mut notes: Vec<String> = Vec::new();
    let mut artifacts: Vec<PathBuf> = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        match message.get("reason").and_then(|r| r.as_str()).unwrap_or_default() {
            "compiler-artifact" => {
                let Some(files) = message.get("filenames").and_then(|f| f.as_array()) else {
                    continue;
                };
                let kind: Vec<&str> = message
                    .get("target")
                    .and_then(|t| t.get("kind"))
                    .and_then(|k| k.as_array())
                    .map(|k| k.iter().filter_map(|x| x.as_str()).collect())
                    .unwrap_or_default();
                for file in files.iter().filter_map(|f| f.as_str()) {
                    let path = PathBuf::from(file);
                    // Only this crate's own product: a dependency's rlib is
                    // not a packaged artifact.
                    if is_own_product(plan, &kind, &path) {
                        artifacts.push(path);
                    }
                }
            }
            "compiler-message" => {
                if let Some(rendered) =
                    message.get("message").and_then(|m| m.get("rendered")).and_then(|r| r.as_str())
                {
                    notes.push(rendered.trim().to_string());
                }
            }
            _ => {}
        }
    }
    let artifact = pick_artifact(plan, &artifacts).ok_or_else(|| {
        CompileError::Build(format!(
            "cargo built {} but reported no {} artifact",
            plan.artifact_name,
            plan.target.as_str()
        ))
    })?;
    let others = artifacts.iter().filter(|p| **p != artifact).cloned().collect();
    Ok(Built { artifact, others, notes })
}

/// This crate's own product, by cargo's target kinds and the file name.
fn is_own_product(plan: &CompilePlan, kinds: &[&str], path: &Path) -> bool {
    let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let lib_ident = lib_ident_of(&plan.artifact_name);
    // cdylib / staticlib / rlib are named after `[lib] name` (with the
    // platform's own prefix); a binary is named after the package.
    let ours = |n: &str| {
        n == lib_ident || n == plan.artifact_name || n.strip_prefix("lib").unwrap_or(n) == lib_ident
    };
    let wanted: &[&str] = match plan.target {
        CompileTarget::Exe => &["bin"],
        CompileTarget::Lib => &["staticlib", "rlib", "cdylib"],
        CompileTarget::Node => &["cdylib", "rlib"],
        CompileTarget::Wasm => &["cdylib"],
        CompileTarget::App => &["bin"],
    };
    let kind_ok = kinds.iter().any(|k| wanted.contains(k));
    kind_ok && ours(&name) && our_artifacts(plan, path)
}

/// The extensions a target's own products have: cargo also reports `.d`
/// files and other bookkeeping beside them.
fn our_artifacts(plan: &CompilePlan, path: &Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let allowed: &[&str] = match plan.target {
        CompileTarget::Exe => &["exe", ""],
        CompileTarget::Lib => &["a", "lib", "rlib"],
        CompileTarget::Node => &["dll", "so", "dylib", "rlib"],
        CompileTarget::Wasm => &["wasm"],
        CompileTarget::App => &["exe", ""],
    };
    allowed.contains(&ext.as_str())
}

/// The one artifact the target packages, out of what cargo reported.
fn pick_artifact(plan: &CompilePlan, artifacts: &[PathBuf]) -> Option<PathBuf> {
    let ext = |p: &Path| p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let prefer: &[&str] = match plan.target {
        CompileTarget::Exe => &["exe", ""],
        CompileTarget::Lib => &["a", "lib", "rlib"],
        CompileTarget::Node => &["dll", "so", "dylib", "rlib"],
        CompileTarget::Wasm => &["wasm"],
        CompileTarget::App => &["exe", ""],
    };
    for want in prefer {
        if let Some(found) = artifacts.iter().find(|p| &ext(p) == want) {
            return Some(found.clone());
        }
    }
    artifacts.first().cloned()
}

/// Copy the target's artifacts into `<out>/` and write the metadata beside
/// them (`weave-plugin.toml`, the declaration, the header, the SHA-256).
fn package(
    plan: &CompilePlan,
    opts: &CompileOptions,
    emitted: &EmittedProject,
    built: &Built,
) -> Result<CompileResult, CompileError> {
    let out_dir = out_dir(opts, plan);
    std::fs::create_dir_all(&out_dir)
        .map_err(|e| CompileError::Build(format!("{}: {e}", out_dir.display())))?;
    let mut packaged: Vec<PathBuf> = Vec::new();
    let mut sha256: Option<String> = None;

    let copy_in = |from: &Path, to: &Path| -> Result<(), CompileError> {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| CompileError::Build(format!("{}: {e}", parent.display())))?;
        }
        std::fs::copy(from, to)
            .map(|_| ())
            .map_err(|e| CompileError::Build(format!("{} -> {}: {e}", from.display(), to.display())))
    };
    let write_in = |to: &Path, text: &str| -> Result<(), CompileError> {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| CompileError::Build(format!("{}: {e}", parent.display())))?;
        }
        std::fs::write(to, text).map_err(|e| CompileError::Build(format!("{}: {e}", to.display())))
    };

    let artifact = &built.artifact;
    let declaration = emitted.dir.join("src/declaration.json");
    match plan.target {
        CompileTarget::Exe => {
            let to = out_dir.join(file_name(artifact));
            copy_in(artifact, &to)?;
            packaged.push(to);
        }
        CompileTarget::App => {
            // The window, exactly as `exe` packages its CLI, with the plugin
            // sets its nodes come from in `plugins/` beside it (§8.3 step 7).
            let to = out_dir.join(file_name(artifact));
            copy_in(artifact, &to)?;
            packaged.push(to);
            packaged.extend(bundle_plugin_sets(&plan.plugin_sets, &out_dir)?);
        }
        CompileTarget::Lib => {
            let to = out_dir.join(file_name(artifact));
            copy_in(artifact, &to)?;
            packaged.push(to);
            if let Some(rlib) = companion(built, "rlib") {
                let to = out_dir.join(file_name(&rlib));
                copy_in(&rlib, &to)?;
                packaged.push(to);
            }
            let header = emitted.dir.join(format!("{}.h", plan.artifact_name));
            let to = out_dir.join(format!("{}.h", plan.artifact_name));
            copy_in(&header, &to)?;
            packaged.push(to);
        }
        CompileTarget::Node => {
            let name = file_name(artifact);
            let to = out_dir.join("bin").join(&name);
            copy_in(artifact, &to)?;
            packaged.push(to);
            let to = out_dir.join("weave-plugin.toml");
            write_in(&to, &manifest_text(plan, &emitted.lib_ident, &format!("bin/{name}"), None))?;
            packaged.push(to);
            let to = out_dir.join(format!("{}.declaration.json", plan.artifact_name));
            copy_in(&declaration, &to)?;
            packaged.push(to);
            if let Some(rlib) = companion(built, "rlib") {
                let to = out_dir.join(file_name(&rlib));
                copy_in(&rlib, &to)?;
                packaged.push(to);
            }
        }
        CompileTarget::Wasm => {
            let name = format!("{}.wasm", plan.artifact_name);
            let to = out_dir.join("bin").join(&name);
            copy_in(artifact, &to)?;
            packaged.push(to.clone());
            let hex = sha256_of(&to)?;
            let to_hash = out_dir.join(format!("{}.sha256", plan.artifact_name));
            write_in(&to_hash, &format!("{hex}\n"))?;
            packaged.push(to_hash);
            if plan.wit == WitContract::Fn {
                let meta = serde_json::json!({
                    "format": "weave-compiled-fn-1",
                    "contract": "weave-fn 1.0",
                    "function": emitted.lib_ident,
                    "name": plan.kind_name,
                    "artifact": name,
                    "sha256": hex,
                    "needs_fs": plan.needs_fs,
                    "wasi": if plan.needs_fs {
                        serde_json::json!({"preopens": ["$PROJECT"]})
                    } else {
                        serde_json::json!({"preopens": []})
                    },
                });
                let to = out_dir.join(format!("{}.fn.json", plan.artifact_name));
                write_in(&to, &serde_json::to_string_pretty(&meta).unwrap_or_default())?;
                packaged.push(to);
            } else {
                let to = out_dir.join("weave-plugin.toml");
                write_in(&to, &manifest_text(plan, &emitted.lib_ident, &format!("bin/{name}"), Some(&hex)))?;
                packaged.push(to);
                let to = out_dir.join(format!("{}.declaration.json", plan.artifact_name));
                copy_in(&declaration, &to)?;
                packaged.push(to);
            }
            sha256 = Some(hex);
        }
    }
    Ok(CompileResult {
        artifact_name: plan.artifact_name.clone(),
        kind_name: plan.kind_name.clone(),
        target: plan.target,
        wit: plan.wit,
        out_dir,
        artifacts: packaged,
        sha256,
        project_dir: Some(emitted.dir.clone()),
        suites: plan.suites.iter().map(|s| format!("{s:?}").to_ascii_lowercase()).collect(),
        plugin_sets: plan.plugin_sets.iter().map(|s| s.id.clone()).collect(),
        needs_fs: plan.needs_fs,
        diagnostics: plan.diagnostics.clone(),
        notes: built.notes.clone(),
    })
}

/// The folder a compiled app reads its plugin sets from, beside the
/// executable.
pub const PLUGINS_DIR: &str = "plugins";

/// Copy each of *sets* into `<out_dir>/plugins/<publisher>-<id>/`, the root
/// the generated app hands its plugin host. A stale copy of a set is
/// replaced whole, so a file the set no longer ships does not linger. Hidden
/// entries (`.git`, ...) and a `target/` build folder at the set's top are
/// left behind: neither is part of an installed set. Answers the files
/// copied, in copy order.
pub fn bundle_plugin_sets(
    sets: &[super::PluginSetSpec],
    out_dir: &Path,
) -> Result<Vec<PathBuf>, CompileError> {
    let fail = |path: &Path, e: std::io::Error| CompileError::Build(format!("{}: {e}", path.display()));
    let mut seen_folders: std::collections::BTreeMap<String, &str> = std::collections::BTreeMap::new();
    for set in sets {
        let folder = set.folder();
        if let Some(prev) = seen_folders.insert(folder.clone(), set.id.as_str()) {
            return Err(CompileError::Build(format!(
                "plugin sets `{prev}` and `{}` map to the same bundle folder `{folder}`",
                set.id
            )));
        }
    }
    let mut copied: Vec<PathBuf> = Vec::new();
    for set in sets {
        if !set.root.join(weave_plugin::FILE_NAME).is_file() {
            return Err(CompileError::Build(format!(
                "plugin set `{}`: no {} in {}",
                set.id,
                weave_plugin::FILE_NAME,
                set.root.display()
            )));
        }
        let to = out_dir.join(PLUGINS_DIR).join(set.folder());
        if to.exists() {
            std::fs::remove_dir_all(&to).map_err(|e| fail(&to, e))?;
        }
        copy_tree(&set.root, &to, true, &mut copied)
            .map_err(|e| CompileError::Build(format!("{}: {e}", set.id)))?;
    }
    Ok(copied)
}

/// *from* into *to*, recursively, skipping hidden entries (and `target/` at
/// the *top*).
fn copy_tree(from: &Path, to: &Path, top: bool, copied: &mut Vec<PathBuf>) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    let mut entries: Vec<std::fs::DirEntry> = std::fs::read_dir(from)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let text = name.to_string_lossy();
        if text.starts_with('.') || (top && text == "target") {
            continue;
        }
        let path = entry.path();
        let dest = to.join(&name);
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{}: symlinks are not allowed in a bundled plugin set", path.display()),
            ));
        }
        if ft.is_dir() {
            copy_tree(&path, &dest, false, copied)?;
        } else {
            std::fs::copy(&path, &dest)?;
            copied.push(dest);
        }
    }
    Ok(())
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// A companion artifact cargo reported beside the chosen one (the `.rlib`
/// next to a `.dll`, say).
fn companion(built: &Built, ext: &str) -> Option<PathBuf> {
    built.others.iter().find(|p| p.extension().map(|e| e == ext).unwrap_or(false)).cloned()
}

/// The set manifest a host reads: one component serving the graph's node
/// kind, with the capabilities it needs and nothing more (§8.3).
fn manifest_text(plan: &CompilePlan, lib_ident: &str, path: &str, sha256: Option<&str>) -> String {
    let provider = if plan.target == CompileTarget::Wasm { "wasm" } else { "native" };
    let mut text = String::new();
    // `format` belongs to the manifest, not the plugin: it sits above the
    // table, which is what makes the set a 1.1 one (and names a publisher).
    text.push_str("format = \"weave-plugin 1.1\"\n\n");
    text.push_str("[plugin]\n");
    text.push_str("publisher = \"local\"\n");
    text.push_str(&format!("id = \"{lib_ident}\"\n"));
    text.push_str("version = \"0.1.0\"\n");
    text.push_str(&format!("weave = \"{}\"\n", crate::weave_version_range()));
    text.push_str("\n[capabilities]\n");
    if plan.target == CompileTarget::Node {
        text.push_str("threads = true\n");
    }
    if plan.needs_fs {
        // A WASI component never inherits ambient filesystem access: the
        // preopens are what the host grants (§8.3).
        text.push_str("fs = [\"$PROJECT\"]\n");
    }
    text.push_str("\n[[component]]\n");
    text.push_str(&format!("id = \"{lib_ident}.graph\"\n"));
    text.push_str(&format!("provider = \"{provider}\"\n"));
    text.push_str(&format!("path = \"{path}\"\n"));
    text.push_str("contract = \"weave-node 2.0\"\n");
    text.push_str(&format!("nodes = [\"{}\"]\n", plan.kind_name));
    if let Some(hex) = sha256 {
        text.push_str(&format!("sha256 = \"{hex}\"\n"));
    }
    text
}

/// The SHA-256 of a file, lower-case hex: what pins a component (§7).
pub fn sha256_of(path: &Path) -> Result<String, CompileError> {
    let bytes = std::fs::read(path).map_err(|e| CompileError::Build(format!("{}: {e}", path.display())))?;
    let mut hasher = sha2::Sha256::new();
    hasher.update(&bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

/// The `cargo` to run: cargo's own, as cargo tells the build.
fn cargo_binary() -> String {
    std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::{CompiledGraph, Schedule, Suite};
    use std::collections::BTreeSet;

    fn plan(target: CompileTarget, wit: WitContract) -> CompilePlan {
        CompilePlan {
            artifact_name: "my-graph".into(),
            kind_name: "MyGraph".into(),
            target,
            wit,
            graph: CompiledGraph::default(),
            schedule: Schedule::default(),
            suites: BTreeSet::from([Suite::Core, Suite::Stdlib]),
            static_plugins: Vec::new(),
            plugin_sets: Vec::new(),
            needs_fs: false,
            diagnostics: Vec::new(),
        }
    }

    #[test]
    fn a_cache_follows_the_options_first() {
        let opts =
            CompileOptions { target_dir: Some(PathBuf::from("/tmp/explicit")), ..CompileOptions::default() };
        assert_eq!(target_cache(&opts), PathBuf::from("/tmp/explicit"));
    }

    #[test]
    fn an_out_dir_defaults_to_dist() {
        let opts = CompileOptions {
            graph_path: PathBuf::from("graphs/spectrum.weave"),
            ..CompileOptions::default()
        };
        assert_eq!(
            out_dir(&opts, &plan(CompileTarget::Exe, WitContract::Node)),
            PathBuf::from("dist/spectrum")
        );
    }

    #[test]
    fn an_app_project_folder_is_its_own() {
        let cache = Path::new("/c");
        let app = project_dir_of(&plan(CompileTarget::App, WitContract::Node), cache);
        assert_eq!(app, cache.join("projects").join("my-graph-app"));
        // ... and it is the headless CLI's, which keeps the contract in
        // its name.
        let exe = project_dir_of(&plan(CompileTarget::Exe, WitContract::Node), cache);
        assert_eq!(exe, cache.join("projects").join("my-graph-exe-node"));
        assert_ne!(exe, app);
    }

    #[test]
    fn a_manifest_names_one_component_and_its_capabilities() {
        let mut p = plan(CompileTarget::Wasm, WitContract::Node);
        p.needs_fs = true;
        let text = manifest_text(&p, "my_graph", "bin/my-graph.wasm", Some("abc"));
        assert!(text.contains("provider = \"wasm\""));
        assert!(text.contains("fs = [\"$PROJECT\"]"), "{text}");
        assert!(text.contains("nodes = [\"MyGraph\"]"));
        assert!(text.contains("sha256 = \"abc\""));
        assert!(!text.contains("threads"), "a component has no thread capability: {text}");
    }

    /// A scratch folder of this test's own, removed when it drops.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("weave-dev-build-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A set folder with a manifest, a component binary in a subfolder, and
    /// the clutter a source checkout has (`.git`, `target/`).
    fn fake_set(root: &Path) {
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::create_dir_all(root.join("icons")).unwrap();
        std::fs::write(root.join("icons").join("agent.svg"), "<svg/>").unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("target").join("release")).unwrap();
        std::fs::write(root.join("weave-plugin.toml"), "[plugin]\nid = \"silk\"\n").unwrap();
        std::fs::write(root.join("bin").join("silk-weave-plugin.exe"), b"\0bin").unwrap();
        std::fs::write(root.join(".git").join("HEAD"), "ref").unwrap();
        std::fs::write(root.join("target").join("release").join("junk"), "x").unwrap();
    }

    fn set_spec(id: &str, root: &Path) -> crate::compile::PluginSetSpec {
        crate::compile::PluginSetSpec {
            id: id.into(),
            root: root.to_path_buf(),
            kinds: vec!["silk.agent".into()],
            requires: Vec::new(),
        }
    }

    #[test]
    fn an_app_carries_its_plugin_sets_beside_it() {
        let tmp = Scratch::new("bundle");
        let src = tmp.path().join("src").join("silk");
        fake_set(&src);
        let out = tmp.path().join("out");
        let copied = bundle_plugin_sets(&[set_spec("opticswolf/silk", &src)], &out).unwrap();
        let set = out.join(PLUGINS_DIR).join("opticswolf__silk");
        assert!(set.join("weave-plugin.toml").is_file());
        assert_eq!(std::fs::read(set.join("bin").join("silk-weave-plugin.exe")).unwrap(), b"\0bin");
        assert!(!set.join(".git").exists(), "hidden entries stay behind");
        assert!(!set.join("target").exists(), "a build folder stays behind");
        assert!(set.join("icons").join("agent.svg").is_file(), "its icons go along");
        assert_eq!(copied.len(), 3, "{copied:?}");
        // The copy is one the host discovers as a set under `plugins/`.
        let found = weave_plugin::discover(&[out.join(PLUGINS_DIR)], weave_contracts::Policy::default());
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn a_rebundled_set_drops_what_it_no_longer_ships() {
        let tmp = Scratch::new("rebundle");
        let src = tmp.path().join("silk");
        fake_set(&src);
        let out = tmp.path().join("out");
        let stale = out.join(PLUGINS_DIR).join("opticswolf__silk").join("old.dll");
        std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
        std::fs::write(&stale, "old").unwrap();
        bundle_plugin_sets(&[set_spec("opticswolf/silk", &src)], &out).unwrap();
        assert!(!stale.exists());
    }

    #[test]
    fn a_set_without_a_manifest_is_not_bundled() {
        let tmp = Scratch::new("no-manifest");
        let err = bundle_plugin_sets(&[set_spec("a/b", tmp.path())], &tmp.path().join("out")).unwrap_err();
        assert!(err.to_string().contains("weave-plugin.toml"), "{err}");
    }

    #[test]
    fn hyphenated_set_ids_do_not_collide_when_bundled() {
        let tmp = Scratch::new("no-collide");
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        fake_set(&a);
        fake_set(&b);
        let out = tmp.path().join("out");
        let spec_a = set_spec("a/b-c", &a);
        let spec_b = set_spec("a-b/c", &b);
        assert_ne!(spec_a.folder(), spec_b.folder());
        bundle_plugin_sets(&[spec_a, spec_b], &out).unwrap();
        assert!(out.join(PLUGINS_DIR).join("a__b-c").join("weave-plugin.toml").is_file());
        assert!(out.join(PLUGINS_DIR).join("a-b__c").join("weave-plugin.toml").is_file());
    }

    #[test]
    fn only_this_crates_own_products_are_packaged() {
        let p = plan(CompileTarget::Node, WitContract::Node);
        assert!(is_own_product(&p, &["cdylib"], Path::new("/t/my_graph.dll")));
        assert!(!is_own_product(&p, &["rlib"], Path::new("/t/libweave_core-1234.rlib")));
        assert!(!is_own_product(&p, &["cdylib"], Path::new("/t/my_graph.d")));
    }
}

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-dev compile`: a `.weave` graph turned into a standalone artifact
//! (`docs/M7_COMPILER_PLAN.md`).
//!
//! The plan's §5 pipeline lives here, in five stages. [`analyze`] runs the
//! first four: load and verify, the capability check, boundary resolution
//! and pruning, then the static schedule and the minimal crate set. It
//! reads a graph, refuses what the target cannot run (§3), works out the
//! ports the caller drives it through, and hands code generation a
//! [`CompilePlan`]. Nothing in it invokes `cargo`, and nothing in it
//! depends on Silk, GPUI or Python: the whole check must finish in well
//! under 100 ms so a refusal never costs a build.
//!
//! [`codegen`] writes the project and [`build`] compiles and packages it;
//! [`compile`] is the two of them behind one call, with `--check` and
//! `--emit-project` stopping short.
//!
//! Every refusal is a [`Diagnostic`], and a graph is checked in one pass:
//! a file with five unsupported nodes reports all five (§6).

use std::path::{Path, PathBuf};

use serde::Serialize;

pub mod build;
pub mod classify;
pub mod codegen;
pub mod ir;

pub use ir::{
    AppSurfaceSpec, BoundaryPort, CompiledGraph, GraphEdge, GraphNode, IoEntry, IoManifest, KernelClass,
    Schedule, StaticPluginSpec, Suite,
};

/// The exit code every refused compile uses (§6): the graph was read and
/// refused before `cargo` ran.
pub const EX_UNSUPPORTED: u8 = 2;

/// The licence statically linking `silk-*` places an artifact under (§8.1).
pub const AGPL_ONLY: &str = "AGPL-3.0-only";

/// What a compiled graph becomes (§7).
///
/// `--target`'s spelling and its parser both come from the variant list:
/// `IntoStaticStr` spells a target `exe`, and `EnumString` reads one back
/// case-insensitively from the trimmed flag.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, strum::EnumString, strum::IntoStaticStr)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase", ascii_case_insensitive)]
pub enum CompileTarget {
    /// A CLI reading JSON or Arrow on stdin and writing its outputs.
    #[default]
    Exe,
    /// A C-ABI static library with one `evaluate(inputs, outputs)` entry.
    Lib,
    /// A `cdylib` collapsing the subgraph into one reusable Weave node.
    Node,
    /// A `wasm32-wasip2` component.
    Wasm,
    /// A standalone GPUI desktop app (M7.2).
    App,
}

impl CompileTarget {
    pub fn parse(text: &str) -> Option<CompileTarget> {
        <CompileTarget as std::str::FromStr>::from_str(text.trim()).ok()
    }

    pub fn as_str(self) -> &'static str {
        self.into()
    }

    /// `true` for the four targets a class 4 node is refused on (§3).
    pub fn is_headless(self) -> bool {
        !matches!(self, CompileTarget::App)
    }
}

/// The contract a `--target wasm` component exports (§7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum WitContract {
    /// `weave:node@2.0`, a node of the graph.
    #[default]
    Node,
    /// `weave:fn@1.0`, a function.
    Fn,
}

impl WitContract {
    pub fn parse(text: &str) -> Option<WitContract> {
        Some(match text.trim().to_ascii_lowercase().as_str() {
            "node" => WitContract::Node,
            "fn" => WitContract::Fn,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            WitContract::Node => "node",
            WitContract::Fn => "fn",
        }
    }
}

/// How an M7.1 Silk executable answers a tool's `DecisionRequest` without a
/// person at the window (§4 Phase M7.1, §8.5): `--policy`'s three modes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum DecisionPolicy {
    /// Refuse every request, and never inherit a grants file.
    DenyAll,
    /// Refuse what the named grants file does not grant.
    GrantsFile(PathBuf),
    /// Ask on the terminal, as `silk-cli run` does.
    Stdio,
}

impl DecisionPolicy {
    /// Parse `"deny-all"`, `"grants-file:<path>"` or `"stdio"`.
    pub fn parse(text: &str) -> Result<DecisionPolicy, String> {
        let text = text.trim();
        if text.eq_ignore_ascii_case("deny-all") {
            return Ok(DecisionPolicy::DenyAll);
        }
        if text.eq_ignore_ascii_case("stdio") {
            return Ok(DecisionPolicy::Stdio);
        }
        let lower = text.to_ascii_lowercase();
        if lower.starts_with("grants-file:") {
            let path = text["grants-file:".len()..].trim();
            if path.is_empty() {
                return Err("`--policy grants-file:` needs a path".into());
            }
            return Ok(DecisionPolicy::GrantsFile(PathBuf::from(path)));
        }
        Err(format!("`--policy {text}` is not a policy: deny-all, grants-file:<path> or stdio"))
    }

    /// The policy as `--policy` spells it, and as the generated graph spec
    /// saves it.
    pub fn as_str(&self) -> String {
        match self {
            DecisionPolicy::DenyAll => "deny-all".into(),
            DecisionPolicy::GrantsFile(path) => format!("grants-file:{}", path.display()),
            DecisionPolicy::Stdio => "stdio".into(),
        }
    }
}

/// Everything the command line says about one compile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompileOptions {
    /// The `.weave` file to compile.
    pub graph_path: PathBuf,
    pub target: CompileTarget,
    /// The artifact's path (default `./dist/<graph-stem>`).
    pub out: Option<PathBuf>,
    /// The artifact/crate identifier (default the graph file's stem).
    pub name: Option<String>,
    /// `--features`: only `silk` exists, and it is M7.1/M7.2.
    pub features: Vec<String>,
    pub wit: WitContract,
    /// An explicit input/output mapping (see [`IoManifest`]).
    pub io_manifest: Option<PathBuf>,
    /// Fire each `Action`-gated saver once per headless evaluation.
    pub headless_actions: bool,
    /// `--target app`: expose top-level inputs and displays with no mirror.
    pub auto_surface: bool,
    /// M7.1 Silk `exe`: `deny-all` | `grants-file:<path>` | `stdio`.
    pub policy: Option<String>,
    /// Skip LTO and release optimizations.
    pub debug: bool,
    /// Validate and plan only; write nothing.
    pub check_only: bool,
    /// Write the generated project here without building it.
    pub emit_project: Option<PathBuf>,
    /// Machine-readable diagnostics and metadata.
    pub json: bool,
    /// Where `cargo` builds (a shared cache by default).
    pub target_dir: Option<PathBuf>,
    /// Folders holding `weave-plugin.toml` files to resolve unknown classes.
    pub plugin_roots: Vec<PathBuf>,
}

impl CompileOptions {
    /// `true` when `--features` asks for Silk, i.e. an M7.1 headless Silk
    /// `exe` rather than a pure-compute artifact.
    pub fn has_silk(&self) -> bool {
        self.features.iter().any(|feature| feature.trim().eq_ignore_ascii_case("silk"))
    }
}

/// How bad a [`Diagnostic`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagSeverity {
    Error,
    Warning,
    Info,
}

impl DiagSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            DiagSeverity::Error => "error",
            DiagSeverity::Warning => "warning",
            DiagSeverity::Info => "info",
        }
    }
}

/// One refusal or note about one node (or about the graph as a whole when
/// it names no node).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    /// `WC001`..`WC006`, `WC_PARSE`, `WC_CYCLE`, `WC_PRUNED`, ...
    pub code: String,
    pub severity: DiagSeverity,
    pub node_uid: Option<String>,
    pub node_class: Option<String>,
    pub node_title: Option<String>,
    pub message: String,
    /// What to do about it.
    pub fix: Option<String>,
}

impl Diagnostic {
    pub fn new(code: &str, severity: DiagSeverity, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            code: code.into(),
            severity,
            node_uid: None,
            node_class: None,
            node_title: None,
            message: message.into(),
            fix: None,
        }
    }

    /// An error about the graph as a whole.
    pub fn error(code: &str, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(code, DiagSeverity::Error, message)
    }

    /// The same diagnostic, pinned to the node it is about.
    pub fn at(mut self, uid: &str, class_name: &str, title: &str) -> Diagnostic {
        self.node_uid = Some(uid.into());
        self.node_class = Some(class_name.into());
        self.node_title = Some(title.into());
        self
    }

    /// The same diagnostic, with its fix hint.
    pub fn fixing(mut self, fix: impl Into<String>) -> Diagnostic {
        self.fix = Some(fix.into());
        self
    }
}

/// Stages 1-4's result: everything code generation needs, and nothing it
/// has to ask the graph file for again (§5.3).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CompilePlan {
    /// The crate/artifact name, sanitized (`my-graph`).
    pub artifact_name: String,
    /// The node kind's Rust type name (`MyGraph`).
    pub kind_name: String,
    pub target: CompileTarget,
    pub wit: WitContract,
    /// The surviving graph, with its state embedded.
    pub graph: CompiledGraph,
    /// Its static parallel plan.
    pub schedule: Schedule,
    /// The kernel crates to link: only the ones a surviving node needs.
    pub suites: std::collections::BTreeSet<Suite>,
    /// The Rust plugin crates compiled in.
    pub static_plugins: Vec<StaticPluginSpec>,
    /// `true` when a surviving node touches the filesystem (`--target wasm`
    /// declares its preopens).
    pub needs_fs: bool,
    /// M7.1 only: the decision policy the compiled executable runs under,
    /// `None` for every pure-compute compile.
    pub silk_policy: Option<DecisionPolicy>,
    /// Infos and warnings (`WC_PRUNED`), in node order.
    pub diagnostics: Vec<Diagnostic>,
}

impl CompilePlan {
    /// `true` when nothing in the plan is an error, i.e. it may be built.
    pub fn is_buildable(&self) -> bool {
        !self.diagnostics.iter().any(|d| d.severity == DiagSeverity::Error)
    }
}

/// Why `analyze` refused a graph.
#[derive(Clone, Debug, PartialEq)]
pub enum AnalyzeError {
    /// The file could not be read at all.
    Io(String),
    /// The graph was read and refused; every offending node is listed
    /// (exit code [`EX_UNSUPPORTED`]).
    Unsupported { diagnostics: Vec<Diagnostic> },
}

impl AnalyzeError {
    /// The process exit code this refusal uses (§6).
    pub fn exit_code(&self) -> u8 {
        match self {
            AnalyzeError::Io(_) => 1,
            AnalyzeError::Unsupported { .. } => EX_UNSUPPORTED,
        }
    }

    /// The diagnostics this refusal reported (`WC001`-`WC006`, `WC_PARSE`,
    /// `WC_CYCLE`), empty for an unreadable file.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        match self {
            AnalyzeError::Io(_) => &[],
            AnalyzeError::Unsupported { diagnostics } => diagnostics,
        }
    }
}

impl std::fmt::Display for AnalyzeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AnalyzeError::Io(why) => write!(f, "{why}"),
            AnalyzeError::Unsupported { diagnostics } => {
                let errors = diagnostics.iter().filter(|d| d.severity == DiagSeverity::Error).count();
                write!(
                    f,
                    "the graph is unsupported ({errors} error(s) over {} diagnostic(s))",
                    diagnostics.len()
                )
            }
        }
    }
}

impl std::error::Error for AnalyzeError {}

/// Run stages 1-4 on `opts.graph_path`: load, check every node against the
/// target, resolve the boundary ports, prune what nothing needs, and plan
/// the schedule and the crate set.
pub fn analyze(opts: &CompileOptions) -> Result<CompilePlan, AnalyzeError> {
    classify::analyze(opts)
}

/// What a finished compile produced, and where (§7).
#[derive(Clone, Debug, Serialize)]
pub struct CompileResult {
    /// The crate/artifact name.
    pub artifact_name: String,
    /// The node kind a `node`/`wasm` build serves.
    pub kind_name: String,
    pub target: CompileTarget,
    pub wit: WitContract,
    /// The folder the target was packaged into.
    pub out_dir: PathBuf,
    /// The packaged files, in write order.
    pub artifacts: Vec<PathBuf>,
    /// A `wasm` component's SHA-256 pin.
    pub sha256: Option<String>,
    /// The generated crate, when one was written.
    pub project_dir: Option<PathBuf>,
    /// The kernel suites the artifact links.
    pub suites: Vec<String>,
    /// Whether the artifact links Silk (`--features silk`).
    pub silk: bool,
    /// The licence linking Silk places the artifact under, when it does.
    pub license: Option<String>,
    /// Whether the graph touches the filesystem (declared for `wasm`).
    pub needs_fs: bool,
    /// The infos and warnings of the analysis (`WC_PRUNED`).
    pub diagnostics: Vec<Diagnostic>,
    /// What cargo rendered, for `--json` consumers.
    pub notes: Vec<String>,
}

/// Why `compile` stopped.
#[derive(Clone, Debug, PartialEq)]
pub enum CompileError {
    /// The graph was read and refused (exit code [`EX_UNSUPPORTED`]).
    Unsupported { diagnostics: Vec<Diagnostic> },
    /// The graph file could not be read.
    Io(String),
    /// The generated project could not be written.
    Emit(String),
    /// `cargo` failed, or produced nothing the target packages.
    Build(String),
}

impl CompileError {
    /// The process exit code this error uses: 2 for a refusal (§6), 1 for
    /// anything that went wrong after the graph was accepted.
    pub fn exit_code(&self) -> u8 {
        match self {
            CompileError::Unsupported { .. } => EX_UNSUPPORTED,
            _ => 1,
        }
    }

    /// The diagnostics a refusal reported, empty for every other error.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        match self {
            CompileError::Unsupported { diagnostics } => diagnostics,
            _ => &[],
        }
    }
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompileError::Unsupported { diagnostics } => {
                let errors = diagnostics.iter().filter(|d| d.severity == DiagSeverity::Error).count();
                write!(
                    f,
                    "the graph is unsupported ({errors} error(s) over {} diagnostic(s))",
                    diagnostics.len()
                )
            }
            CompileError::Io(why) | CompileError::Emit(why) | CompileError::Build(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for CompileError {}

impl From<AnalyzeError> for CompileError {
    fn from(error: AnalyzeError) -> CompileError {
        match error {
            AnalyzeError::Io(why) => CompileError::Io(why),
            AnalyzeError::Unsupported { diagnostics } => CompileError::Unsupported { diagnostics },
        }
    }
}

/// The whole pipeline: analyze (§5 stages 1-4), then emit the project
/// (`--check` / `--emit-project`) or emit, build and package it.
pub fn compile(opts: &CompileOptions) -> Result<CompileResult, CompileError> {
    let plan = analyze(opts)?;
    if opts.check_only {
        return Ok(CompileResult {
            artifact_name: plan.artifact_name.clone(),
            kind_name: plan.kind_name.clone(),
            target: plan.target,
            wit: plan.wit,
            out_dir: build::out_dir(opts, &plan),
            artifacts: Vec::new(),
            sha256: None,
            project_dir: None,
            suites: plan.suites.iter().map(|s| format!("{s:?}").to_ascii_lowercase()).collect(),
            silk: plan.suites.contains(&Suite::Silk),
            license: plan.suites.contains(&Suite::Silk).then(|| AGPL_ONLY.to_string()),
            needs_fs: plan.needs_fs,
            diagnostics: plan.diagnostics.clone(),
            notes: Vec::new(),
        });
    }
    if let Some(dir) = &opts.emit_project {
        let emitted = build::emit_only(&plan, dir, opts)?;
        return Ok(CompileResult {
            artifact_name: plan.artifact_name.clone(),
            kind_name: plan.kind_name.clone(),
            target: plan.target,
            wit: plan.wit,
            // Nothing was packaged: `--emit-project` stops at the crate.
            out_dir: plan_out_dir(opts, &plan),
            artifacts: emitted.files,
            sha256: None,
            project_dir: Some(emitted.dir),
            suites: plan.suites.iter().map(|s| format!("{s:?}").to_ascii_lowercase()).collect(),
            silk: plan.suites.contains(&Suite::Silk),
            license: plan.suites.contains(&Suite::Silk).then(|| AGPL_ONLY.to_string()),
            needs_fs: plan.needs_fs,
            diagnostics: plan.diagnostics.clone(),
            notes: Vec::new(),
        });
    }
    build::build(&plan, opts)
}

/// [`build::out_dir`], for the paths a `--check` run reports.
fn plan_out_dir(opts: &CompileOptions, plan: &CompilePlan) -> PathBuf {
    build::out_dir(opts, plan)
}

/// The refusal as the plan's §6 shows it: one `error[CODE]:` heading per
/// code, one `- node` line per offending node, its `fix:` line beneath.
pub fn format_diagnostics_text(graph_path: &Path, target: CompileTarget, diags: &[Diagnostic]) -> String {
    use std::fmt::Write as _;

    let stem = graph_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut out = String::new();
    // Grouped by code in first-seen order, so the first node's problem
    // reads first and the count per code is exact.
    let mut groups: Vec<(String, DiagSeverity, Vec<&Diagnostic>)> = Vec::new();
    for diag in diags {
        match groups.iter_mut().find(|(code, _, _)| *code == diag.code) {
            Some((_, severity, items)) => {
                if diag.severity < *severity {
                    *severity = diag.severity;
                }
                items.push(diag);
            }
            None => groups.push((diag.code.clone(), diag.severity, vec![diag])),
        }
    }
    for (code, severity, items) in groups {
        // The heading names what the target refuses, the way §6 shows it; a
        // diagnostic about the graph as a whole has no node count to state.
        let nodes = items.iter().filter(|d| d.node_uid.is_some()).count();
        if nodes == 0 {
            let _ =
                writeln!(out, "{}[{code}]: `{stem}` for `--target {}`", severity.as_str(), target.as_str());
        } else {
            let _ = writeln!(
                out,
                "{}[{code}]: target `{}` refuses {nodes} node(s) in `{stem}`",
                severity.as_str(),
                target.as_str()
            );
        }
        for diag in items {
            match (&diag.node_uid, &diag.node_class, &diag.node_title) {
                (Some(uid), Some(class), Some(title)) => {
                    let _ = writeln!(out, "  - node `{uid}` (`{class}` — \"{title}\"): {}", diag.message);
                }
                _ => {
                    let _ = writeln!(out, "  - {}", diag.message);
                }
            }
            if let Some(fix) = &diag.fix {
                let _ = writeln!(out, "    fix: {fix}");
            }
        }
    }
    if out.is_empty() {
        let _ = writeln!(out, "{}: `{}` compiles cleanly", target.as_str(), stem);
    }
    out
}

/// The same refusal for `--json`: the diagnostics whole, plus what a CI job
/// needs to decide.
pub fn format_diagnostics_json(
    graph_path: &Path,
    target: CompileTarget,
    diags: &[Diagnostic],
) -> serde_json::Value {
    let errors = diags.iter().filter(|d| d.severity == DiagSeverity::Error).count();
    serde_json::json!({
        "format": "weave-compile-diagnostics-1",
        "graph": graph_path.to_string_lossy(),
        "target": target.as_str(),
        "ok": errors == 0,
        "errors": errors,
        "diagnostics": diags,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_spells_and_reads_back_as_the_flag_says() {
        assert_eq!(CompileTarget::App.as_str(), "app");
        assert_eq!(CompileTarget::Wasm.as_str(), "wasm");
        // `--target` is trimmed and case-insensitive, as the flag always was.
        assert_eq!(CompileTarget::parse(" app "), Some(CompileTarget::App));
        assert_eq!(CompileTarget::parse("NODE"), Some(CompileTarget::Node));
        assert_eq!(CompileTarget::parse(""), None);
        assert_eq!(CompileTarget::parse("wasm32"), None);
    }
}

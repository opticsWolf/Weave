// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-dev`: the node developer's CLI.
//!
//! ```text
//! weave-dev scaffold <lang> <dir> [--kind NAME] [--sdk DIR] [--force]
//! weave-dev build <dir> [--target library|process|wasm] [--release] [--target-dir DIR]
//! weave-dev check <dir> [--plugin ID] [--clippy] [--target-dir DIR] [--json] [--drafts]
//! weave-dev conform <set_dir>... [--component ID] [--runs N] [--tolerance X] [--time-ms MS]
//!                   [--memory-mb MB] [--fuel N|none] [--json] [--drafts]
//! weave-dev prove <candidate_set> --against <reference_set> [--variants N] [--tolerance X]
//!                 [--time-ms MS] [--json] [--drafts]
//! weave-dev bench <set_dir> [--runs N] [--time-ms MS] [--json] [--drafts]
//! weave-dev compile <graph.weave> --target <exe|lib|node|wasm|app> [OPTIONS]
//! weave-dev serve [<set_dir>...] [--headless|--mcp] [--tcp ADDR] [--session FILE]
//!                 [--project DIR] [--grant-new]
//! ```
//!
//! Exit status: 0 with no error finding, 1 with one (or a failed build),
//! 2 on a usage error, or input that cannot be read or started. A compile
//! refusal is also 2 (`EX_UNSUPPORTED`): the graph was read and turned
//! down before `cargo` ran.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use weave_control::native::NativeSession;
use weave_control::server::{Protocol, Server};
use weave_control::{Control, Session};
use weave_dev::build_any;
use weave_dev::compile::{
    analyze, compile, format_diagnostics_json, format_diagnostics_text, CompileError, CompileOptions,
    CompileTarget, WitContract,
};
use weave_dev::{check, has_errors, policy, scaffold, sdk_dir, CheckOptions, Target};
use weave_lint::Finding;
use weave_provider::conform::{conform_set, lines, Options};
use weave_provider::prove::{bench_set, prove_sets, ProveOptions};

const USAGE: &str = "usage: weave-dev <command> ...

  scaffold <lang> <dir> [--kind NAME] [--sdk DIR] [--force]
      write a node set to start from (lang: rust, c, cpp, ts, python)
  build <dir> [--target library|process|wasm] [--release] [--target-dir DIR]
      build it (cargo, or the C compiler); the artefact goes where the set
      manifest names it. TypeScript and Python run from source: nothing to build
  check <dir> [--plugin ID] [--clippy] [--target-dir DIR] [--json] [--drafts]
      lint the manifest, the built declarations (tier 1) and the source (tier 3:
      Weave's rules, plus clippy, clang-tidy, tsc or Ruff when installed)
  conform <set_dir>... [--component ID] [--runs N] [--tolerance X] [--time-ms MS]
                       [--memory-mb MB] [--fuel N|none] [--json] [--drafts]
      run the built set's examples in the harness (tier 2)
  prove <candidate_set> --against <reference_set> [--variants N] [--tolerance X] [--time-ms MS] [--json]
      hold a candidate to a reference over its examples and scaled variants
  bench <set_dir> [--runs N] [--time-ms MS] [--json]
      time each kind's examples
  compile <graph.weave> --target <exe|lib|node|wasm|app> [OPTIONS]
      compile a .weave graph into a standalone artifact, linking only the
      kernel crates it needs (no Python; no GPUI unless the target is `app`;
      Silk only with `--features silk`)
        -o, --out <PATH>     output folder (default ./dist/<graph-stem>)
            --name <IDENT>   artifact/crate/node name (default the graph's stem)
            --features <LIST>  optional feature sets: `silk` links Silk's runtime,
                              in a headless `--target exe` (M7.1, which needs
                              `--policy`) or in a `--target app` window (M7.2)
            --wit <node|fn>  --target wasm's contract (default node)
            --io-manifest <FILE>  explicit input/output port mapping
            --headless-actions    fire each Action-gated saver once per run
            --auto-surface   --target app: show top-level inputs and displays
                              when the graph mirrors none
            --policy <MODE>  M7.1 `--target exe --features silk` only: how a tool
                              call is answered without a window -- deny-all |
                              grants-file:<path> | stdio (required, and the
                              executable is AGPL-3.0-only). An app answers its
                              decisions in the window: no policy is taken
            --debug          skip LTO and release optimizations
            --check          validate and plan only; build nothing
            --emit-project <DIR>  write the generated crate without building
            --target-dir <DIR>    where cargo builds (default ~/.weave/cache/compile-target)
            --plugin-root <DIR>   a folder of weave-plugin.toml sets (repeatable)
            --json           machine-readable diagnostics and metadata
  serve [<set_dir>...] [--headless|--mcp] [--tcp ADDR] [--session FILE] [--project DIR] [--grant-new]
      a headless Weave with the sets loaded (default .), serving the control API
      (JSON-RPC, or MCP) on stdio or TCP

exit: 0 clean, 1 an error finding or a failed build, 2 a usage error or unreadable input";

/// A usage or input error: exit 2.
struct Usage(String);

impl From<String> for Usage {
    fn from(s: String) -> Self {
        Usage(s)
    }
}

/// Why a command did not finish, and with which exit code.
enum Failure {
    /// The command line is wrong: print the usage, exit 2.
    Usage(String),
    /// The graph was refused (`WC001`-`WC006`): the diagnostics are already
    /// printed, and the exit code is `EX_UNSUPPORTED`.
    Refused,
    /// Anything that went wrong after the input was accepted: exit 1.
    Failed(String),
}

impl From<Usage> for Failure {
    fn from(Usage(message): Usage) -> Failure {
        Failure::Usage(message)
    }
}

/// A command that could not read or start its input: exit 2, as before.
impl From<String> for Failure {
    fn from(message: String) -> Failure {
        Failure::Usage(message)
    }
}

/// The arguments after the command: flags and their values, and the rest.
struct Args {
    items: Vec<String>,
}

impl Args {
    fn flag(&mut self, name: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|a| a != name);
        self.items.len() != before
    }
    fn value(&mut self, name: &str) -> Result<Option<String>, Usage> {
        let Some(i) = self.items.iter().position(|a| a == name) else { return Ok(None) };
        if i + 1 >= self.items.len() {
            return Err(Usage(format!("{name} needs a value")));
        }
        let v = self.items.remove(i + 1);
        self.items.remove(i);
        Ok(Some(v))
    }
    fn parsed<T: std::str::FromStr>(&mut self, name: &str) -> Result<Option<T>, Usage> {
        match self.value(name)? {
            None => Ok(None),
            Some(v) => v.parse().map(Some).map_err(|_| Usage(format!("{name}: not a number: {v:?}"))),
        }
    }
    /// Every occurrence of a repeatable flag's values, in command-line order.
    fn values(&mut self, name: &str) -> Result<Vec<String>, Usage> {
        let mut out = Vec::new();
        while let Some(value) = self.value(name)? {
            out.push(value);
        }
        Ok(out)
    }
    /// The positional arguments left; an unknown `--flag` is an error.
    fn rest(self) -> Result<Vec<String>, Usage> {
        if let Some(f) = self.items.iter().find(|a| a.starts_with("--")) {
            return Err(Usage(format!("unknown option {f}")));
        }
        Ok(self.items)
    }
}

fn report(findings: &[Finding], json: bool, tier: u8) {
    if json {
        println!("{}", serde_json::json!({"tier": tier, "findings": findings}));
    } else {
        for l in lines(findings) {
            println!("{l}");
        }
    }
}

fn harness(args: &mut Args) -> Result<Options, Usage> {
    let mut opts = Options::default();
    if let Some(ms) = args.parsed::<u64>("--time-ms")? {
        opts.time = Duration::from_millis(ms);
    }
    if let Some(t) = args.parsed("--tolerance")? {
        opts.tolerance = t;
    }
    Ok(opts)
}

fn run(command: &str, mut args: Args) -> Result<bool, Failure> {
    match command {
        "scaffold" => {
            let kind = args.value("--kind")?;
            let sdk = args.value("--sdk")?.map(PathBuf::from).unwrap_or_else(sdk_dir);
            let force = args.flag("--force");
            let rest = args.rest()?;
            let [lang, dir] = rest.as_slice() else {
                return Err(Failure::Usage("scaffold takes <lang> <dir>".into()));
            };
            let made = scaffold(lang, &PathBuf::from(dir), kind.as_deref(), &sdk, force)?;
            for p in &made.written {
                eprintln!("wrote {}", p.display());
            }
            println!("{} ({} with kind {})", made.dir.display(), made.crate_name, made.kind);
            Ok(true)
        }
        "build" => {
            let target = match args.value("--target")? {
                None => Target::Library,
                Some(t) => Target::parse(&t)
                    .ok_or_else(|| Usage(format!("--target {t:?}: library, process or wasm")))?,
            };
            let release = args.flag("--release");
            let target_dir = args.value("--target-dir")?.map(PathBuf::from);
            let rest = args.rest()?;
            let [dir] = rest.as_slice() else { return Err(Failure::Usage("build takes <dir>".into())) };
            match build_any(&PathBuf::from(dir), target, release, target_dir.as_deref()) {
                Ok(built) => {
                    if built.from_source {
                        eprintln!("nothing to build: Weave runs the script itself");
                    }
                    println!("{}", built.artefact.display());
                    if let Some(p) = built.placed {
                        eprintln!("copied to {}", p.display());
                    }
                    Ok(true)
                }
                Err(e) => {
                    eprintln!("weave-dev build: {e}");
                    Ok(false)
                }
            }
        }
        "compile" => {
            let opts = compile_options(args)?;
            compile_one(&opts)
        }
        "check" => {
            let json = args.flag("--json");
            let opts = CheckOptions {
                plugin: args.value("--plugin")?,
                clippy: args.flag("--clippy"),
                target_dir: args.value("--target-dir")?.map(PathBuf::from),
                drafts: args.flag("--drafts"),
            };
            let rest = args.rest()?;
            let [dir] = rest.as_slice() else { return Err(Failure::Usage("check takes <dir>".into())) };
            let found = check(&PathBuf::from(dir), &opts)?;
            report(&found, json, 1);
            Ok(!has_errors(&found))
        }
        "conform" => {
            let json = args.flag("--json");
            let drafts = args.flag("--drafts");
            let component = args.value("--component")?;
            let mut opts = harness(&mut args)?;
            if let Some(n) = args.parsed("--runs")? {
                opts.runs = n;
            }
            if let Some(mb) = args.parsed::<usize>("--memory-mb")? {
                opts.memory = mb << 20;
            }
            if let Some(f) = args.value("--fuel")? {
                opts.fuel = if f == "none" {
                    None
                } else {
                    Some(f.parse().map_err(|_| Usage(format!("--fuel {f:?}")))?)
                };
            }
            let sets = args.rest()?;
            if sets.is_empty() {
                return Err(Failure::Usage("conform takes <set_dir>...".into()));
            }
            let mut all = Vec::new();
            for set in &sets {
                all.extend(
                    conform_set(&PathBuf::from(set), component.as_deref(), &opts, policy(drafts))
                        .map_err(|e| Usage(format!("{set}: {e}")))?,
                );
            }
            report(&all, json, 2);
            Ok(!has_errors(&all))
        }
        "prove" => {
            let json = args.flag("--json");
            let drafts = args.flag("--drafts");
            let against = args
                .value("--against")?
                .ok_or_else(|| Usage("prove needs --against <reference_set>".into()))?;
            let mut opts = ProveOptions { harness: harness(&mut args)?, ..Default::default() };
            if let Some(n) = args.parsed("--variants")? {
                opts.variants = n;
            }
            let rest = args.rest()?;
            let [candidate] = rest.as_slice() else {
                return Err(Failure::Usage("prove takes <candidate_set>".into()));
            };
            let proof =
                prove_sets(&PathBuf::from(candidate), &PathBuf::from(&against), &opts, policy(drafts))?;
            report(&proof.findings, json, 2);
            eprintln!("weave-dev prove: {} of {} case(s) agree", proof.agreed, proof.cases);
            Ok(!has_errors(&proof.findings) && proof.cases > 0)
        }
        "bench" => {
            let json = args.flag("--json");
            let drafts = args.flag("--drafts");
            let mut opts = ProveOptions { harness: harness(&mut args)?, ..Default::default() };
            if let Some(n) = args.parsed("--runs")? {
                opts.runs = n;
            }
            let rest = args.rest()?;
            let [set] = rest.as_slice() else { return Err(Failure::Usage("bench takes <set_dir>".into())) };
            let found = bench_set(&PathBuf::from(set), &opts, policy(drafts))?;
            report(&found, json, 2);
            Ok(!has_errors(&found))
        }
        "serve" => {
            let protocol = match (args.flag("--headless"), args.flag("--mcp")) {
                (true, true) => return Err(Failure::Usage("--headless and --mcp: one or the other".into())),
                (_, true) => Protocol::Mcp,
                _ => Protocol::Control,
            };
            let tcp = args.value("--tcp")?;
            let session_file = args.value("--session")?;
            let project = args.value("--project")?.map(PathBuf::from);
            let grant_new = args.flag("--grant-new");
            let mut sets: Vec<PathBuf> = args.rest()?.into_iter().map(PathBuf::from).collect();
            if sets.is_empty() {
                sets.push(PathBuf::from("."));
            }
            serve(sets, protocol, tcp, session_file, project, grant_new)?;
            Ok(true)
        }
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(true)
        }
        other => Err(Failure::Usage(format!("no command {other:?}"))),
    }
}

/// Serve Weave's control API (JSON-RPC, or MCP) over the native catalog
/// and the developer's sets, loaded at the start: a headless Weave to
/// drive the set under development from a script, a test or an agent.
fn serve(
    sets: Vec<PathBuf>,
    protocol: Protocol,
    tcp: Option<String>,
    session_file: Option<String>,
    project: Option<PathBuf>,
    grant_new: bool,
) -> Result<(), Usage> {
    for set in &sets {
        if !set.is_dir() {
            return Err(Usage(format!("{}: not a folder", set.display())));
        }
    }
    let grants = project.as_ref().map(|p| p.join(".weave").join("grants.json"));
    let mut session = NativeSession::with_plugins(sets, grants.as_deref(), grant_new, project)?;
    // Standard output is the protocol's from here on: reports go to stderr.
    match session.plugins_load(None) {
        Ok(report) => eprintln!("weave-dev serve: loaded {report}"),
        Err(e) => return Err(Usage(format!("plugins.load: {}", e.message))),
    }
    if let Some(path) = session_file {
        let text = std::fs::read_to_string(&path).map_err(|e| Usage(format!("{path}: {e}")))?;
        session.load(&text).map_err(|e| Usage(format!("{path}: {}", e.message)))?;
    }
    // The plugin methods are weave-control 1.1-draft.
    let mut control = Control::new().with_drafts(true);
    let mut server = Server::new();
    match tcp {
        Some(addr) => {
            let local =
                server.listen_tcp(&addr, protocol).map_err(|e| Usage(format!("--tcp {addr}: {e}")))?;
            eprintln!("weave-dev serve: listening on {local}");
        }
        None => {
            server.attach_stdio(protocol);
        }
    }
    server.serve(&mut control, &mut session, None);
    Ok(())
}

/// `compile`'s flags (`docs/M7_COMPILER_PLAN.md` §2), as a plan's options.
fn compile_options(mut args: Args) -> Result<CompileOptions, Usage> {
    let target = args
        .value("--target")?
        .ok_or_else(|| Usage("compile needs --target <exe|lib|node|wasm|app>".to_string()))?;
    let target = CompileTarget::parse(&target)
        .ok_or_else(|| Usage(format!("--target {target:?}: exe, lib, node, wasm or app")))?;
    let wit = match args.value("--wit")? {
        None => WitContract::Node,
        Some(text) => {
            WitContract::parse(&text).ok_or_else(|| Usage(format!("--wit {text:?}: node or fn")))?
        }
    };
    // `--features` takes a list, and may be given more than once.
    let mut features: Vec<String> = Vec::new();
    for value in args.values("--features")? {
        for part in value.split(',') {
            let part = part.trim();
            if !part.is_empty() {
                features.push(part.to_string());
            }
        }
    }
    let plugin_roots: Vec<PathBuf> = args.values("--plugin-root")?.into_iter().map(PathBuf::from).collect();
    let out = match args.value("--out")? {
        Some(path) => Some(PathBuf::from(path)),
        None => args.value("-o")?.map(PathBuf::from),
    };
    let options = CompileOptions {
        target,
        wit,
        out,
        name: args.value("--name")?,
        features,
        io_manifest: args.value("--io-manifest")?.map(PathBuf::from),
        headless_actions: args.flag("--headless-actions"),
        auto_surface: args.flag("--auto-surface"),
        policy: args.value("--policy")?,
        debug: args.flag("--debug"),
        check_only: args.flag("--check"),
        emit_project: args.value("--emit-project")?.map(PathBuf::from),
        json: args.flag("--json"),
        target_dir: args.value("--target-dir")?.map(PathBuf::from),
        plugin_roots,
        ..CompileOptions::default()
    };
    let rest = args.rest()?;
    let [graph] = rest.as_slice() else {
        return Err(Usage("compile takes <graph.weave>".into()));
    };
    Ok(CompileOptions { graph_path: PathBuf::from(graph), ..options })
}

/// Run one compile: the diagnostics of a refusal, else the artifact's
/// metadata (§6, §7).
fn compile_one(opts: &CompileOptions) -> Result<bool, Failure> {
    if opts.check_only {
        // A check stops at the analysis: no project, no cargo.
        return match analyze(opts) {
            Ok(plan) => {
                let text = format_diagnostics_text(&opts.graph_path, opts.target, &plan.diagnostics);
                if opts.json {
                    let value = serde_json::json!({
                        "format": "weave-compile-plan-1",
                        "graph": opts.graph_path.to_string_lossy(),
                        "target": opts.target.as_str(),
                        "wit": opts.wit.as_str(),
                        "ok": true,
                        "artifact": plan.artifact_name,
                        "kind": plan.kind_name,
                        "suites": plan.suites.iter().map(|s| format!("{s:?}").to_ascii_lowercase()).collect::<Vec<_>>(),
                        "silk": plan.suites.contains(&weave_dev::compile::Suite::Silk),
                        "needs_fs": plan.needs_fs,
                        "nodes": plan.graph.nodes.len(),
                        "inputs": plan.graph.inputs,
                        "outputs": plan.graph.outputs,
                        "surfaces": plan.graph.app_surfaces,
                        "diagnostics": plan.diagnostics,
                    });
                    println!("{}", serde_json::to_string_pretty(&value).unwrap_or_default());
                } else {
                    print!("{text}");
                }
                Ok(true)
            }
            Err(error) => Err(refusal(opts, error.into())?),
        };
    }
    match compile(opts) {
        Ok(result) => {
            if opts.json {
                println!("{}", serde_json::to_string_pretty(&result).unwrap_or_default());
            } else {
                for artifact in &result.artifacts {
                    println!("{}", artifact.display());
                }
                let wit = match result.target {
                    CompileTarget::Wasm => format!(" --wit {}", result.wit.as_str()),
                    _ => String::new(),
                };
                eprintln!(
                    "weave-dev compile: {} ({}{wit}) in {}",
                    result.artifact_name,
                    result.target.as_str(),
                    result.out_dir.display()
                );
                for note in &result.notes {
                    eprintln!("{note}");
                }
            }
            for diagnostic in &result.diagnostics {
                eprintln!("{}[{}]: {}", diagnostic.severity.as_str(), diagnostic.code, diagnostic.message);
            }
            Ok(true)
        }
        Err(error) => Err(refusal(opts, error)?),
    }
}

/// Print a refusal the way §6 shows it, and answer the failure that carries
/// its exit code.
fn refusal(opts: &CompileOptions, error: CompileError) -> Result<Failure, Failure> {
    match error {
        CompileError::Unsupported { diagnostics } => {
            if opts.json {
                let value = format_diagnostics_json(&opts.graph_path, opts.target, &diagnostics);
                println!("{}", serde_json::to_string_pretty(&value).unwrap_or_default());
            } else {
                eprint!("{}", format_diagnostics_text(&opts.graph_path, opts.target, &diagnostics));
            }
            Err(Failure::Refused)
        }
        other => Err(Failure::Failed(format!("weave-dev compile: {other}"))),
    }
}

fn main() -> ExitCode {
    let mut argv = std::env::args().skip(1);
    let Some(command) = argv.next() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match run(&command, Args { items: argv.collect() }) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(Failure::Usage(e)) => {
            eprintln!("weave-dev {command}: {e}\n\n{USAGE}");
            ExitCode::from(2)
        }
        Err(Failure::Refused) => ExitCode::from(2),
        Err(Failure::Failed(e)) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}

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
//! weave-dev sidecar list [--manifest <FILE>] [--platform <TARGET>] [--json]
//! weave-dev sidecar status [--dir <DIR>] [--manifest <FILE>] [--platform <TARGET>] [--json]
//! weave-dev sidecar verify [--manifest <FILE>] [--strict] [--json]
//! weave-dev sidecar install <llama-server|okf|all> [--backend <MODE>] [OPTIONS]
//! weave-dev serve [<set_dir>...] [--headless|--mcp] [--tcp ADDR] [--session FILE]
//!                 [--project DIR] [--grant-new]
//! ```
//!
//! Exit status: 0 with no error finding, 1 with one (or a failed build),
//! 2 on a usage error, or input that cannot be read or started. A compile
//! refusal is also 2 (`EX_UNSUPPORTED`): the graph was read and turned
//! down before `cargo` ran.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use weave_control::native::NativeSession;
use weave_control::server::{Protocol, Server, TcpOptions};
use weave_control::{Control, Session};
use weave_dev::build_any;
use weave_dev::compile::{
    analyze, compile, format_diagnostics_json, format_diagnostics_text, CompileError, CompileOptions,
    CompileTarget, WitContract,
};
use weave_dev::sidecar::{
    self, discover_status, install_sidecar, load_manifest, verify_manifest, InstallOptions, SidecarEntry,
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
  sidecar list [--manifest <FILE>] [--platform <TARGET>] [--json]
      the pinned sidecar releases (llama-server, okf) for a platform
  sidecar status [--dir <DIR>] [--manifest <FILE>] [--platform <TARGET>] [--json]
      which sidecars this machine has, where they were found, and whether
      their bytes still match the receipt an install wrote
  sidecar verify [--manifest <FILE>] [--strict] [--json]
      check the manifest: the schema, unique rows, URLs and 64-hex SHA-256
      pins (--strict also fails on a PENDING_PIN row, which cannot install)
  sidecar install <llama-server|okf|all> [--backend <MODE>] [--platform <TARGET>]
                          [--dir <DIR>] [--manifest <FILE>] [--source <FILE>] [--force] [--json]
      fetch the pinned archive, verify its SHA-256, and place the binary and
      its libraries in <dir>/<sidecar>/ (default ~/.weave/silk/bin); nothing
      is installed unless the hash matches, and an unpinned entry is refused
  serve [<set_dir>...] [--headless|--mcp] [--tcp ADDR [TCP OPTIONS]] [--session FILE]
        [--project DIR] [--grant-new]
      a headless Weave with the sets loaded (default .), serving the control API
      (JSON-RPC, or MCP) on stdio or TCP
        --allow-remote          serve a non-loopback address
        --token TOKEN           the token a connection must present (or WEAVE_CONTROL_TOKEN)
        --token-file PATH       read that token from PATH (or WEAVE_CONTROL_TOKEN_FILE)
        --no-auth               serve TCP without a token (refused with --allow-remote)
        --allow-tcp-plugins     let TCP connections call plugins.load/reload/unload
        --allow-tcp-silk        let TCP connections call the silk.* namespace
        --allow-namespace NAME  ... or any other custom namespace

exit: 0 clean, 1 an error finding, a failed build or a sidecar that did not verify,
      2 a usage error or unreadable input";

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
        "sidecar" => sidecar_command(args),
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
            let mut tcp_options = TcpOptions {
                allow_remote: args.flag("--allow-remote"),
                token: args.value("--token")?,
                token_file: args.value("--token-file")?.map(PathBuf::from),
                no_auth: args.flag("--no-auth"),
                allow_plugins: args.flag("--allow-tcp-plugins"),
                allow_namespaces: Vec::new(),
            };
            if args.flag("--allow-tcp-silk") {
                tcp_options.allow_namespaces.push("silk".to_string());
            }
            tcp_options.allow_namespaces.extend(args.values("--allow-namespace")?);
            let session_file = args.value("--session")?;
            let project = args.value("--project")?.map(PathBuf::from);
            let grant_new = args.flag("--grant-new");
            let mut sets: Vec<PathBuf> = args.rest()?.into_iter().map(PathBuf::from).collect();
            if sets.is_empty() {
                sets.push(PathBuf::from("."));
            }
            serve(sets, protocol, tcp, tcp_options, session_file, project, grant_new)?;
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
    tcp_options: TcpOptions,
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
    // Held until the server stops serving: the token file goes with it.
    let mut token_file = None;
    match tcp {
        Some(addr) => {
            let (config, file) =
                tcp_options.config(addr.clone()).map_err(|e| Usage(format!("--tcp {addr}: {e}")))?;
            token_file = file;
            match &token_file {
                Some(file) => eprintln!(
                    "weave-dev serve: token in {} (pass --token-file, WEAVE_CONTROL_TOKEN_FILE or \
                     WEAVE_CONTROL_TOKEN)",
                    file.path().display()
                ),
                None => {
                    eprintln!("weave-dev serve: --no-auth: TCP connections are not authenticated")
                }
            }
            let local =
                server.listen_tcp(config, protocol).map_err(|e| Usage(format!("--tcp {addr}: {e}")))?;
            eprintln!("weave-dev serve: listening on {local}");
        }
        None => {
            server.attach_stdio(protocol);
        }
    }
    server.serve(&mut control, &mut session, None);
    drop(token_file);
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

// ── `sidecar`: the pinned manifest (M8) ──────────────────────────────────

/// `weave-dev sidecar`: the pinned manifest, what this machine has, and
/// installs that are verified before they are placed
/// (`docs/RUST_MASTER_PLAN.md` Phase 6 M8; `docs/SILK_RUST_PLAN.md` §11).
///
/// Exit codes follow the CLI's contract: 2 for a usage error, an unknown
/// subcommand, sidecar or backend, or an unreadable manifest; 1 for a checksum
/// mismatch, a verification error or a failed fetch; 0 otherwise.
fn sidecar_command(args: Args) -> Result<bool, Failure> {
    let mut items = args.items;
    // `--help` is the only flag that stands where a subcommand would: answer it
    // before the scan, or `sidecar --help` would look like a missing command.
    if items.iter().any(|a| matches!(a.as_str(), "-h" | "--help" | "help")) {
        println!("{USAGE}");
        return Ok(true);
    }
    // The subcommand is the first bare word, so `sidecar --json list` works.
    let Some(index) = items.iter().position(|a| !a.starts_with('-')) else {
        return Err(Failure::Usage("sidecar takes <list|status|verify|install>".into()));
    };
    let command = items.remove(index);
    let args = Args { items };
    match command.as_str() {
        "list" => sidecar_list(args),
        "status" => sidecar_status(args),
        "verify" => sidecar_verify(args),
        "install" => sidecar_install(args),
        other => Err(Failure::Usage(format!("no sidecar command {other:?}"))),
    }
}

/// `--platform`'s value, or this machine's.
fn sidecar_platform(flag: Option<String>) -> String {
    flag.unwrap_or_else(|| sidecar::current_platform().to_string())
}

/// Where a manifest's rows came from, for a report.
fn manifest_source(path: Option<&Path>) -> String {
    path.map_or_else(|| "embedded".to_string(), |p| p.display().to_string())
}

/// Whether a row can be installed, in a word: a pinned checksum's first bytes,
/// or the honest `PENDING_PIN`.
fn pin_state(entry: &SidecarEntry) -> String {
    if entry.is_pending() {
        format!("{} (not installable)", sidecar::PENDING_PIN)
    } else {
        format!("sha256 {}", entry.sha256.chars().take(12).collect::<String>())
    }
}

fn sidecar_list(mut args: Args) -> Result<bool, Failure> {
    let json = args.flag("--json");
    let manifest_path = args.value("--manifest")?.map(PathBuf::from);
    let platform = sidecar_platform(args.value("--platform")?);
    let rest = args.rest()?;
    if !rest.is_empty() {
        return Err(Failure::Usage("sidecar list takes no arguments".into()));
    }
    let manifest = load_manifest(manifest_path.as_deref())?;
    let entries = manifest.entries_for(&platform);
    if json {
        let value = serde_json::json!({
            "format": sidecar::MANIFEST_FORMAT,
            "updated": manifest.updated,
            "manifest": manifest_source(manifest_path.as_deref()),
            "platform": platform,
            "entries": entries,
        });
        println!("{}", serde_json::to_string_pretty(&value).unwrap_or_default());
        return Ok(true);
    }
    if entries.is_empty() {
        eprintln!("weave-dev sidecar: no sidecar is pinned for platform {platform}");
    }
    for entry in entries {
        println!(
            "{:<14} {:<8} {:<8} {:<16} {}  ({}, {})",
            entry.name,
            entry.backend,
            entry.release_tag,
            entry.platform,
            entry.url,
            entry.archive_format.as_str(),
            pin_state(entry)
        );
    }
    Ok(true)
}

fn sidecar_status(mut args: Args) -> Result<bool, Failure> {
    let json = args.flag("--json");
    let dir = args.value("--dir")?.map(PathBuf::from);
    let manifest_path = args.value("--manifest")?.map(PathBuf::from);
    let platform = sidecar_platform(args.value("--platform")?);
    let rest = args.rest()?;
    if !rest.is_empty() {
        return Err(Failure::Usage("sidecar status takes no arguments".into()));
    }
    let manifest = load_manifest(manifest_path.as_deref())?;
    let statuses = discover_status(&manifest, dir.as_deref(), &platform);
    // A binary that no longer matches the receipt beside it is a verification
    // failure (exit 1). A sidecar that is absent — or that is present without a
    // receipt, having been built or fetched by hand — is not: `status` reports
    // it as unverified and says so.
    let ok = !statuses.iter().any(|s| s.installed && s.receipt.is_some() && !s.verified);
    if json {
        let value = serde_json::json!({
            "format": "weave-sidecar-status-1",
            "manifest": manifest_source(manifest_path.as_deref()),
            "platform": platform,
            "dir": dir.as_ref().map(|d| d.display().to_string()),
            "ok": ok,
            "sidecars": statuses,
        });
        println!("{}", serde_json::to_string_pretty(&value).unwrap_or_default());
        return Ok(ok);
    }
    for status in &statuses {
        let state = match (status.installed, status.verified) {
            (false, _) => "missing",
            (true, true) => "verified",
            (true, false) => "unverified",
        };
        let found = status.path.as_ref().map_or_else(|| "-".to_string(), |p| p.display().to_string());
        println!(
            "{:<16} {:<10} {:<10} {}",
            status.name,
            state,
            status.found_by.as_deref().unwrap_or("-"),
            found
        );
        for note in &status.notes {
            println!("{:<16} {note}", "");
        }
    }
    Ok(ok)
}

fn sidecar_verify(mut args: Args) -> Result<bool, Failure> {
    let json = args.flag("--json");
    let strict = args.flag("--strict");
    let manifest_path = args.value("--manifest")?.map(PathBuf::from);
    let rest = args.rest()?;
    if !rest.is_empty() {
        return Err(Failure::Usage("sidecar verify takes no arguments".into()));
    }
    let manifest = load_manifest(manifest_path.as_deref())?;
    let report = verify_manifest(&manifest, strict);
    let source = manifest_source(manifest_path.as_deref());
    if json {
        let mut value = serde_json::to_value(&report).unwrap_or_default();
        if let Some(map) = value.as_object_mut() {
            map.insert("format".into(), serde_json::json!("weave-sidecar-verify-1"));
            map.insert("manifest".into(), serde_json::json!(source));
            map.insert("strict".into(), serde_json::json!(strict));
        }
        println!("{}", serde_json::to_string_pretty(&value).unwrap_or_default());
    } else {
        println!(
            "{source}: {} entries, {} pinned, {} pending{}",
            report.entries,
            report.pinned,
            report.pending,
            if strict { " (strict)" } else { "" }
        );
        // Errors go to stderr, so `--json` output stays machine-readable.
        for error in &report.errors {
            eprintln!("error: {error}");
        }
        println!("{}", if report.ok { "ok" } else { "failed" });
    }
    Ok(report.ok)
}

fn sidecar_install(mut args: Args) -> Result<bool, Failure> {
    let json = args.flag("--json");
    let opts = InstallOptions {
        name: String::new(),
        backend: args.value("--backend")?,
        platform: args.value("--platform")?,
        dir: args.value("--dir")?.map(PathBuf::from),
        manifest: args.value("--manifest")?.map(PathBuf::from),
        source: args.value("--source")?.map(PathBuf::from),
        force: args.flag("--force"),
    };
    let rest = args.rest()?;
    let [name] = rest.as_slice() else {
        return Err(Failure::Usage("sidecar install takes <llama-server|okf|all>".into()));
    };
    let opts = InstallOptions { name: name.clone(), ..opts };
    let root = opts.dir.clone().unwrap_or_else(sidecar::default_install_root);
    match install_sidecar(&opts) {
        Ok(receipts) => {
            if json {
                let value = serde_json::json!({
                    "format": "weave-sidecar-install-1",
                    "dir": root.display().to_string(),
                    "installed": receipts,
                });
                println!("{}", serde_json::to_string_pretty(&value).unwrap_or_default());
            } else {
                for receipt in &receipts {
                    println!("{}", receipt.binary_path.display());
                    eprintln!(
                        "weave-dev sidecar: installed {} ({}, {}) verified sha256 {}",
                        receipt.name, receipt.backend, receipt.release_tag, receipt.archive_sha256
                    );
                }
            }
            Ok(true)
        }
        Err(error) if error.is_usage() => Err(Failure::Usage(error.to_string())),
        Err(error) => Err(Failure::Failed(format!("weave-dev sidecar install: {error}"))),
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

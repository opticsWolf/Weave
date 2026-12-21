// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The runtime a **compiled** Silk executable runs on (M7.1, `M7_COMPILER_PLAN`
//! §4, §8, §9).
//!
//! `weave-dev compile <graph.weave> --target exe --features silk --policy …`
//! writes a small Rust `main` that loads the graph's saved wire into a
//! `weave_core::Engine`, builds the graph's Silk runtime, drives it to
//! completion, reports the surfaces the graph produced, and shuts the runtime
//! down in §4.1's order. This module is that `main`'s whole body, kept here
//! rather than generated per binary so one driver is compiled and tested once
//! and every compiled app shares it:
//!
//! ```text
//! configure_sidecars_from_exe()                ─► SILK_LLAMA_SERVER, SILK_ONNX_SERVE, SILK_OKF
//! CompiledSilkHost::start(policy, state_dir)?  ─► Arc<SilkRuntime>, policy guard task
//!   compiled_native_tools()                    ─► §9.2's native set, minus §8.5's canvas tools
//!   drive_graph(&mut engine, host.runtime(), …)─► Event::Execute → prepare_live → finish
//!                                                  live frames   → apply_live  → on_stream
//!   host.shutdown()                            ─► §4.1's five steps, bounded
//! ```
//!
//! ## Headless means headless
//!
//! Nothing here is behind `#[cfg(feature = "gpui")]`: a compiled executable
//! links no GPUI, no Lace and no `weave-gpui-ext`. That is why this module sits
//! in `weave-silk`'s unconditional half — a compiled binary's dependency tree
//! is held to zero `gpui*`/`lace*` by `cargo tree` (§9's M7.1 gate), and a
//! driver that needed a window's feature flag could not keep that promise.
//!
//! ## The three policies are the whole of the approval story
//!
//! A compiled app has no canvas, no Decision Strip and no inbox dock, so a
//! question nobody can answer must not stay open: [`CompiledPolicy`] decides
//! *before* anything runs, and the guard task answers every ticket as it opens.
//!
//! * `deny-all` — every request is denied, and the grants file is pointed at a
//!   fresh path in a per-run temporary directory so the user's
//!   `~/.weave/silk/grants.json` is *never* inherited: a standing grant is
//!   consent given to a canvas, and a headless run is not that canvas.
//! * `grants-file:<path>` — only what that file already allows; everything
//!   else is denied. A missing file is refused at startup rather than silently
//!   granting nothing.
//! * `stdio` — a terminal prompt on stderr, one line per question, the same
//!   vocabulary `silk-cli run` uses.
//!
//! Every refusal is a [`Decision::deny`] with the reason a log will show, so a
//! blocked run says why instead of hanging until its timeout.
//!
//! What asks here is the runtime's [`DecisionRegistry`](silk_runtime::DecisionRegistry)
//! — the process's one inbox, which `silk.decisions.*`, the run registry and any
//! loop wired to it consult. A `silk.agent` *node* in Silk v0.2.1 runs with
//! `DecisionScope::none()`, so its own tool calls never reach the registry: the
//! grants store decides them first, and a tool nobody granted is denied by the
//! loop itself (D36) — the same answer every policy here gives, reached without
//! the guard. A `stdio` prompt therefore appears for everything except a graph
//! agent's own calls until that scope is wired.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use silk_core::decision::Decision;
use silk_core::toolbox::GrantStore;
use silk_runtime::{DecisionRegistry, RuntimeConfig, ShutdownReport, SilkRuntime, ToolFactory};
use weave_control::live_channel::{Batch, LiveChannel};
use weave_core::engine::{Engine, Event, NodeId};
use weave_core::node::{LiveEffect, LiveFrame, NodeState};
use weave_core::value::Value;

// ── the policy ──────────────────────────────────────────────────────────

/// How a compiled app answers the tool approvals Silk asks for (§4 M7.1).
///
/// The string form is `weave-dev compile --policy`'s own vocabulary, so the
/// flag, the generated `main`'s argument parsing and this enum cannot drift:
/// [`CompiledPolicy::parse`] is the one reader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompiledPolicy {
    /// Deny everything: no tool call, no MCP approval, no code load.
    DenyAll,
    /// Allow only the standing grants *that file* already holds.
    GrantsFile(PathBuf),
    /// Ask on stderr, one line per question.
    Stdio,
}

/// The policies `--help` lists, in the order it lists them.
pub const POLICIES: [&str; 3] = ["deny-all", "grants-file:<path>", "stdio"];

impl CompiledPolicy {
    /// Parse `"deny-all"`, `"grants-file:<path>"` (a non-empty path) or
    /// `"stdio"`.
    ///
    /// An empty path and an unknown word are refused *with the alternatives*: a
    /// typo'd policy must not quietly become `deny-all`, because the graph that
    /// needed a tool would then fail for a reason nobody can see.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        match text {
            "deny-all" => Ok(CompiledPolicy::DenyAll),
            "stdio" => Ok(CompiledPolicy::Stdio),
            _ => match text.strip_prefix("grants-file:") {
                Some(path) if !path.trim().is_empty() => {
                    Ok(CompiledPolicy::GrantsFile(PathBuf::from(path.trim())))
                }
                Some(_) => Err(format!("grants-file: needs a path: use one of {}", POLICIES.join(", "))),
                None => Err(format!("{text:?} is not a policy: use one of {}", POLICIES.join(", "))),
            },
        }
    }

    /// The policy as `--policy` spells it: what `--describe` prints and what the
    /// startup line names.
    pub fn as_str(&self) -> String {
        match self {
            CompiledPolicy::DenyAll => "deny-all".to_string(),
            CompiledPolicy::GrantsFile(path) => format!("grants-file:{}", path.display()),
            CompiledPolicy::Stdio => "stdio".to_string(),
        }
    }
}

// ── §8.5: what a canvas-free binary may not call ────────────────────────

/// The graph-authoring tools (§8.5). Each expects the Weave editor or
/// `weave-dev` beside the binary — a canvas to place a node on, a document to
/// save, a CLI to scaffold a node crate with — so in a compiled, canvas-free
/// app they are at best useless and at worst a hole.
///
/// The names are `silk-tools`' `graph_tools` and `suite_tools`;
/// `silk_runtime::default_native()` does not build them today, and
/// [`compiled_native_tools`] filters anyway, because the exclusion is the
/// contract (§8.5) and not a property of one factory's current contents.
const EXCLUDED_TOOLS: [&str; 19] = [
    // `graph.rs`: editing a canvas a compiled app does not have.
    "place_node",
    "connect",
    "disconnect",
    "delete_node",
    "remove_node",
    "set_param",
    "set_node_value",
    "move_node",
    "group_nodes",
    "ungroup_nodes",
    "list_placeable_nodes",
    "list_node_settings",
    "describe_graph",
    "evaluate_graph",
    "read_output",
    // `suites.rs`: loading or relaunching a *host* that is not there.
    "load_suite",
    "reload_suite",
    "list_suites",
    "request_relaunch",
];

/// The prefix every `node_dev_*` tool wears: the ten `weave-dev` drivers
/// (`node_dev_declare` … `node_dev_status`) develop a *node crate* on a
/// developer's machine, which is not what a shipped executable does.
const EXCLUDED_PREFIX: &str = "node_dev_";

/// Whether *name* is a tool a compiled, canvas-free app must not offer
/// (§8.5): a Weave graph-authoring tool, or one of the `node_dev_*` tools.
///
/// Pure and total: [`compiled_native_tools`]' filter is this function, so a
/// test can hold the rule to the names `silk-tools` actually builds.
pub fn is_excluded_tool(name: &str) -> bool {
    let name = name.trim();
    EXCLUDED_TOOLS.contains(&name) || name.starts_with(EXCLUDED_PREFIX)
}

/// §9.2's native tools minus §8.5's canvas-editing and `node_dev_*` set: the
/// factory a compiled runtime registers.
///
/// Everything else is `silk_runtime::default_native()` unchanged — the file
/// tools, `ripgrep_search` and the six web tools — so a compiled app calls
/// exactly the tools a window does apart from the ones a window's *editor*
/// owns.
pub fn compiled_native_tools() -> ToolFactory {
    let base = silk_runtime::default_native();
    Arc::new(move |sandbox: Arc<silk_sandbox::Sandbox>| {
        base(sandbox).into_iter().filter(|tool| !is_excluded_tool(tool.name())).collect()
    })
}

// ── §8 "Standing Rule 3": sidecars beside the executable ────────────────

/// The sibling binaries a compiled app discovers, and the environment variable
/// each one names (§8.4: they stay *external* — nothing embeds `onnxruntime`
/// or `ggml` in-process).
const SIDECARS: [(&str, &str); 4] = [
    ("SILK_LLAMA_SERVER", "llama-server"),
    ("SILK_ONNX_SERVE", "silk-onnx-serve"),
    ("SILK_OKF", "okf"),
    ("SILK_CANETTE", "canette"),
];

/// Look for `llama-server`, `silk-onnx-serve`, `okf` and `canette` in `<exe_dir>/sidecars/`
/// and name each one found — for a variable that is not already set — so
/// `SilkRuntime` discovers a bundled sidecar without the person setting
/// anything (Standing Rule 3).
///
/// "Already set" wins: an explicit variable is a person's choice (a
/// `llama-server` they built themselves), and a bundle must not shadow it.
/// Nothing here *starts* a sidecar: a graph that needs one still does, and a
/// graph that does not pays nothing.
///
/// Call this once at startup, before the runtime — and therefore its worker
/// threads — exists; see [`set_sidecar_env`].
pub fn configure_sidecars_from_exe() {
    let Some(dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf)) else {
        return;
    };
    let sidecars = dir.join("sidecars");
    for (variable, binary) in SIDECARS {
        if std::env::var_os(variable).is_some_and(|value| !value.is_empty()) {
            continue;
        }
        if let Some(path) = executable_in(&sidecars, binary) {
            set_sidecar_env(variable, &path);
        }
    }
}

/// The path of *binary* in *dir*, trying the platform's executable name first:
/// `llama-server.exe` on Windows, `llama-server` elsewhere.
fn executable_in(dir: &Path, binary: &str) -> Option<PathBuf> {
    let names: Vec<String> = if cfg!(windows) {
        vec![format!("{binary}.exe"), binary.to_string()]
    } else {
        vec![binary.to_string()]
    };
    names.into_iter().map(|name| dir.join(name)).find(|candidate| candidate.is_file())
}

/// Set one sidecar's environment variable.
///
/// Edition 2024 makes `std::env::set_var` `unsafe`, and rightly: a concurrent
/// `getenv` in another thread is unsound. This is the one place `weave-silk`
/// writes the environment, and its contract is that it runs once, at startup,
/// before [`CompiledSilkHost::start`] builds the runtime whose worker threads
/// are the first thing in the process to read the environment. A caller that
/// sets it later must hold that rule itself.
fn set_sidecar_env(variable: &str, path: &Path) {
    // SAFETY: called from `configure_sidecars_from_exe`, whose documented
    // contract is "once, at startup, before the runtime's threads exist"; no
    // other thread of this process reads the environment between this write and
    // that point.
    unsafe { std::env::set_var(variable, path) }
}

// ── the host ────────────────────────────────────────────────────────────

/// A compiled app's Silk runtime: one `Arc<SilkRuntime>`, one policy guard, and
/// §4.1's shutdown, for as long as a `CompiledSilkHost` is alive.
///
/// Two things it deliberately is *not*: it never attaches a
/// `WeaveControlClient` (`runtime.weave.is_none()` — there is no editor to talk
/// to), and it never reads the user's `~/.weave/silk` state unless `state_dir`
/// says to.
#[derive(Debug)]
pub struct CompiledSilkHost {
    /// `None` only after [`CompiledSilkHost::shutdown`], which has to move the
    /// runtime out of a type that owns a `Drop`.
    runtime: Option<Arc<SilkRuntime>>,
    /// The policy guard task: it answers every decision the runtime opens.
    guard: Option<tokio::task::JoinHandle<()>>,
    /// Per-run temp directory created for `DenyAll`'s isolated grants path,
    /// cleaned up on shutdown/drop.
    temp_grants_dir: Option<PathBuf>,
}

impl CompiledSilkHost {
    /// Build a headless compiled `SilkRuntime` and start answering its
    /// decisions under *policy*.
    ///
    /// *state_dir* is the state root (`runs/`, `secrets.json`,
    /// `suite_pins.json`, `grants.json`). `None` reads `SILK_STATE_DIR` when it
    /// is non-empty and otherwise falls back to `RuntimeConfig::default()`'s
    /// `~/.weave/silk`. The runtime is built on its own tokio handle, because a
    /// compiled `main` has no shell's runtime to share.
    ///
    /// The native tools are [`compiled_native_tools`], and the runtime becomes
    /// the process's ([`crate::runtime::attach`]) so the catalog's constructors
    /// find it.
    pub fn start(policy: CompiledPolicy, state_dir: Option<PathBuf>) -> Result<Self, String> {
        let mut config = match state_dir {
            Some(dir) => RuntimeConfig::at(dir),
            None => match std::env::var("SILK_STATE_DIR") {
                Ok(dir) if !dir.trim().is_empty() => RuntimeConfig::at(PathBuf::from(dir.trim())),
                _ => RuntimeConfig::default(),
            },
        };
        // The grants file is the policy's, and it is set *before* the runtime is
        // built: the runtime builds its one `GrantStore` from this path, and a
        // store pointed at the wrong file cannot be re-pointed afterwards.
        let mut temp_grants_dir = None;
        match &policy {
            CompiledPolicy::DenyAll => {
                let (dir, file) = isolated_grants_file();
                temp_grants_dir = Some(dir);
                config.grants_file = file;
            }
            CompiledPolicy::GrantsFile(path) => {
                readable_grants_file(path)?;
                config.grants_file = path.clone();
            }
            CompiledPolicy::Stdio => {}
        }
        let runtime = SilkRuntime::builder()
            .config(config)
            .native_tools(compiled_native_tools())
            .build()
            .map_err(|error| format!("the Silk runtime could not start: {error}"))?;
        let guard = spawn_guard(&runtime, &policy);
        crate::runtime::attach(&runtime);
        Ok(CompiledSilkHost { runtime: Some(runtime), guard: Some(guard), temp_grants_dir })
    }

    /// The runtime every node's kernel reads.
    pub fn runtime(&self) -> &Arc<SilkRuntime> {
        self.runtime.as_ref().expect("the runtime is alive until shutdown() takes it")
    }

    /// Sorted names of every native tool this compiled runtime offers.
    ///
    /// The names are the catalog's, probed over a **read-only** sandbox over a
    /// temporary directory: what a graph can call is a property of the factory,
    /// not of the directory, and a probe that could write would be a probe with
    /// side effects. `--describe` prints this list, and a test holds it to
    /// §8.5.
    pub fn native_tool_names(&self) -> Vec<String> {
        let probe = probe_dir();
        let spelling = probe.display().to_string();
        let grants =
            silk_sandbox::grants_from_paths(vec![spelling.clone()], silk_sandbox::Mode::Read, &spelling);
        let Ok(sandbox) = silk_sandbox::Sandbox::with_grants(&probe, &grants) else {
            return Vec::new();
        };
        let mut names: Vec<String> = self
            .runtime()
            .tools
            .native_tools(Arc::new(sandbox))
            .iter()
            .map(|tool| tool.name().to_string())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    /// Stop the policy guard, run §4.1's five shutdown steps in order and
    /// detach from the process cell.
    ///
    /// The guard stops first: nothing should answer a decision the teardown is
    /// about to deny anyway, and an aborted task cannot prompt a user whose app
    /// is closing. The report is [`SilkRuntime::shutdown_blocking`]'s, bounded
    /// and per step.
    pub fn shutdown(mut self) -> ShutdownReport {
        self.stop_guard();
        let runtime = self.runtime.take().expect("a host shuts down once");
        let report = runtime
            .shutdown_blocking()
            .expect("CompiledSilkHost::shutdown must not run on a current_thread tokio runtime");
        detach_if_ours(&runtime);
        if let Some(dir) = self.temp_grants_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
        report
    }

    /// Abort the guard task, if it is still out.
    fn stop_guard(&mut self) {
        if let Some(guard) = self.guard.take() {
            guard.abort();
        }
    }
}

impl Drop for CompiledSilkHost {
    /// Even an early return — or a panic in a graph's `main` — stops the guard
    /// and shuts the runtime down in §4.1's order. A host that already ran
    /// [`CompiledSilkHost::shutdown`] holds no runtime and does nothing, so the
    /// teardown never runs twice.
    fn drop(&mut self) {
        self.stop_guard();
        if let Some(runtime) = self.runtime.take() {
            let _ = runtime.shutdown_blocking();
            detach_if_ours(&runtime);
        }
        if let Some(dir) = self.temp_grants_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Empty the process cell when it holds *runtime*, and leave it alone when it
/// holds somebody else's: a second host must not detach the first.
fn detach_if_ours(runtime: &Arc<SilkRuntime>) {
    if crate::runtime::attached().is_some_and(|attached| Arc::ptr_eq(&attached, runtime)) {
        crate::runtime::detach();
    }
}

// ── the policy guard ────────────────────────────────────────────────────

/// Why a `deny-all` run refused a question (it goes on the decision, so the log
/// says it).
const DENIED_BY_DENY_ALL: &str = "denied by compiled policy: deny-all";
/// Why a `grants-file` run refused one.
const DENIED_BY_GRANTS_FILE: &str = "denied by compiled policy: not in grants-file";
/// Why a `stdio` run refused one: an empty answer, or one that is not a yes.
const DENIED_BY_STDIO: &str = "denied by compiled policy: stdio";

/// A fresh path for `deny-all`'s grants file: a directory of its own under the
/// temporary directory, per run and per process, so
/// `~/.weave/silk/grants.json` is never read (§4 M7.1).
///
/// The file itself does not exist, and a store that cannot read its file grants
/// nothing — the second belt under the guard task's first.
fn isolated_grants_file() -> (PathBuf, PathBuf) {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "weave-silk-compiled-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join(silk_sandbox::grant_store::GRANT_FILE);
    (dir, file)
}

/// The directory [`CompiledSilkHost::native_tool_names`] probes with, made once
/// per process: a sandbox needs a directory that exists, and one per call would
/// leave a trail of them.
fn probe_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("weave-silk-probe-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    })
    .clone()
}

/// Refuse a grants file that is not there, or that cannot be opened: the policy
/// promised "only what this file allows", and a file nobody can read is not a
/// policy — it is a typo the person must see rather than an app that silently
/// allows nothing (§4 M7.1).
fn readable_grants_file(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("grants file not found: {}", path.display()));
    }
    std::fs::File::open(path)
        .map(|_| ())
        .map_err(|error| format!("grants file {} is unreadable: {error}", path.display()))
}

/// The project a compiled app's standing grants are matched against: the
/// directory it was started in, spelled the way `grants.json` spells it
/// (`silk_sandbox::project_key`).
///
/// A compiled app has no project to open — it *is* the program — so the working
/// directory is the only honest answer, and a grant made for another project
/// (or for no project at all) does not cover it.
fn grants_project() -> String {
    silk_sandbox::project_key(std::env::current_dir().ok().as_deref())
}

/// Start the guard task *policy* asks for, on the runtime's own handle.
///
/// The task is the answer to "who answers a question when there is no canvas":
/// it watches the decision registry and answers each ticket the moment it
/// opens, so nothing a run asked ever waits for a person who is not there.
fn spawn_guard(runtime: &Arc<SilkRuntime>, policy: &CompiledPolicy) -> tokio::task::JoinHandle<()> {
    let decisions = runtime.decisions.clone();
    let handle = runtime.handle().clone();
    match policy {
        CompiledPolicy::DenyAll => handle.spawn(deny_all_loop(decisions)),
        CompiledPolicy::GrantsFile(_) => {
            let grants = runtime.grants.clone();
            handle.spawn(grants_file_loop(decisions, grants, grants_project()))
        }
        CompiledPolicy::Stdio => {
            let grants = runtime.grants.clone();
            handle.spawn(stdio_loop(decisions, grants, grants_project()))
        }
    }
}

/// Deny every question the registry opens, until the registry goes away.
///
/// `deny_all` on every change rather than "deny the ones I listed": a question
/// that opens between the list and the answer is a question nobody answered,
/// and D36/D38 say that is a deny too. The watch means the loop sleeps while
/// nothing is open.
async fn deny_all_loop(decisions: DecisionRegistry) {
    let mut changes = decisions.subscribe();
    loop {
        decisions.deny_all(DENIED_BY_DENY_ALL);
        if changes.changed().await.is_err() {
            return;
        }
    }
}

/// Deny every question the grants file does not already cover.
///
/// `covers_scoped` is `silk-core`'s own rule, floor included: a `Floor::Load`
/// tool is never covered, whatever a hand-edited `grants.json` claims (D77), so
/// a compiled app cannot be talked into loading code.
async fn grants_file_loop(decisions: DecisionRegistry, grants: Arc<GrantStore>, project: String) {
    let mut changes = decisions.subscribe();
    loop {
        for request in decisions.list() {
            if grants.covers_scoped(&project, &request.run_id, &request.tool, request.floor) {
                decisions.answer(&request.id, Decision::AllowOnce);
            } else {
                decisions.answer(&request.id, Decision::deny(DENIED_BY_GRANTS_FILE));
            }
        }
        if changes.changed().await.is_err() {
            return;
        }
    }
}

/// Ask on stderr, one line per question, and answer with what the person typed.
///
/// The read happens on `spawn_blocking`: stdin is a blocking file descriptor,
/// and blocking the runtime's worker would stall every other actor on it. An
/// answered `[y]es` is this call only, `[r]un` the rest of that run, and
/// `[a]lways` a standing grant recorded through the same `grant_scoped` a
/// canvas uses (`"stdio"` as the granter, so `grants.json` says where it came
/// from).
async fn stdio_loop(decisions: DecisionRegistry, grants: Arc<GrantStore>, project: String) {
    let mut changes = decisions.subscribe();
    loop {
        for request in decisions.list() {
            let question = format!(
                "Allow '{}' {}? [y]es / [r]un / [a]lways / [N]o: ",
                request.tool, request.args_preview
            );
            let decision = tokio::task::spawn_blocking(move || ask_on_stderr(&question))
                .await
                .unwrap_or_else(|_| Decision::deny(DENIED_BY_STDIO));
            let _ = grants.grant_scoped(
                &project,
                &request.run_id,
                &request.tool,
                request.floor,
                &decision,
                "stdio",
                "answered at a compiled app's terminal prompt",
            );
            decisions.answer(&request.id, decision);
        }
        if changes.changed().await.is_err() {
            return;
        }
    }
}

/// The blocking half of [`stdio_loop`]: print the question, read one line, and
/// read it as an answer. Anything that is not a yes — an empty line, end of
/// input, `n` — is a deny (D36).
fn ask_on_stderr(question: &str) -> Decision {
    use std::io::{BufRead, Write};
    eprint!("{question}");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line).is_err() {
        return Decision::deny(DENIED_BY_STDIO);
    }
    match line.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Decision::AllowOnce,
        "r" | "run" => Decision::AllowRun,
        "a" | "always" => Decision::AllowAlways,
        _ => Decision::deny(DENIED_BY_STDIO),
    }
}

// ── driving a graph ─────────────────────────────────────────────────────

/// What [`drive_graph`] was asked to do: a prompt to send, and how long to
/// wait.
#[derive(Clone, Debug, Default)]
pub struct DriveOptions {
    /// The message to send into the graph: `silk.prompt`'s `chat` pulse when
    /// the graph has a Prompt, else every `silk.agent`/`silk.orchestrator`'s
    /// `user_prompt`.
    pub prompt: Option<String>,
    /// The longest wall-clock wait for the graph's detached runs
    /// ([`DEFAULT_TIMEOUT`] when unset).
    pub timeout: Option<Duration>,
}

/// How long a graph may take when [`DriveOptions::timeout`] says nothing: a
/// model run is minutes, and a compiled app that hangs must still end.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);

/// The classes that run elsewhere and must not be started before the graph's
/// configuration half has evaluated and the prompt has been sent (§15.3): they
/// are manual, they detach, and their tool calls need the model handle their
/// upstream Model node has not produced yet at graph-load time.
const DEFERRED_CLASSES: [&str; 2] = ["silk.agent", "silk.orchestrator"];

/// How long one pass waits for a live frame before looking at the deadline
/// again. Short enough that a prompt pulse and a `done` chain are responsive,
/// long enough that an idle wait costs nothing.
const FRAME_WAIT: Duration = Duration::from_millis(100);

/// How many passes a graph may take before the driver calls it unsettled: a
/// node whose compute leaves it dirty forever (a self-pulsing cycle) would
/// otherwise spin here for the whole timeout.
const MAX_PASSES: usize = 100_000;

/// Drive *engine* headlessly to completion, streaming live chunks as they
/// arrive.
///
/// The five steps are the ones a window's tick does, without the window:
///
/// 1. **Host-driven.** `record_events(true)` and `set_host_driven(true)`, so a
///    pulse becomes `Event::Execute(id)` for this function to schedule instead
///    of a nested run inside the pulse.
/// 2. **The configuration half.** Every dirty, non-manual node that is not a
///    deferred run and not downstream of one is evaluated in dependency order:
///    `silk.endpoint`, `silk.model`, `silk.role`, `silk.toolset`, a GGUF
///    Loader, plus any `weave-core`/`weave-stdlib`/NumPy node. An agent must
///    *not* run yet: it would find no `model_handle` and no prompt.
/// 3. **The prompt.** With a `silk.prompt` in the graph, the text goes in as a
///    `chat` pulse — the same wire a person's Send uses — and the Agents wired
///    to it queue themselves (`Hooks::on_pulse` → `ui.execute()`). Without a
///    Prompt, the text becomes each Agent's `user_prompt`.
/// 4. **The tick.** Scheduled nodes are prepared with
///    [`Engine::prepare_live`](weave_core::engine::Engine::prepare_live) and run
///    inline; a job that detaches is recorded, and the live batch it reports
///    (a [`LiveChannel`]: one queue in the order the runs sent it, adjacent
///    display names and progress ticks latest-wins, each port's chunks in order
///    under a soft byte cap) is applied with `apply_live` — so a Chat Display's
///    log grows *while* the agent streams — and handed to *on_stream* so the
///    CLI can print them. A frame that ends a run goes through
///    `finish_detached`, and every `Event::Execute` it produced (an agent's
///    `done` → the next agent's `run`) is scheduled too. On *timeout* the runs
///    are stopped and the call fails.
/// 5. **The verdict.** Any executed node the engine kept a `last_error` for
///    fails the call, with every message: a compiled app exits non-zero rather
///    than printing a half-finished result as if it were the answer.
///
/// *on_stream* is called as `(uid, port, value)` for each streamed chunk, on
/// this thread, in the order the run sent it.
pub fn drive_graph<F>(
    engine: &mut Engine,
    runtime: &Arc<SilkRuntime>,
    opts: &DriveOptions,
    mut on_stream: F,
) -> Result<(), String>
where
    F: FnMut(&str, &str, &Value),
{
    engine.events().record_events(true);
    engine.set_host_driven(true);
    let timeout = opts.timeout.unwrap_or(DEFAULT_TIMEOUT);
    let deadline = Instant::now() + timeout;
    // The runs' live channel, stream-safe: what a `silk.agent` streams while it
    // answers cannot grow without bound, and cannot stall the run's thread.
    let live = LiveChannel::new();
    let tx = live.sender();
    let mut detached: HashMap<NodeId, u64> = HashMap::new();
    let mut executed: HashSet<NodeId> = HashSet::new();
    let mut queued: VecDeque<NodeId> = VecDeque::new();

    let deferred: HashSet<NodeId> = deferred_nodes(engine);
    let after_deferred = downstream_of(engine, &deferred);

    // 2. The configuration half, in dependency order.
    for id in topological(engine) {
        if deferred.contains(&id) || after_deferred.contains(&id) {
            continue;
        }
        if !engine.node(id).map(|n| n.is_dirty()).unwrap_or(false)
            || engine.node(id).map(|n| n.is_manual()).unwrap_or(true)
        {
            continue;
        }
        run_once(engine, id, &tx, &mut detached, &mut executed)?;
    }

    // 3. The prompt (or a saved `silk.prompt` text when `--prompt` was omitted).
    match &opts.prompt {
        Some(text) => pulse_prompt(engine, &deferred, text, &mut queued)?,
        None => {
            if let Some(saved) = saved_prompt_text(engine) {
                pulse_prompt(engine, &deferred, &saved, &mut queued)?;
            } else {
                queued.extend(deferred.iter().copied());
            }
        }
    }

    // 4. The tick.
    let mut passes = 0usize;
    loop {
        passes += 1;
        if passes > MAX_PASSES {
            stop_runs(engine, runtime);
            return Err(format!("the graph did not settle in {MAX_PASSES} passes"));
        }
        if Instant::now() >= deadline {
            stop_runs(engine, runtime);
            return Err(format!("detached Silk run timed out after {timeout:?}"));
        }
        collect_executes(engine, &mut queued);
        while let Some(id) = queued.pop_front() {
            if engine.contains(id) {
                run_once(engine, id, &tx, &mut detached, &mut executed)?;
                apply_batch(engine, live.take(), &mut detached, &mut on_stream)?;
            }
        }
        collect_executes(engine, &mut queued);
        forget_ended(engine, &mut detached);
        if !detached.is_empty() {
            let wait = deadline.saturating_duration_since(Instant::now()).min(FRAME_WAIT);
            if let Some(batch) = live.take_wait(wait) {
                apply_batch(engine, batch, &mut detached, &mut on_stream)?;
            }
            continue;
        }
        let ready = ready_nodes(engine, &detached);
        let mut ran = 0usize;
        for id in ready {
            if run_once(engine, id, &tx, &mut detached, &mut executed)? {
                ran += 1;
            }
        }
        if ran == 0 && queued.is_empty() && detached.is_empty() {
            break;
        }
    }

    // 5. The verdict.
    verdict(engine, &executed)
}

/// The nodes that run elsewhere (an Agent, an Orchestrator).
fn deferred_nodes(engine: &Engine) -> HashSet<NodeId> {
    engine
        .graph()
        .node_ids()
        .into_iter()
        .filter(|&id| {
            engine
                .node(id)
                .map(|n| n.class_name())
                .map(|class| DEFERRED_CLASSES.contains(&class))
                .unwrap_or(false)
        })
        .collect()
}

/// Every node below *roots*, transitively: what must not be evaluated before
/// *roots* has produced its outputs.
fn downstream_of(engine: &Engine, roots: &HashSet<NodeId>) -> HashSet<NodeId> {
    let mut found: HashSet<NodeId> = HashSet::new();
    let mut stack: Vec<NodeId> = roots.iter().copied().collect();
    while let Some(id) = stack.pop() {
        for next in engine.graph().successors(id) {
            if found.insert(next) {
                stack.push(next);
            }
        }
    }
    found
}

/// Every node, prerequisites first.
///
/// A depth-first walk over [`Engine::predecessors`](Engine::predecessors): the
/// engine's own evaluation order is by dirty flags and wires, and a compiled
/// app needs "endpoint before model" to hold even when the pull order would not
/// decide it. A cycle is walked once; the engine runs it, not this.
fn topological(engine: &Engine) -> Vec<NodeId> {
    let mut order: Vec<NodeId> = Vec::new();
    let mut seen: HashSet<NodeId> = HashSet::new();
    let mut stack: Vec<(NodeId, bool)> =
        engine.graph().node_ids().into_iter().map(|id| (id, false)).collect();
    while let Some((id, expanded)) = stack.pop() {
        if expanded {
            order.push(id);
            continue;
        }
        if !seen.insert(id) {
            continue;
        }
        stack.push((id, true));
        for pred in engine.graph().predecessors(id) {
            if !seen.contains(&pred) {
                stack.push((pred, false));
            }
        }
    }
    order
}

/// Non-empty saved text on the graph's `silk.prompt` node, if any.
fn saved_prompt_text(engine: &Engine) -> Option<String> {
    let id = engine.graph().node_ids().into_iter().find(|&id| {
        engine.node(id).map(|n| n.class_name()).map(|class| class == "silk.prompt").unwrap_or(false)
    })?;
    let val = engine.node(id).and_then(|n| n.param("prompt")).ok()?;
    let text = val.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Send *text* into the graph: a `chat` pulse at its Prompt, or each deferred
/// run's `user_prompt` when there is no Prompt to pulse.
fn pulse_prompt(
    engine: &mut Engine,
    deferred: &HashSet<NodeId>,
    text: &str,
    queued: &mut VecDeque<NodeId>,
) -> Result<(), String> {
    let prompt = engine.graph().node_ids().into_iter().find(|&id| {
        engine.node(id).map(|n| n.class_name()).map(|class| class == "silk.prompt").unwrap_or(false)
    });
    if let Some(id) = prompt {
        // A Prompt that carries the text as a control as well as a message: the
        // pulse is what runs the agent, and the control is what a saved wire --
        // or a person re-opening the graph -- would show.
        let _ = engine.set_param(id, "prompt", Value::str(text));
        return engine
            .pulse_with(id, "chat", &Value::str(text))
            .map_err(|error| format!("the prompt could not pulse: {error}"));
    }
    for &id in deferred {
        let _ = engine.set_param(id, "user_prompt", Value::str(text));
        engine.set_dirty(id);
        queued.push_back(id);
    }
    Ok(())
}

/// Take every `Event::Execute` the engine has recorded into *queued*: what a
/// hook asked the host to run (`ui.execute()`, a pulse, a `done` chain).
fn collect_executes(engine: &mut Engine, queued: &mut VecDeque<NodeId>) {
    for event in engine.events().take_events() {
        if let Event::Execute(id) = event {
            queued.push_back(id);
        }
    }
}

/// Prepare node *id* with a live channel, run it, and apply the result. `true`
/// when a job actually ran.
///
/// Runs inline: a `silk.*` kind's `compute` either answers immediately
/// (`silk.endpoint`, `silk.model`) or hands its work to a detached run and
/// returns at once (`silk.agent`), so the only thing an inline run blocks is
/// itself — and a compiled app has nothing else to tick.
fn run_once(
    engine: &mut Engine,
    id: NodeId,
    tx: &Sender<LiveFrame>,
    detached: &mut HashMap<NodeId, u64>,
    executed: &mut HashSet<NodeId>,
) -> Result<bool, String> {
    if engine.node(id).map(|n| n.is_computing()).unwrap_or(false)
        || engine.node(id).map(|n| n.is_detached()).unwrap_or(false)
    {
        return Ok(false);
    }
    let Some(mut job) = engine
        .prepare_live(id, tx.clone())
        .map_err(|error| format!("{}: could not be prepared: {error}", name_of(engine, id)))?
    else {
        return Ok(false);
    };
    job.run();
    engine.finish(job);
    if let Ok(Some(run)) = engine.node(id).map(|n| n.detached()) {
        detached.insert(id, run.run_gen);
    }
    executed.insert(id);
    Ok(true)
}

/// Apply one drained batch: each run's displays, progress and stream chunks in
/// the exact order the run sent them -- across kinds and across nodes, the
/// order the channel kept -- then the endings, which apply after what their run
/// reported, never before.
///
/// A port whose buffer hit its cap reports the loss **out of band**: the
/// port's own values keep their type (a numeric stream is never handed a
/// string marker), and the chunks it lost are named here, on stderr, so a
/// compiled app's user sees that its stream is short.
fn apply_batch<F>(
    engine: &mut Engine,
    batch: Batch,
    detached: &mut HashMap<NodeId, u64>,
    on_stream: &mut F,
) -> Result<(), String>
where
    F: FnMut(&str, &str, &Value),
{
    for truncation in &batch.truncations {
        eprintln!("[weave] live stream truncated: {truncation}");
    }
    for frame in batch.updates {
        apply_effect(engine, frame.node, frame.run_gen, frame.effect, detached, on_stream)?;
    }
    for frame in batch.endings {
        apply_effect(engine, frame.node, frame.run_gen, frame.effect, detached, on_stream)?;
    }
    Ok(())
}

/// Apply one live effect: a stream or a display mid-run, or the run's ending.
fn apply_effect<F>(
    engine: &mut Engine,
    node: NodeId,
    run_gen: u64,
    effect: LiveEffect,
    detached: &mut HashMap<NodeId, u64>,
    on_stream: &mut F,
) -> Result<(), String>
where
    F: FnMut(&str, &str, &Value),
{
    if let LiveEffect::Complete(outcome) = &effect {
        let outcome = outcome.clone();
        let known = detached.get(&node).copied() == Some(run_gen);
        let applied = engine.finish_detached(node, run_gen, *outcome).map_err(|error| {
            format!("{}: the run's ending could not be applied: {error}", name_of(engine, node))
        })?;
        if applied || known {
            detached.remove(&node);
        }
        return Ok(());
    }
    let frame = LiveFrame { node, run_gen, effect };
    // A display, a progress bar or a chunk: the engine's own live path, which
    // checks the generation and forwards a stream to the sinks wired here.
    let applied = engine.apply_live(&frame).unwrap_or(false);
    if let (true, LiveEffect::Stream { port, value }) = (applied, &frame.effect) {
        let uid = engine.node(node).map(|n| n.uid()).unwrap_or_default().to_string();
        on_stream(&uid, port, value);
    }
    Ok(())
}

/// Forget a detached run the engine no longer owns: a stopped node's ending is
/// never coming, and waiting for it would only cost the timeout.
fn forget_ended(engine: &Engine, detached: &mut HashMap<NodeId, u64>) {
    detached.retain(|&node, run_gen| {
        engine.node(node).map(|n| n.detached()).ok().flatten().is_some_and(|run| run.run_gen == *run_gen)
    });
}

/// The nodes to run now: dirty, not manual, nothing out for them, and nothing
/// above them still to run.
///
/// Manual nodes are excluded on purpose — an Agent is `threaded_manual`, and a
/// headless run of one is a *pulse* (step 3), not a tick.
fn ready_nodes(engine: &Engine, detached: &HashMap<NodeId, u64>) -> Vec<NodeId> {
    let ids = engine.graph().node_ids();
    let to_run = |id: NodeId| {
        engine.node(id).map(|n| n.is_dirty()).unwrap_or(false)
            && engine.node(id).map(|n| n.state()).ok() != Some(NodeState::Disabled)
            && !engine.node(id).map(|n| n.is_manual()).unwrap_or(true)
    };
    let mut waiting: HashSet<NodeId> = HashSet::new();
    let mut stack: Vec<NodeId> = Vec::new();
    for &id in &ids {
        if to_run(id)
            || engine.node(id).map(|n| n.is_computing()).unwrap_or(false)
            || detached.contains_key(&id)
        {
            stack.extend(engine.graph().successors(id));
        }
    }
    while let Some(id) = stack.pop() {
        if waiting.insert(id) {
            stack.extend(engine.graph().successors(id));
        }
    }
    ids.into_iter()
        .filter(|&id| {
            to_run(id) && !engine.node(id).map(|n| n.is_computing()).unwrap_or(true) && !waiting.contains(&id)
        })
        .collect()
}

/// Stop every detached run and every registered one: what a timeout does before
/// it reports.
fn stop_runs(engine: &mut Engine, runtime: &Arc<SilkRuntime>) {
    engine.cancel_all_detached();
    runtime.runs.stop_all(true);
}

/// One node's name for a message: its title, else its class and id.
fn name_of(engine: &Engine, id: NodeId) -> String {
    let class = engine.node(id).map(|n| n.class_name()).unwrap_or("node").to_string();
    match engine.node(id).map(|n| n.title()) {
        Ok(title) if !title.is_empty() => format!("{title} ({class})"),
        _ => format!("{class} #{}", id.0),
    }
}

/// Step 5: every executed node's `last_error`, or `Ok(())` when the graph ran
/// clean.
fn verdict(engine: &Engine, executed: &HashSet<NodeId>) -> Result<(), String> {
    let mut failures: Vec<String> = Vec::new();
    let mut ids: Vec<NodeId> = executed.iter().copied().collect();
    ids.sort_by_key(|id| id.0);
    for id in ids {
        let Ok(Some(error)) = engine.node(id).map(|n| n.last_error()) else { continue };
        failures.push(format!("{}: {}", name_of(engine, id), error.message));
    }
    if failures.is_empty() { Ok(()) } else { Err(format!("the graph failed — {}", failures.join("; "))) }
}

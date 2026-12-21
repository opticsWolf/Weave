// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The `silk.*` control namespace (SILK_RUST_PLAN §17.1 item 3).
//!
//! One JSON-RPC namespace, registered on a `weave-control` session, so a front
//! end (or an agent) drives Silk without a second protocol:
//!
//! | Method | Params | Result |
//! |---|---|---|
//! | `silk.run_action` | `{uid, action, text?, item?, mode?, worker?, op?}` | `{ok, pending, running}` |
//! | `silk.queue` | `{uid}` | `{pending, children, running}` |
//! | `silk.decisions.list` | `{}` | `[DecisionRequest]` |
//! | `silk.decisions.answer` | `{request_id, decision, reason?}` | `{ok, reason?}` |
//! | `silk.grants.list` | `{}` | `[GrantRow]` |
//! | `silk.grants.revoke` | `{id}` or `{project, tool}` | `{ok, revoked}` |
//! | `silk.pins.list` | `{}` | `[PinRow]` |
//! | `silk.pins.revoke` | `{id}` | `{ok, revoked}` |
//! | `silk.pins.promote` | `{uid, id?/path?}` | `{ok, pin?, reason?}` |
//! | `silk.stop_all` | `{force?}` | `{stopped: [run id, …]}` |
//! | `silk.runtime.status` | `{}` | [`RuntimeStatus`] as JSON |
//! | `silk.transcript.list` | `{path?}` | `{ledgers: […]}` |
//! | `silk.transcript.rewind` | `{path, conv_id, at?}` | `{conv_id, leaf}` |
//! | `silk.transcript.fork` | `{path, conv_id, at?, title}` | `{conv_id}` |
//! | `silk.transcript.export` | `{path, conv_id, as_of?}` | `{messages: […]}` |
//! | `silk.transcript.purge` | `{path, id}` | `{ok}` |
//! | `silk.catalog.tools` | `{uid?}` | `{groups, servers}` |
//! | `silk.catalog.hooks` | `{}` | `[HookCatalogEntry]` |
//!
//! **None of them touches the engine.** Every method acts on the
//! `Arc<SilkRuntime>`'s actors — the run registry, the decision registry, the
//! grant store, the pin store, the ledgers, the tool catalog — which is what
//! §17.1 asks for: a control call that took the engine's mutex would deadlock
//! against the evaluation it was asking about.
//!
//! ## Shapes
//!
//! Where a view reads a row (`silk-gpui`'s `PendingItem`, `GrantRow`, `PinRow`,
//! `ToolCatalogView`, `HookCatalogEntry`, `DecisionRequest`), the namespace
//! returns exactly that row's JSON, so [`crate::gpui::HostSilkBackend`] can
//! deserialize it without a translation table, and a client that is not this
//! crate sees the same fields.
//!
//! ## Bounded waits
//!
//! Three of the runtime's answers are `async` (`status`, the ledger registry,
//! the MCP supervisor). [`wait`] is the one bridge: spawn the future on the
//! runtime, wait for it with a bound, and turn a wedged actor into an error
//! naming what was asked — never a hung control call.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value as J, json};
use silk_core::control::{Mode, PendingItem, RunControl};
use silk_runtime::SilkRuntime;
use silk_wire::{NodeUid, RunId};
use weave_control::native::NativeSession;
use weave_control::{NamespaceHandler, RpcError};

/// The prefix every method here answers under.
pub const NAMESPACE: &str = "silk";

/// How long a `silk.*` call waits for one async actor's answer.
pub const WAIT_BOUND: Duration = Duration::from_secs(5);

/// An async actor that did not answer inside [`WAIT_BOUND`]: what was asked, and
/// how long it had. A control call reports it; nothing hangs.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("{what} did not answer within {}s", .bound.as_secs_f64())]
pub struct Timeout {
    /// What was asked ("the runtime's status").
    pub what: String,
    /// How long it had.
    pub bound: Duration,
}

/// Wait, bounded, for one async runtime call from a synchronous control call.
///
/// The future runs on *handle* — the runtime's own tokio — and the answer comes
/// back over a **one-slot bounded** reply channel, so this is safe on any
/// thread:
///
/// * nothing here is `block_on`, so a control call that happens to sit on a
///   runtime worker cannot panic on a nested runtime, and no worker is held
///   while the call waits;
/// * a thread that belongs to a **multi-thread** runtime waits under
///   `block_in_place`, so the runtime keeps its other workers busy (a
///   `current_thread` runtime has no worker to hand over to, and panics if
///   asked);
/// * the reply channel holds at most one answer and the task posts it with
///   `try_send` (`09` §A6), so a waiter that has already given up costs the
///   runtime worker nothing: it never parks on a queue nobody reads;
/// * *what* names the call in the error, so a person reading it knows which of
///   Silk's actors did not answer.
pub fn wait<T, F>(handle: &tokio::runtime::Handle, what: &str, future: F) -> Result<T, Timeout>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let task = handle.spawn(async move {
        // A closed receiver is the timeout's doing, not an error to report.
        let _ = tx.try_send(future.await);
    });
    let multi_thread = tokio::runtime::Handle::try_current()
        .is_ok_and(|current| current.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
    let received = if multi_thread {
        tokio::task::block_in_place(|| rx.recv_timeout(WAIT_BOUND))
    } else {
        rx.recv_timeout(WAIT_BOUND)
    };
    received.map_err(|error| {
        if matches!(error, std::sync::mpsc::RecvTimeoutError::Timeout) {
            // Nothing waits for the answer any more, so the task that would
            // produce it is cancelled rather than left to finish.
            task.abort();
        }
        Timeout { what: what.to_string(), bound: WAIT_BOUND }
    })
}

/// The `silk.*` namespace over *runtime*.
pub fn namespace_handler(runtime: Arc<SilkRuntime>) -> NamespaceHandler {
    Arc::new(move |method, params| call(&runtime, method, params))
}

/// Register the namespace on *session* (`weave_control`'s
/// `Session::register_namespace`), so `silk.*` methods reach *runtime*.
pub fn register_namespace(session: &mut NativeSession, runtime: Arc<SilkRuntime>) -> Result<(), RpcError> {
    let handler = namespace_handler(runtime);
    session.register_namespace(NAMESPACE, move |method, params| handler(method, params))
}

/// [`register_namespace`] for a compiled app (`--target exe|app --features
/// silk`, M7.1/M7.2): every method is the same one, except that
/// `silk.catalog.tools` lists no tool a compiled, canvas-free app must not
/// offer ([`crate::compiled::is_excluded_tool`]), so the toolbox the app
/// draws and the tools an agent can call agree.
pub fn register_compiled_namespace(
    session: &mut NativeSession,
    runtime: Arc<SilkRuntime>,
) -> Result<(), RpcError> {
    let handler = compiled_namespace_handler(runtime);
    session.register_namespace(NAMESPACE, move |method, params| handler(method, params))
}

/// The namespace a compiled app registers: [`namespace_handler`] with §8.5's
/// canvas-editing and `node_dev_*` tools held back.
pub fn compiled_namespace_handler(runtime: Arc<SilkRuntime>) -> NamespaceHandler {
    Arc::new(move |method, params| call_with(&runtime, method, params, true))
}

/// One call: `method` is the part after `silk.`.
pub fn call(runtime: &Arc<SilkRuntime>, method: &str, params: &J) -> Result<J, RpcError> {
    call_with(runtime, method, params, false)
}

/// [`call`], with *compiled* choosing whether `silk.catalog.tools` holds the
/// canvas-editing and `node_dev_*` tools back (§8.5).
fn call_with(runtime: &Arc<SilkRuntime>, method: &str, params: &J, compiled: bool) -> Result<J, RpcError> {
    match method {
        "run_action" => run_action(runtime, params),
        "queue" => queue(runtime, params),
        "decisions.list" => decisions_list(runtime),
        "decisions.answer" => decisions_answer(runtime, params),
        "grants.list" => grants_list(runtime),
        "grants.revoke" => grants_revoke(runtime, params),
        "pins.list" => pins_list(runtime),
        "pins.revoke" => pins_revoke(runtime, params),
        "pins.promote" => pins_promote(runtime, params),
        "stop_all" => stop_all(runtime, params),
        "runtime.status" => runtime_status(runtime),
        "transcript.list" => transcript_list(runtime),
        "transcript.rewind" => transcript_rewind(runtime, params),
        "transcript.fork" => transcript_fork(runtime, params),
        "transcript.export" => transcript_export(runtime, params),
        "transcript.purge" => transcript_purge(runtime, params),
        "catalog.tools" => catalog_tools(runtime, params, compiled),
        "catalog.hooks" => Ok(catalog_hooks()),
        other => Err(RpcError::new(RpcError::METHOD_NOT_FOUND, format!("unknown silk method {other:?}"))),
    }
}

// ── arguments ────────────────────────────────────────────────────────────

fn text_arg(params: &J, key: &str) -> Option<String> {
    params.get(key).and_then(J::as_str).map(str::to_string)
}

fn str_arg(params: &J, key: &str) -> Result<String, RpcError> {
    match params.get(key) {
        Some(J::String(text)) => Ok(text.clone()),
        _ => Err(RpcError::params(format!("{key} is required"))),
    }
}

fn number_arg(params: &J, key: &str) -> Result<u64, RpcError> {
    match params.get(key) {
        Some(J::Number(number)) => {
            number.as_u64().ok_or_else(|| RpcError::params(format!("{key} must be a whole number")))
        }
        Some(J::String(text)) => {
            text.parse().map_err(|_| RpcError::params(format!("{key} must be a whole number")))
        }
        _ => Err(RpcError::params(format!("{key} is required"))),
    }
}

fn flag_arg(params: &J, key: &str) -> bool {
    params.get(key).and_then(J::as_bool).unwrap_or(false)
}

fn mode_arg(name: &str) -> Result<Mode, RpcError> {
    match name {
        "queue" => Ok(Mode::Queue),
        "steer" => Ok(Mode::Steer),
        "interrupt" => Ok(Mode::Interrupt),
        other => Err(RpcError::params(format!("{other:?} is not a queue mode (queue, steer, interrupt)"))),
    }
}

/// One pending item as the run queue shows it (`silk-gpui`'s `PendingItem`).
fn pending_json(item: &PendingItem) -> J {
    json!({"id": item.id.to_string(), "text": item.text, "mode": item.mode.as_str()})
}

/// The control of the node's run: `None` when the node is not running.
///
/// A node runs one agent at a time (§6.4.1), so the first live run is the one a
/// control call acts on; a second one (a run that has not finished unregistering
/// its id) is the same node's, and `by_node` answers it too.
fn control_of(runtime: &SilkRuntime, uid: &str) -> Option<RunControl> {
    let runs = runtime.runs.by_node(&NodeUid::from(uid));
    runs.first().map(|run| run.control().clone())
}

fn queue_state(control: Option<&RunControl>) -> J {
    match control {
        None => json!({"pending": [], "children": [], "running": false}),
        Some(control) => {
            let pending: Vec<J> = control.pending().iter().map(pending_json).collect();
            let children: Vec<J> = control
                .children()
                .iter()
                .map(|child| json!({"id": child.label(), "label": child.label(), "state": "running"}))
                .collect();
            json!({"pending": pending, "children": children, "running": true})
        }
    }
}

// ── runs ─────────────────────────────────────────────────────────────────

fn run_action(runtime: &Arc<SilkRuntime>, params: &J) -> Result<J, RpcError> {
    let uid = str_arg(params, "uid")?;
    // The request is read and checked first: a malformed run command is
    // malformed whether or not something is running, and saying so is more use
    // than a silent no-op.
    let request = RunRequest::parse(params)?;
    let Some(control) = control_of(runtime, &uid) else {
        // No live run holds the node's queue, and `run_action` never evaluates a
        // node (it must not take the engine): what it can report is that there
        // is nothing running to act on.
        return Ok(json!({"ok": true, "pending": [], "running": false}));
    };
    let ok = request.apply(&control)?;
    let mut out = queue_state(Some(&control));
    out["ok"] = json!(ok);
    Ok(out)
}

/// What one `silk.run_action` asks for, checked before it is applied.
#[derive(Clone, Debug, PartialEq)]
enum RunRequest {
    /// A prompt for the next run (`send`, `queue`), the current one (`steer`) or
    /// after cutting it (`interrupt`).
    Post { text: String, mode: Mode },
    /// §6.4.1's two stops.
    Stop { force: bool },
    /// Drop every waiting message.
    Clear,
    /// The `RoundsExhausted` banner: forget the last stop.
    Continue,
    /// Re-file one waiting message.
    SetMode { item: u64, mode: Mode },
    /// Drop one waiting message.
    Remove { item: u64 },
    /// Steer or stop one of an orchestrator's workers.
    Worker { worker: String, text: Option<String>, force: bool },
}

impl RunRequest {
    fn parse(params: &J) -> Result<RunRequest, RpcError> {
        let action = str_arg(params, "action")?;
        let message = text_arg(params, "text").or_else(|| text_arg(params, "message"));
        let needs_text = || -> Result<String, RpcError> {
            message
                .clone()
                .filter(|text| !text.trim().is_empty())
                .ok_or_else(|| RpcError::params(format!("silk.run_action {action} needs text")))
        };
        let item = || -> Result<u64, RpcError> {
            number_arg(params, "item")
                .or_else(|_| number_arg(params, "item_id"))
                .or_else(|_| number_arg(params, "id"))
        };
        Ok(match action.as_str() {
            // §6.4's two "next prompt" modes: a send with a live run waits, as a
            // queue does (starting a run is the node's own evaluation).
            "send" | "queue" => RunRequest::Post { text: needs_text()?, mode: Mode::Queue },
            "steer" => RunRequest::Post { text: needs_text()?, mode: Mode::Steer },
            "interrupt" => RunRequest::Post { text: needs_text()?, mode: Mode::Interrupt },
            "soft_stop" => RunRequest::Stop { force: false },
            "force_stop" => RunRequest::Stop { force: true },
            "clear" => RunRequest::Clear,
            "continue" => RunRequest::Continue,
            "set_mode" => RunRequest::SetMode { item: item()?, mode: mode_arg(&str_arg(params, "mode")?)? },
            "remove" => RunRequest::Remove { item: item()? },
            "worker" => {
                let worker = str_arg(params, "worker")?;
                let op = text_arg(params, "op").unwrap_or_else(|| "steer".to_string());
                match op.as_str() {
                    "steer" => RunRequest::Worker { worker, text: Some(needs_text()?), force: false },
                    "stop" => RunRequest::Worker { worker, text: None, force: flag_arg(params, "force") },
                    other => {
                        return Err(RpcError::params(format!(
                            "{other:?} is not a worker operation (steer, stop)"
                        )));
                    }
                }
            }
            other => {
                return Err(RpcError::params(format!(
                    "{other:?} is not a run action (send, queue, steer, interrupt, soft_stop, \
                     force_stop, clear, continue, set_mode, remove, worker)"
                )));
            }
        })
    }

    /// Apply it to the node's control: whether it did anything.
    fn apply(&self, control: &RunControl) -> Result<bool, RpcError> {
        Ok(match self {
            RunRequest::Post { text, mode } => control.post(text, *mode).is_some(),
            RunRequest::Stop { force } => {
                control.request_stop(*force);
                true
            }
            RunRequest::Clear => {
                control.take_queued();
                true
            }
            RunRequest::Continue => {
                control.reset();
                true
            }
            RunRequest::SetMode { item, mode } => control.set_mode(*item, *mode),
            RunRequest::Remove { item } => control.remove(*item),
            RunRequest::Worker { worker, text, force } => {
                let children = control.children();
                // A worker is named by its label, or by its position in the tree
                // when the label repeats (`silk-gpui`'s rows carry both).
                let child = children
                    .iter()
                    .find(|child| child.label() == worker)
                    .or_else(|| worker.parse::<usize>().ok().and_then(|index| children.get(index)))
                    .ok_or_else(|| {
                        RpcError::new(RpcError::REFUSED, format!("{worker:?} is not a worker of this run"))
                    })?;
                match text {
                    Some(text) => child.post(text, Mode::Steer).is_some(),
                    None => {
                        child.request_stop(*force);
                        true
                    }
                }
            }
        })
    }
}

fn queue(runtime: &Arc<SilkRuntime>, params: &J) -> Result<J, RpcError> {
    let uid = str_arg(params, "uid")?;
    Ok(queue_state(control_of(runtime, &uid).as_ref()))
}

fn stop_all(runtime: &Arc<SilkRuntime>, params: &J) -> Result<J, RpcError> {
    let force = flag_arg(params, "force");
    // §6.4.1's whole-process stop: what the inbox's header action asks for.
    let stopped: Vec<String> = runtime.runs.list().iter().map(|run| run.run_id().to_string()).collect();
    runtime.runs.stop_all(force);
    Ok(json!({"stopped": stopped, "force": force}))
}

// ── decisions ────────────────────────────────────────────────────────────

fn decisions_list(runtime: &Arc<SilkRuntime>) -> Result<J, RpcError> {
    let rows: Vec<J> = runtime
        .decisions
        .list()
        .into_iter()
        .map(|request| {
            // The inbox names the *node* that asked, so the row can focus it:
            // the run registry knows which node owns the run.
            let run = runtime.runs.get(&RunId::from(request.run_id.clone())).map(|run| run.snapshot());
            let uid = run.as_ref().and_then(|run| run.node.clone()).unwrap_or_else(|| request.run_id.clone());
            let agent = run
                .as_ref()
                .map(|run| run.agent.clone())
                .filter(|agent| !agent.is_empty())
                .or_else(|| request.chain.first().cloned())
                .unwrap_or_default();
            json!({
                "id": request.id,
                "uid": uid,
                "agent": agent,
                "tool": request.tool,
                "args_preview": request.args_preview,
                "reason": request.reason,
                "chain": request.chain,
                "floor": floor_name(request.floor),
            })
        })
        .collect();
    Ok(J::Array(rows))
}

fn decisions_answer(runtime: &Arc<SilkRuntime>, params: &J) -> Result<J, RpcError> {
    let id = text_arg(params, "request_id")
        .or_else(|| text_arg(params, "id"))
        .ok_or_else(|| RpcError::params("request_id is required"))?;
    let decision = match str_arg(params, "decision")?.as_str() {
        "deny" => silk_core::Decision::Deny { reason: text_arg(params, "reason") },
        "allow_once" => silk_core::Decision::AllowOnce,
        "allow_run" => silk_core::Decision::AllowRun,
        "allow_always" | "always_allow" => silk_core::Decision::AllowAlways,
        other => {
            return Err(RpcError::params(format!(
                "{other:?} is not a decision (deny, allow_once, allow_run, allow_always)"
            )));
        }
    };
    // `scope` is the answer itself: `allow_always` is the standing grant, and
    // `allow_run` the run's (§6.10), so a scope parameter has nothing to add.
    if runtime.decisions.answer(&id, decision) {
        Ok(json!({"ok": true}))
    } else {
        // Another window answered it, or the run it belonged to ended: not an
        // error, a row that is gone (the dock's `UiError::gone`).
        Ok(json!({"ok": false, "reason": format!("decision {id} is no longer open")}))
    }
}

// ── grants and pins ──────────────────────────────────────────────────────

/// `(id, project, tool)` for one standing grant: the id is what the dock's
/// revoke names, and the last `::` separates the tool from the project (a tool
/// name cannot hold one).
fn grant_json(grant: &silk_core::toolbox::Grant) -> J {
    json!({
        "id": format!("{}::{}", grant.project, grant.tool_name),
        "subject": if grant.project.is_empty() { "(no project)" } else { &grant.project },
        "scope": grant.tool_name,
        "node": J::Null,
        "granted_by": grant.granted_by,
        "expires": J::Null,
    })
}

fn grants_list(runtime: &Arc<SilkRuntime>) -> Result<J, RpcError> {
    let rows: Vec<J> = runtime.grants.all_grants().iter().map(grant_json).collect();
    Ok(J::Array(rows))
}

fn grants_revoke(runtime: &Arc<SilkRuntime>, params: &J) -> Result<J, RpcError> {
    let (project, tool) = match (text_arg(params, "project"), text_arg(params, "tool")) {
        (Some(project), Some(tool)) => (project, tool),
        _ => {
            let id = str_arg(params, "id")?;
            id.rsplit_once("::")
                .map(|(project, tool)| (project.to_string(), tool.to_string()))
                .ok_or_else(|| RpcError::params(format!("{id:?} is not a grant id")))?
        }
    };
    match runtime.grants.revoke_in(&project, &tool) {
        Ok(revoked) => Ok(json!({"ok": true, "revoked": revoked})),
        Err(reason) => Err(RpcError::new(RpcError::REFUSED, reason)),
    }
}

fn pin_json(pin: &silk_sandbox::pins::Pin) -> J {
    json!({
        "id": pin.name,
        "label": if pin.path.is_empty() { &pin.name } else { &pin.path },
        "sha256": pin.digests.values().next().cloned().unwrap_or_default(),
        "node": J::Null,
        "pinned_at": Some(format!("{:.0}", pin.pinned_at)),
    })
}

fn pins_list(runtime: &Arc<SilkRuntime>) -> Result<J, RpcError> {
    let rows: Vec<J> = runtime.pins().all().iter().map(pin_json).collect();
    Ok(J::Array(rows))
}

fn pins_revoke(runtime: &Arc<SilkRuntime>, params: &J) -> Result<J, RpcError> {
    let name = str_arg(params, "id").or_else(|_| str_arg(params, "name"))?;
    match runtime.pins().unpin(&name) {
        Ok(revoked) => Ok(json!({"ok": true, "revoked": revoked})),
        Err(reason) => Err(RpcError::new(RpcError::REFUSED, reason)),
    }
}

fn pins_promote(runtime: &Arc<SilkRuntime>, params: &J) -> Result<J, RpcError> {
    let uid = text_arg(params, "uid").unwrap_or_default();
    // D71's human-only action: re-approve the build a node's kind is pinned to.
    // Replacing a node's kind is a document edit, which the shell makes, not
    // this namespace — what it can do is say the build is approved.
    let name = text_arg(params, "id").or_else(|| text_arg(params, "name"));
    let name = match name {
        Some(name) => name,
        None => {
            return Ok(json!({
                "ok": false,
                "uid": uid,
                "reason": "promoting a node's kind needs the pinned build's name (id)",
            }));
        }
    };
    let path = text_arg(params, "path")
        .or_else(|| runtime.pins().get(&name).map(|pin| pin.path))
        .filter(|path| !path.is_empty());
    let Some(path) = path else {
        return Ok(json!({"ok": false, "uid": uid, "reason": format!("pin {name:?} names no path")}));
    };
    match runtime.pins().pin(&name, std::path::Path::new(&path), "human", "promoted from the grant manager") {
        Ok(Some(pin)) => Ok(json!({"ok": true, "uid": uid, "pin": pin_json(&pin)})),
        Ok(None) => Ok(json!({"ok": false, "uid": uid, "reason": format!("pin {name:?} was not written")})),
        Err(reason) => Ok(json!({"ok": false, "uid": uid, "reason": reason})),
    }
}

// ── status ───────────────────────────────────────────────────────────────

fn runtime_status(runtime: &Arc<SilkRuntime>) -> Result<J, RpcError> {
    let owned = runtime.clone();
    let handle = owned.handle().clone();
    let status = wait(&handle, "the runtime's status", async move { owned.status().await })
        .map_err(|error| RpcError::new(RpcError::INTERNAL, error.to_string()))?;
    serde_json::to_value(&status)
        .map_err(|error| RpcError::new(RpcError::INTERNAL, format!("the status does not serialize: {error}")))
}

// ── transcripts ──────────────────────────────────────────────────────────

fn transcript_list(runtime: &Arc<SilkRuntime>) -> Result<J, RpcError> {
    let owned = runtime.clone();
    let handle = owned.handle().clone();
    let mut ledgers = wait(&handle, "the open ledgers", async move { owned.ledgers.paths().await })
        .map_err(|error| RpcError::new(RpcError::INTERNAL, error.to_string()))?;
    // §4.2's registry holds every open session database; each is the
    // workspace's one session.okf, which carries its transcript beside the
    // plan and history.
    let name = silk_ledger::LedgerKind::Transcript.file_name();
    ledgers.retain(|path| path.ends_with(name));
    Ok(json!({"ledgers": ledgers}))
}

fn transcript_path(params: &J) -> Result<String, RpcError> {
    str_arg(params, "path")
        .or_else(|_| text_arg(params, "uid").ok_or_else(|| RpcError::params("path is required")))
}

fn transcript_ledger(
    runtime: &Arc<SilkRuntime>,
    params: &J,
) -> Result<Arc<silk_ledger::TranscriptLedger>, RpcError> {
    let path = transcript_path(params)?;
    let owned = runtime.clone();
    let handle = owned.handle().clone();
    let opening = path.clone();
    let ledger = wait(&handle, "the transcript ledger", async move {
        silk_ledger::TranscriptLedger::open_at(&owned.ledgers, opening).await
    })
    .map_err(|error| RpcError::new(RpcError::INTERNAL, error.to_string()))?
    .map_err(|error| RpcError::new(RpcError::REFUSED, format!("{path}: {error}")))?;
    Ok(Arc::new(ledger))
}

/// One transcript call's shape: open the ledger `params` names, wait bounded for
/// `op` on it, and map what failed the way every transcript call reports it — a
/// wait that timed out is `INTERNAL`, a ledger that refused is `REFUSED`.
fn run_ledger_op<T, F, Fut>(runtime: &Arc<SilkRuntime>, params: &J, what: &str, op: F) -> Result<T, RpcError>
where
    F: FnOnce(Arc<silk_ledger::TranscriptLedger>) -> Fut,
    Fut: Future<Output = Result<T, silk_ledger::LedgerError>> + Send + 'static,
    T: Send + 'static,
{
    let ledger = transcript_ledger(runtime, params)?;
    let handle = runtime.handle().clone();
    wait(&handle, what, op(ledger))
        .map_err(|error| RpcError::new(RpcError::INTERNAL, error.to_string()))?
        .map_err(|error| RpcError::new(RpcError::REFUSED, error.to_string()))
}

fn transcript_rewind(runtime: &Arc<SilkRuntime>, params: &J) -> Result<J, RpcError> {
    let conv = str_arg(params, "conv_id")?;
    let at = text_arg(params, "at");
    let calling = conv.clone();
    let leaf = run_ledger_op(runtime, params, "the rewind", |ledger| async move {
        ledger.rewind(&calling, at.as_deref(), None).await
    })?;
    Ok(json!({"conv_id": conv, "leaf": leaf}))
}

fn transcript_fork(runtime: &Arc<SilkRuntime>, params: &J) -> Result<J, RpcError> {
    let conv = str_arg(params, "conv_id")?;
    let title = text_arg(params, "title").unwrap_or_else(|| format!("{conv} (fork)"));
    let at = text_arg(params, "at");
    let (naming, naming_title) = (conv.clone(), title.clone());
    let forked = run_ledger_op(runtime, params, "the fork", |ledger| async move {
        ledger.fork_in_place(&naming, at.as_deref(), &naming_title).await
    })?;
    Ok(json!({"conv_id": forked, "title": title}))
}

fn transcript_export(runtime: &Arc<SilkRuntime>, params: &J) -> Result<J, RpcError> {
    let conv = str_arg(params, "conv_id")?;
    let as_of = text_arg(params, "as_of");
    let reading = conv.clone();
    let messages = run_ledger_op(runtime, params, "the transcript", |ledger| async move {
        ledger.build_context(&reading, as_of.as_deref()).await
    })?;
    Ok(json!({"conv_id": conv, "messages": messages}))
}

fn transcript_purge(runtime: &Arc<SilkRuntime>, params: &J) -> Result<J, RpcError> {
    let entry = str_arg(params, "id")?;
    let redacting = entry.clone();
    run_ledger_op(runtime, params, "the redaction", |ledger| async move { ledger.redact(&redacting).await })?;
    Ok(json!({"ok": true, "id": entry}))
}

// ── catalogs ─────────────────────────────────────────────────────────────

/// The tool catalog of one agent, as `x-silk.tool_tree` draws it.
///
/// A run's tool set is the runtime's native factories plus the components a
/// person loaded (§9), and an agent narrows it — so what this answers is the
/// *process's* catalog: what could be given to a run. The MCP half lists the
/// sessions the supervisor holds (their tool count, not their names: a server's
/// tools belong to its node's toolbox).
fn catalog_tools(runtime: &Arc<SilkRuntime>, _params: &J, compiled: bool) -> Result<J, RpcError> {
    let mut groups: Vec<J> = Vec::new();
    // A state root that cannot be opened as a sandbox is not a tool catalog:
    // say nothing rather than name tools that cannot run.
    if let Ok(sandbox) = silk_sandbox::Sandbox::open(&runtime.config.root) {
        let tools: Vec<J> = runtime
            .tools
            .native_tools(Arc::new(sandbox))
            .iter()
            // §8.5: a compiled, canvas-free app offers no graph-authoring tool
            // and no `node_dev_*` tool — a window's editor owns those.
            .filter(|tool| !(compiled && crate::compiled::is_excluded_tool(tool.name())))
            .map(|tool| {
                json!({
                    "name": tool.name(),
                    "about": tool.description(),
                    "floor": floor_name(tool.floor()),
                    "enabled": true,
                })
            })
            .collect();
        if !tools.is_empty() {
            groups.push(json!({"name": "native", "tools": tools}));
        }
    }
    let loaded: Vec<J> = runtime
        .tools
        .loaded()
        .into_iter()
        .map(|name| {
            json!({"name": name, "about": "a pinned WASM component", "floor": "exec", "enabled": true})
        })
        .collect();
    if !loaded.is_empty() {
        groups.push(json!({"name": "components", "tools": loaded}));
    }
    let owned = runtime.clone();
    let handle = owned.handle().clone();
    let servers: Vec<J> = wait(&handle, "the MCP sessions", async move { owned.mcp.status(None).await })
        .map_err(|error| RpcError::new(RpcError::INTERNAL, error.to_string()))?
        .into_iter()
        .map(|server| {
            json!({
                "name": server.server_id,
                "tools": [],
                "node": server.node_uid,
                "state": server.state.label(),
                "tools_count": server.tools,
            })
        })
        .collect();
    Ok(json!({"groups": groups, "servers": servers}))
}

/// `silk_core::toolbox::Floor` as the tree badges it (`silk-gpui`'s `Floor` has
/// four: read, write, exec, net). A `Load` floor is code the host loads, which
/// the tree shows as an exec — and its row says so in `about`.
fn floor_name(floor: silk_core::toolbox::Floor) -> &'static str {
    match floor {
        silk_core::toolbox::Floor::ReadOnly => "read",
        silk_core::toolbox::Floor::Mutating => "write",
        silk_core::toolbox::Floor::Process => "exec",
        silk_core::toolbox::Floor::External => "net",
        silk_core::toolbox::Floor::Load => "exec",
    }
}

/// Every hook a ToolBox node can configure (`x-silk.hooks`), one row per
/// `HookEvent` (§6.7).
///
/// The sixteen names are Python's, exactly; the schema is the empty object the
/// form starts from, because a hook's configuration is the node's
/// `hooks_config`, not per-event fields.
fn catalog_hooks() -> J {
    let rows: Vec<J> = silk_core::hooks::HookEvent::ALL
        .into_iter()
        .map(|event| {
            let id = event.as_str();
            let about = if event.is_tool_level() {
                "fires for the tools a hook is bound to"
            } else {
                "fires for every run, whatever the hook is bound to"
            };
            json!({
                "id": id,
                "name": humanize(id),
                "about": about,
                "schema": {
                    "type": "object",
                    "properties": {},
                    "description": format!("{about} ({id})"),
                },
            })
        })
        .collect();
    J::Array(rows)
}

/// `before_model_request` → `Before model request`.
fn humanize(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    let mut start = true;
    for ch in id.chars() {
        if ch == '_' {
            out.push(' ');
            start = false;
            continue;
        }
        if start {
            out.extend(ch.to_uppercase());
            start = false;
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_method_is_not_found() {
        let runtime = Arc::new(
            silk_runtime::SilkRuntime::builder()
                .root(std::env::temp_dir().join(format!("weave-silk-control-{}", std::process::id())))
                .build()
                .expect("a runtime in a temporary directory"),
        );
        let error = call(&runtime, "nonsense", &json!({})).unwrap_err();
        assert_eq!(error.code, RpcError::METHOD_NOT_FOUND);
        assert!(error.message.contains("nonsense"), "{}", error.message);
    }

    /// The methods the module's namespace table (its descriptor) lists, after `silk.`.
    fn described_methods(source: &str) -> Vec<String> {
        source
            .lines()
            .filter_map(|line| line.strip_prefix("//! | `silk."))
            .filter_map(|rest| rest.split_once('`').map(|(method, _)| method.to_string()))
            .collect()
    }

    /// The method names `call_with`'s `match` has an arm for.
    fn dispatched_methods(source: &str) -> Vec<String> {
        let body = source.split_once("fn call_with(").expect("call_with is defined").1;
        let body = body.split_once("other => Err(").expect("call_with ends in a catch-all").0;
        body.lines()
            .filter_map(|line| line.trim().strip_prefix('"'))
            .filter_map(|rest| rest.split_once("\" =>").map(|(method, _)| method.to_string()))
            .collect()
    }

    /// Methods in *a* missing from *b*.
    fn missing(a: &[String], b: &[String]) -> Vec<String> {
        a.iter().filter(|m| !b.contains(m)).cloned().collect()
    }

    #[test]
    fn every_described_method_is_dispatched_and_back() {
        let source = include_str!("control.rs");
        let described = described_methods(source);
        let dispatched = dispatched_methods(source);
        assert_eq!(described.len(), 18, "the descriptor's methods: {described:?}");
        assert_eq!(missing(&described, &dispatched), Vec::<String>::new(), "described but not dispatched");
        assert_eq!(missing(&dispatched, &described), Vec::<String>::new(), "dispatched but not described");

        // The check fails both ways: a dropped arm, and an arm the table lacks.
        let dropped = source.replacen("\"pins.list\" => pins_list(runtime),", "", 1);
        assert_ne!(dropped, source, "the probe removed an arm");
        assert_eq!(missing(&described, &dispatched_methods(&dropped)), vec!["pins.list".to_string()]);
        let extra = source.replacen(
            "        other => Err(",
            "        \"pins.extra\" => pins_list(runtime),\n        other => Err(",
            1,
        );
        assert_eq!(missing(&dispatched_methods(&extra), &described), vec!["pins.extra".to_string()]);
    }

    #[test]
    fn a_hook_catalog_is_the_sixteen_events() {
        let rows = catalog_hooks();
        let rows = rows.as_array().expect("an array");
        assert_eq!(rows.len(), 16, "§6.7's sixteen hooks");
        assert_eq!(rows[0]["id"], "before_model_request");
        assert_eq!(rows[0]["name"], "Before model request");
        assert_eq!(humanize("wrap_tool_execute"), "Wrap tool execute");
    }

    #[test]
    fn arguments_are_read_with_their_own_errors() {
        let params = json!({"uid": "n1", "item": 7, "force": true, "mode": "steer"});
        assert_eq!(str_arg(&params, "uid").unwrap(), "n1");
        assert_eq!(number_arg(&params, "item").unwrap(), 7);
        assert!(flag_arg(&params, "force"));
        assert_eq!(mode_arg(&str_arg(&params, "mode").unwrap()).unwrap(), Mode::Steer);
        assert_eq!(str_arg(&params, "missing").unwrap_err().code, RpcError::INVALID_PARAMS);
        assert!(mode_arg("nonsense").is_err());
    }
}

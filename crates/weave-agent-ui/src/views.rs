// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The surfaces as Weave extensions: a [`DockExtension`] per declared dock
//! surface, a [`BodyRenderer`] for the set's agent nodes, and the
//! registration that turns a loaded set's [`SurfacePlan`] into both.
//!
//! ## Identity
//!
//! As with any GPUI extension front end, a dock or body is asked for an element
//! every frame, so the entity behind it is created once and kept in a
//! thread-local map under `"{window}.{key}"` ([`view_key`]): two windows of
//! one `App` showing the same document are two transcripts, never one view
//! repainted by both. [`prune_window`] gives a closed window's entries back;
//! [`register`] hooks it to the registry's window-close.
//!
//! ## Live frames reach the docks through the window
//!
//! A dock is not handed a node. The window shows its graph to the hook
//! [`register`] installs before it draws, and that records every agent node's
//! new `transcript` frames, `decisions` display and state in a per-window,
//! per-namespace buffer ([`Live`]), whether the node is on screen or not. (An
//! agent body records its own node too, for a host without the hook.) The
//! docks of that namespace drain it when they build, and resync over RPC
//! (`history.page`, `decision.list`, `run.list`) when they bind. The
//! transcript and composer show the buffer's *focus*.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::input::TextareaState;
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::gpui::{AnyWindowHandle, Context, Entity, Focusable, Subscription, WeakEntity};
use gpui_kit::{AnyElement, App, SharedString, Window, WindowId, div, prelude::*, px};
use lace_gpui::dock_icons::DockIcon;
use lace_widgets::ActiveStyle as _;
use lace_widgets::agent::{
    BranchLine, ChunkRequest, ComposerEvent, Decision, DecisionCard, EntryId, MessageAction, MessageActions,
    Picture, PromptComposer, Submission, TranscriptEvent, TranscriptView,
};
use lace_widgets::controls::{ComboBox, ProgressBar, PushButton, ScrollArea, TextEdit, ToolButton};
use lace_widgets::dialogs::{FileDialogOptions, pick_path};
use lace_widgets::views::{Column, Delegate, ItemModel, ItemView, Mode, ModelEvent, Value};
use serde_json::Value as J;
use weave_contracts::agent_ui::{
    self, AgentOption, AgentOptions, AgentOptionsParams, BlobGet, BlobHash, BlobStored, DecisionAnswer,
    DecisionAnswerParams, DecisionList, DecisionListParams, DecisionRequest, DecisionResolve, GrantKind,
    GrantList, GrantListParams, GrantSet, HistoryPageParams, Method, PromptCancel, RunAction,
    RunActionParams, RunList, RunRow, SessionEdit, SessionEdited, SessionOp, SessionTree, SessionTreeParams,
    Submitted, Surface, Verdict,
};
use weave_gpui_ext::{
    BodyCtx, BodyPlacement, BodyRenderer, CallGuard, CancelToken, DockCtx, DockExtension, DockSide,
    ExtensionHost, ExtensionRegistry, render_unknown_dock_fallback,
};
use weave_view::{GraphModel, NodeView};

use crate::client::{ClientError, decode_blob_response, decode_history_page};
use crate::files::{self, Chips, Offer, Upload};
pub use crate::live::{AgentChoice, AgentRow, AgentSettings, Live, LiveNode, MAX_LIVE_FRAMES};
use crate::state::{
    self, AgentBodyState, DecisionsState, RunQueueState, SUBMIT_MODES, outcome_label, run_state_label,
    submit_mode_label,
};
use crate::surfaces::{Placement, ReportLine, SurfacePlan};
use crate::transcript::{Scrollback, TranscriptBinding, ViewSink};

// ---------------------------------------------------------------- identity

/// One shared `run.list` read for a window and plugin namespace.
#[derive(Default)]
struct RunRequest {
    pending: Option<CallGuard>,
    /// The graph generation the in-flight read was asked for.
    requested: Option<u64>,
    completed: Option<u64>,
    /// A state change or an explicit refresh arrived while a read was running.
    again: bool,
}

thread_local! {
    static LIVE: RefCell<BTreeMap<String, Live>> = const { RefCell::new(BTreeMap::new()) };
    static BODIES: RefCell<BTreeMap<String, (BodySig, AgentBodyState)>> = const { RefCell::new(BTreeMap::new()) };
    static TRANSCRIPTS: RefCell<BTreeMap<String, Entity<TranscriptPanel>>> = const { RefCell::new(BTreeMap::new()) };
    static COMPOSERS: RefCell<BTreeMap<String, Entity<ComposerPanel>>> = const { RefCell::new(BTreeMap::new()) };
    static DECISIONS: RefCell<BTreeMap<String, Entity<DecisionsPanel>>> = const { RefCell::new(BTreeMap::new()) };
    static QUEUES: RefCell<BTreeMap<String, Entity<RunQueuePanel>>> = const { RefCell::new(BTreeMap::new()) };
    static RUN_REQUESTS: RefCell<BTreeMap<String, RunRequest>> = const { RefCell::new(BTreeMap::new()) };
}

/// The key a view is cached under: the window drawing it, then its own key.
fn view_key(window: &Window, key: &str) -> String {
    window_key(window.window_handle().window_id(), key)
}

fn window_key(window_id: WindowId, key: &str) -> String {
    format!("{}.{key}", window_id.as_u64())
}

/// Every key of *window_id* and none of another window's (the dot keeps
/// window `1` off windows `10`, `11`, …).
fn window_prefix(window_id: WindowId) -> String {
    format!("{}.", window_id.as_u64())
}

/// Take *prefix*'s entries out of *slot*, handing the values back to be
/// dropped once no borrow is held (a `Drop` may re-enter these maps).
fn drain_window<T: 'static>(
    slot: &'static std::thread::LocalKey<RefCell<BTreeMap<String, T>>>,
    prefix: &str,
) -> Vec<T> {
    slot.with(|cell| {
        let mut map = cell.borrow_mut();
        let keys: Vec<String> = map.keys().filter(|key| key.starts_with(prefix)).cloned().collect();
        keys.into_iter().filter_map(|key| map.remove(&key)).collect()
    })
}

/// Forget every view and live buffer cached for *window_id*: what the
/// window-close hook [`register`] installs calls.
pub fn prune_window(window_id: WindowId) {
    let prefix = window_prefix(window_id);
    let drained = (
        drain_window(&LIVE, &prefix),
        drain_window(&BODIES, &prefix),
        drain_window(&TRANSCRIPTS, &prefix),
        drain_window(&COMPOSERS, &prefix),
        drain_window(&DECISIONS, &prefix),
        drain_window(&QUEUES, &prefix),
        drain_window(&RUN_REQUESTS, &prefix),
    );
    drop(drained);
}

/// How many views and buffers are cached for *window_id* (a test asks).
pub fn cached_views_for(window_id: WindowId) -> usize {
    let prefix = window_prefix(window_id);
    fn count<T: 'static>(
        slot: &'static std::thread::LocalKey<RefCell<BTreeMap<String, T>>>,
        prefix: &str,
    ) -> usize {
        slot.with(|cell| cell.borrow().keys().filter(|key| key.starts_with(prefix)).count())
    }
    count(&LIVE, &prefix)
        + count(&BODIES, &prefix)
        + count(&TRANSCRIPTS, &prefix)
        + count(&COMPOSERS, &prefix)
        + count(&DECISIONS, &prefix)
        + count(&QUEUES, &prefix)
}

/// Forget everything, in every window: a test process builds one `App` per
/// test on one thread, and an `Entity` belongs to the `App` that made it.
pub fn clear_cached_views() {
    let drained = (
        LIVE.with(|c| std::mem::take(&mut *c.borrow_mut())),
        BODIES.with(|c| std::mem::take(&mut *c.borrow_mut())),
        TRANSCRIPTS.with(|c| std::mem::take(&mut *c.borrow_mut())),
        COMPOSERS.with(|c| std::mem::take(&mut *c.borrow_mut())),
        DECISIONS.with(|c| std::mem::take(&mut *c.borrow_mut())),
        QUEUES.with(|c| std::mem::take(&mut *c.borrow_mut())),
        RUN_REQUESTS.with(|c| std::mem::take(&mut *c.borrow_mut())),
    );
    drop(drained);
}

/// Record the agents of *graph*, nodes of *kinds* with a transcript, for the
/// panes of *namespace* in *window_id*, and which one is *selected*.
fn observe_graph(
    window_id: WindowId,
    namespace: &str,
    kinds: &[String],
    graph: &GraphModel,
    selected: &BTreeSet<String>,
) {
    let agents: Vec<&NodeView> =
        graph.nodes.values().filter(|n| kinds.contains(&n.kind) && has_transcript(n)).collect();
    let key = window_key(window_id, namespace);
    if agents.is_empty() && !LIVE.with(|c| c.borrow().contains_key(&key)) {
        return;
    }
    let mut chosen = agents.iter().filter(|n| selected.contains(&n.uid));
    // Several agents selected at once name none of them.
    let one = chosen.next().filter(|_| chosen.next().is_none()).map(|n| n.uid.as_str());
    let named: Vec<_> = agents.iter().map(|n| (n.uid.clone(), n.title.clone())).collect();
    let settings: BTreeMap<String, AgentSettings> = agents
        .iter()
        .map(|node| {
            let settings = node
                .params
                .iter()
                // A value that can come over a wire, such as the task's text,
                // does not say which agent it is.
                .filter(|param| !param.backs_input)
                .map(|param| (param.name.clone(), weave_view::form::py_str(&param.value)))
                .collect();
            (node.uid.clone(), AgentSettings { kind: node.kind.clone(), settings })
        })
        .collect();
    with_live(&key, |live| {
        live.observe_graph_with_settings(&named, |uid| graph.nodes.contains_key(uid), one, &settings);
        for n in &agents {
            live.observe(&n.uid, &n.state, &n.streams, &n.displays);
        }
    });
}

/// Whether *node* has a transcript to stream: a set's models, tools and
/// loaders have no run to show.
fn has_transcript(node: &NodeView) -> bool {
    node.outputs.iter().any(|p| p.name == agent_ui::TRANSCRIPT_PORT)
}

/// Change the live buffer of *namespace* in *window_id*: pick or pin an agent.
pub fn update_live<R>(window_id: WindowId, namespace: &str, f: impl FnOnce(&mut Live) -> R) -> R {
    with_live(&window_key(window_id, namespace), f)
}

/// The live buffer of *namespace* in *window_id* (a copy).
pub fn live_for(window_id: WindowId, namespace: &str) -> Live {
    LIVE.with(|c| c.borrow().get(&window_key(window_id, namespace)).cloned().unwrap_or_default())
}

/// Push node state/streams/displays into the per-window live buffer without
/// requiring an `agent_body` node to be rendered (M2).
pub fn observe_node(
    window_id: WindowId,
    namespace: &str,
    uid: &str,
    state: &str,
    streams: &[(String, J)],
    displays: &BTreeMap<String, J>,
) -> bool {
    with_live(&window_key(window_id, namespace), |live| live.observe(uid, state, streams, displays))
}

/// Relay a `<namespace>.decisions` event into the per-window live buffer even
/// when no `agent_body` node is rendered (M2).
pub fn push_decisions_event(
    window_id: WindowId,
    namespace: &str,
    event: &weave_contracts::agent_ui::DecisionsEvent,
) -> bool {
    with_live(&window_key(window_id, namespace), |live| live.observe_decisions(event))
}

/// The transcript panel the dock *id* shows in *window_id*, once built.
pub fn transcript_panel(window_id: WindowId, id: &str) -> Option<Entity<TranscriptPanel>> {
    TRANSCRIPTS.with(|c| c.borrow().get(&window_key(window_id, id)).cloned())
}

/// The composer panel the dock *id* shows in *window_id*, once built.
pub fn composer_panel(window_id: WindowId, id: &str) -> Option<Entity<ComposerPanel>> {
    COMPOSERS.with(|c| c.borrow().get(&window_key(window_id, id)).cloned())
}

/// The decisions panel the dock *id* shows in *window_id*, once built.
pub fn decisions_panel(window_id: WindowId, id: &str) -> Option<Entity<DecisionsPanel>> {
    DECISIONS.with(|c| c.borrow().get(&window_key(window_id, id)).cloned())
}

/// The run-queue panel the dock *id* shows in *window_id*, once built.
pub fn run_queue_panel(window_id: WindowId, id: &str) -> Option<Entity<RunQueuePanel>> {
    QUEUES.with(|c| c.borrow().get(&window_key(window_id, id)).cloned())
}

fn with_live<R>(key: &str, f: impl FnOnce(&mut Live) -> R) -> R {
    LIVE.with(|c| f(c.borrow_mut().entry(key.to_string()).or_default()))
}

/// The entity cached under *key*, made by *make* the first time.
fn cached<T: 'static>(
    slot: &'static std::thread::LocalKey<RefCell<BTreeMap<String, Entity<T>>>>,
    key: &str,
    make: impl FnOnce() -> Entity<T>,
) -> Entity<T> {
    if let Some(entity) = slot.with(|c| c.borrow().get(key).cloned()) {
        return entity;
    }
    let entity = make();
    slot.with(|c| c.borrow_mut().insert(key.to_string(), entity.clone()));
    entity
}

/// Dispatch a plugin RPC call off the UI render path.
///
/// When the host exposes a direct thread-safe [`ExtensionHost::plugin_rpc`],
/// the call runs on GPUI's background executor and checks the returned
/// [`CallGuard`]'s token cooperatively (forwarding `rpc_cancel` to the service
/// child when dropped or replaced). Otherwise the call is deferred off the
/// current render/build stack via `cx.spawn`.
fn spawn_rpc<T: 'static>(
    host: &Rc<dyn ExtensionHost>,
    namespace: &str,
    method: Method,
    params: J,
    cx: &mut Context<T>,
    on_done: impl FnOnce(&mut T, Result<J, ClientError>, &mut Context<T>) + 'static,
) -> CallGuard {
    let full = method.qualified(namespace);
    spawn_control_raw(host, Some(namespace), full, params, cx, on_done)
}

fn spawn_control_raw<T: 'static>(
    host: &Rc<dyn ExtensionHost>,
    namespace: Option<&str>,
    full: String,
    params: J,
    cx: &mut Context<T>,
    on_done: impl FnOnce(&mut T, Result<J, ClientError>, &mut Context<T>) + 'static,
) -> CallGuard {
    let token = CancelToken::new();
    let guard = CallGuard::new(token.clone());
    let bg_rpc = namespace.and_then(|ns| host.plugin_rpc(ns));
    if let Some(rpc) = bg_rpc {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let flag = token.flag();
        let full_bg = full.clone();
        let spawned = std::thread::Builder::new().name("agent-ui-rpc".into()).spawn(move || {
            let res = rpc(&full_bg, params, &flag)
                .map_err(|e| ClientError::Rpc { code: e.code, message: e.message });
            let _ = tx.send(res);
        });
        cx.spawn(async move |weak, cx| {
            let result = match spawned {
                Err(e) => Err(ClientError::Rpc {
                    code: -32603,
                    message: format!("cannot start plugin RPC thread: {e}"),
                }),
                Ok(_) => loop {
                    if token.is_cancelled() {
                        return;
                    }
                    match rx.try_recv() {
                        Ok(res) => break res,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            break Err(ClientError::Rpc {
                                code: -32603,
                                message: "plugin RPC thread exited".into(),
                            });
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                            cx.background_executor().timer(std::time::Duration::from_millis(10)).await;
                        }
                    }
                },
            };
            if token.is_cancelled() {
                return;
            }
            let _ = weak.update(cx, |panel, cx| {
                if !token.is_cancelled() {
                    on_done(panel, result, cx);
                }
            });
        })
        .detach();
    } else {
        let host = Rc::clone(host);
        cx.spawn(async move |weak, cx| {
            if token.is_cancelled() {
                return;
            }
            let result = cx.update(|cx| {
                host.call_control(&full, params, cx)
                    .map_err(|e| ClientError::Rpc { code: e.code, message: e.message })
            });
            if token.is_cancelled() {
                return;
            }
            let _ = weak.update(cx, |panel, cx| {
                if !token.is_cancelled() {
                    on_done(panel, result, cx);
                }
            });
        })
        .detach();
    }
    guard
}

/// Ask for the shared run rows when the graph moved, or when *force* names an
/// action that changed them. One read flies per window and namespace; a change
/// during a read schedules exactly one more afterwards.
fn pump_run_list(
    key: String,
    host: Rc<dyn ExtensionHost>,
    namespace: String,
    window: AnyWindowHandle,
    generation: u64,
    force: bool,
    cx: &mut App,
) {
    let start = RUN_REQUESTS.with(|cell| {
        let mut requests = cell.borrow_mut();
        let state = requests.entry(key.clone()).or_default();
        if state.pending.is_some() {
            if force || state.requested != Some(generation) {
                state.again = true;
            }
            return false;
        }
        if !force && !state.again && state.completed == Some(generation) {
            return false;
        }
        state.requested = Some(generation);
        state.again = false;
        true
    });
    if !start {
        return;
    }
    let token = CancelToken::new();
    let guard = CallGuard::new(token.clone());
    RUN_REQUESTS.with(|cell| {
        cell.borrow_mut().entry(key.clone()).or_default().pending = Some(guard);
    });
    let full = Method::RunList.qualified(&namespace);
    let params = serde_json::json!({});
    if let Some(rpc) = host.plugin_rpc(&namespace) {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let flag = token.flag();
        let full_bg = full.clone();
        let spawned = std::thread::Builder::new().name("agent-ui-runs".into()).spawn(move || {
            let result = rpc(&full_bg, params, &flag)
                .map_err(|e| ClientError::Rpc { code: e.code, message: e.message });
            let _ = tx.send(result);
        });
        cx.spawn(async move |cx| {
            let result = match spawned {
                Err(e) => Err(ClientError::Rpc {
                    code: -32603,
                    message: format!("cannot start plugin RPC thread: {e}"),
                }),
                Ok(_) => loop {
                    if token.is_cancelled() {
                        return;
                    }
                    match rx.try_recv() {
                        Ok(result) => break result,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            break Err(ClientError::Rpc {
                                code: -32603,
                                message: "plugin RPC thread exited".into(),
                            });
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                            cx.background_executor().timer(std::time::Duration::from_millis(10)).await;
                        }
                    }
                },
            };
            if !token.is_cancelled() {
                cx.update(|cx| finish_run_list(key, host, namespace, window, generation, result, cx));
            }
        })
        .detach();
    } else {
        cx.spawn(async move |cx| {
            if token.is_cancelled() {
                return;
            }
            let result = cx.update(|cx| {
                host.call_control(&full, params, cx)
                    .map_err(|e| ClientError::Rpc { code: e.code, message: e.message })
            });
            if !token.is_cancelled() {
                cx.update(|cx| finish_run_list(key, host, namespace, window, generation, result, cx));
            }
        })
        .detach();
    }
}

fn finish_run_list(
    key: String,
    host: Rc<dyn ExtensionHost>,
    namespace: String,
    window: AnyWindowHandle,
    generation: u64,
    result: Result<J, ClientError>,
    cx: &mut App,
) {
    let decoded = result.and_then(|value| decode_as::<RunList>(&namespace, Method::RunList, value));
    let current = with_live(&key, |live| {
        match decoded {
            Ok(list) => live.observe_runs(list.runs, None),
            Err(e) => live.run_error = Some(e.to_string()),
        }
        live.generation
    });
    let again = RUN_REQUESTS.with(|cell| {
        let mut requests = cell.borrow_mut();
        let state = requests.entry(key.clone()).or_default();
        state.pending = None;
        state.completed = Some(generation);
        state.again |= current != generation;
        state.again
    });
    let _ = window.update(cx, |_, window, _| window.refresh());
    if again {
        pump_run_list(key, host, namespace, window, current, false, cx);
    }
}

fn sync_run_rows(
    window: &mut Window,
    host: &Rc<dyn ExtensionHost>,
    namespace: &str,
    generation: u64,
    cx: &mut App,
) {
    let key = window_key(window.window_handle().window_id(), namespace);
    pump_run_list(key, Rc::clone(host), namespace.to_string(), window.window_handle(), generation, false, cx);
}

fn refresh_run_rows(window: AnyWindowHandle, host: &Rc<dyn ExtensionHost>, namespace: &str, cx: &mut App) {
    let key = window_key(window.window_id(), namespace);
    let generation = with_live(&key, |live| live.generation);
    pump_run_list(key, Rc::clone(host), namespace.to_string(), window, generation, true, cx);
}

fn decode_as<R: serde::de::DeserializeOwned>(
    namespace: &str,
    method: Method,
    value: J,
) -> Result<R, ClientError> {
    serde_json::from_value(value)
        .map_err(|e| ClientError::Decode { method: method.qualified(namespace), message: e.to_string() })
}

fn encode_params<P: serde::Serialize>(namespace: &str, method: Method, params: &P) -> Result<J, ClientError> {
    serde_json::to_value(params)
        .map_err(|e| ClientError::Decode { method: method.qualified(namespace), message: e.to_string() })
}

fn spawn_body_action(
    host: Rc<dyn ExtensionHost>,
    namespace: String,
    uid: String,
    action: weave_contracts::agent_ui::RunAction,
    cx: &mut App,
) {
    let full = Method::RunAction.qualified(&namespace);
    let Ok(params) =
        encode_params(&namespace, Method::RunAction, &RunActionParams { uid: uid.clone(), action })
    else {
        return;
    };
    if let Some(rpc) = host.plugin_rpc(&namespace) {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let flag = CancelToken::new().flag();
        let full_bg = full.clone();
        let spawned = std::thread::Builder::new().name("agent-ui-action".into()).spawn(move || {
            let res = rpc(&full_bg, params, &flag)
                .map_err(|e| ClientError::Rpc { code: e.code, message: e.message });
            let _ = tx.send(res);
        });
        cx.spawn(async move |cx| {
            let result = match spawned {
                Err(e) => Err(ClientError::Rpc {
                    code: -32603,
                    message: format!("cannot start plugin RPC thread: {e}"),
                }),
                Ok(_) => loop {
                    match rx.try_recv() {
                        Ok(res) => break res,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            break Err(ClientError::Rpc {
                                code: -32603,
                                message: "plugin RPC thread exited".into(),
                            });
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                            cx.background_executor().timer(std::time::Duration::from_millis(10)).await;
                        }
                    }
                },
            };
            if let Err(e) = result {
                cx.update(|cx| host.set_status(Some(format!("{uid}: {e}")), cx));
            }
        })
        .detach();
    } else {
        cx.spawn(async move |cx| {
            cx.update(|cx| {
                if let Err(e) = host.call_control(&full, params, cx) {
                    host.set_status(Some(format!("{uid}: {e}")), cx);
                }
            });
        })
        .detach();
    }
}

fn muted_line(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .flex_none()
        .px(px(6.0))
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
        .into_any_element()
}

fn header(title: impl Into<SharedString>, cx: &App) -> gpui_kit::gpui::Div {
    header_row(cx).child(title.into())
}

fn header_row(cx: &App) -> gpui_kit::gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.0))
        .px(px(6.0))
        .py(px(4.0))
        .text_sm()
        .text_color(cx.theme().muted_foreground)
}

/// A pane's column: as high as its panel, and it scrolls where what it holds
/// needs more. *name* is its surface's.
fn pane(name: &'static str) -> ScrollArea {
    let body = div().flex().flex_col().debug_selector(move || format!("agent-ui.{name}"));
    ScrollArea::with(SharedString::from(format!("agent-ui-{name}")), body).lane_on_overflow()
}

/// The agents a pane can show, and the live buffer a pick goes to.
#[derive(Clone, Debug, Default)]
struct AgentList {
    choice: AgentChoice,
    live_key: String,
}

impl AgentList {
    /// That a message being written stays with node *uid*.
    fn stays_with(&self, uid: &str) -> Option<String> {
        let row = &self.choice.rows[self.choice.index_of(uid)?];
        Some(format!("Stays with {} while you write.", row.name))
    }

    fn of(live: &Live, live_key: &str) -> Self {
        AgentList { choice: live.choice(), live_key: live_key.to_string() }
    }

    /// A pane's head: which agent it shows, *shown*, to change when there are
    /// several, and a pin that keeps it. *pane* names the elements.
    fn head(&self, pane: &str, shown: Option<&str>, cx: &App) -> gpui_kit::gpui::Div {
        let Some(shown) = shown else { return header("No agent in this graph yet", cx) };
        let rows = &self.choice.rows;
        let at = self.choice.index_of(shown);
        if rows.len() < 2 {
            return header(at.map_or_else(|| shown.to_string(), |ix| rows[ix].label.clone()), cx);
        }
        let uids: Vec<String> = rows.iter().map(|row| row.uid.clone()).collect();
        let (key, pin_key, pinned) = (self.live_key.clone(), self.live_key.clone(), self.choice.pinned);
        let combo = ComboBox::new(
            SharedString::from(format!("agent-ui-{pane}-agent")),
            rows.iter().map(|row| row.label.clone()),
        )
        .selected(at)
        .on_select(move |ix, window, _| {
            if let Some(uid) = uids.get(ix) {
                with_live(&key, |live| live.pick(uid));
                window.refresh();
            }
        });
        let k = cx.lace().font_scale;
        let pin = ToolButton::new(SharedString::from(format!("agent-ui-{pane}-pin")), "Pin")
            .icon(DockIcon::Pin.icon().size(px(14.0 * k)))
            .auto_raise()
            .checked(pinned)
            .on_click(move |window, _| {
                with_live(&pin_key, |live| live.set_pinned(!pinned));
                window.refresh();
            });
        let tip = if pinned {
            "Follow the agent selected on the canvas"
        } else {
            "Keep this agent, whatever is selected on the canvas"
        };
        let selector = format!("agent-ui.{pane}.agents");
        header_row(cx).child(div().flex_1().min_w_0().debug_selector(move || selector).child(combo)).child(
            div()
                .id(SharedString::from(format!("agent-ui-{pane}-pin-tip")))
                .flex_none()
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .child(pin),
        )
    }
}

// ---------------------------------------------------------------- transcript

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NewestReason {
    Settled,
    RetryAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditKind {
    Fork,
    Rewind,
    Switch,
}

/// The `transcript` dock: Lace's transcript over a [`TranscriptBinding`].
pub struct TranscriptPanel {
    host: Rc<dyn ExtensionHost>,
    namespace: String,
    view: Entity<TranscriptView>,
    agents: AgentList,
    binding: Option<TranscriptBinding>,
    row: Option<RunRow>,
    running: bool,
    tree: Option<SessionTree>,
    pending_tree: Option<CallGuard>,
    pending_newest: Option<CallGuard>,
    newest_reason: Option<NewestReason>,
    retry_action: Option<(EntryId, MessageAction)>,
    pending_edit: Option<CallGuard>,
    pending_page: Option<CallGuard>,
    prompt_mark: u64,
    live_key: String,
    /// The last page did not arrive.
    page_failed: bool,
    pending_chunks: BTreeMap<lace_widgets::agent::EntryId, CallGuard>,
    pending_pictures: BTreeMap<SharedString, CallGuard>,
    /// The window it is drawn in, for its file dialog.
    window: Option<AnyWindowHandle>,
    visible_range: Option<std::ops::Range<usize>>,
    error: Option<String>,
    _subscription: Subscription,
}

/// Expanded outputs further than this many rows from the one being read
/// give their fetched bytes back.
pub const RELEASE_DISTANCE: usize = 50;

impl TranscriptPanel {
    pub fn new(host: Rc<dyn ExtensionHost>, namespace: impl Into<String>, cx: &mut Context<Self>) -> Self {
        let view =
            cx.new(|cx| TranscriptView::new("agent-ui-transcript", cx).markdown(cfg!(feature = "markdown")));
        // The only path a chunk is fetched on: the view asks (expand, "Load
        // more"), the panel answers from the cache or one `blob.get`.
        let subscription = cx.subscribe(&view, |this, view, event: &TranscriptEvent, cx| match event {
            TranscriptEvent::FetchChunk(request) => this.fetch(view, request.clone(), cx),
            TranscriptEvent::FetchPicture(picture) => this.fetch_picture(picture.clone(), Vec::new(), cx),
            TranscriptEvent::OlderWanted => this.load_older(cx),
            TranscriptEvent::SavePicture { picture, bytes } => {
                this.save_picture(picture, Arc::clone(bytes), cx)
            }
            TranscriptEvent::Message { entry, action } => this.message_action(*entry, *action, cx),
            TranscriptEvent::BranchClicked(id) => this.branch_clicked(id.clone(), cx),
            _ => {}
        });
        TranscriptPanel {
            host,
            namespace: namespace.into(),
            view,
            agents: AgentList::default(),
            binding: None,
            row: None,
            running: false,
            tree: None,
            pending_tree: None,
            pending_newest: None,
            newest_reason: None,
            retry_action: None,
            pending_edit: None,
            pending_page: None,
            prompt_mark: 0,
            live_key: String::new(),
            page_failed: false,
            pending_chunks: BTreeMap::new(),
            pending_pictures: BTreeMap::new(),
            window: None,
            visible_range: None,
            error: None,
            _subscription: subscription,
        }
    }

    /// Record the viewport's visible display-row range so far-off blob chunks
    /// are evicted relative to what the user is actually looking at.
    pub fn set_visible_range(&mut self, range: std::ops::Range<usize>) {
        self.visible_range = Some(range);
    }

    pub fn view(&self) -> &Entity<TranscriptView> {
        &self.view
    }

    pub fn binding(&self) -> Option<&TranscriptBinding> {
        self.binding.as_ref()
    }

    pub fn row(&self) -> Option<&RunRow> {
        self.row.as_ref()
    }

    pub fn tree(&self) -> Option<&SessionTree> {
        self.tree.as_ref()
    }

    pub fn message(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn message_actions(&self) -> MessageActions {
        let abilities = self.row.as_ref().map(|row| row.abilities).unwrap_or_default();
        MessageActions {
            copy: true,
            reply: true,
            fork: abilities.fork && !self.running,
            rewind: abilities.rewind && !self.running,
        }
    }

    fn apply_actions(&mut self, cx: &mut Context<Self>) {
        let actions = self.message_actions();
        self.view.update(cx, |view, cx| view.set_actions(actions, cx));
    }

    /// Follow the shared row and clear an edit's notice when a new prompt was
    /// submitted in this window.
    pub fn sync_live(&mut self, live: &Live, live_key: &str, cx: &mut Context<Self>) {
        self.live_key = live_key.to_string();
        if self.prompt_mark != live.prompt_generation {
            self.prompt_mark = live.prompt_generation;
            self.error = None;
        }
        let uid = self.binding.as_ref().map(|binding| binding.uid.clone()).or_else(|| live.focus.clone());
        self.row = uid.as_ref().and_then(|uid| live.runs.get(uid)).cloned();
        self.apply_actions(cx);
    }

    /// Follow the node's running state, reconciling ids and times only on the
    /// change from running to settled.
    pub fn sync_running(&mut self, running: bool, cx: &mut Context<Self>) {
        if self.running == running {
            return;
        }
        if running {
            self.running = true;
            self.apply_actions(cx);
        } else {
            self.settled(cx);
        }
    }

    fn fetch(&mut self, view: Entity<TranscriptView>, request: ChunkRequest, cx: &mut Context<Self>) {
        let Some(binding) = self.binding.as_mut() else {
            view.update(cx, |v, cx| {
                let _ = v.cancel_chunk(request.entry, cx);
            });
            return;
        };
        let wanted = match binding.prepare_chunk(&self.namespace, &request) {
            Ok(Ok(bytes)) => {
                let mut supply_err = None;
                let visible = self.visible_range.clone();
                view.update(cx, |v, cx| {
                    if let Err(e) = v.supply_chunk(request.entry, request.offset, &bytes, cx) {
                        supply_err = Some(e.to_string());
                    }
                    let at = v.model().index_of(request.entry).unwrap_or(0);
                    let range = visible.unwrap_or(at..at + 1);
                    binding.release_far(range, RELEASE_DISTANCE, &mut ViewSink { view: v, cx });
                });
                if let Some(err) = supply_err {
                    self.error = Some(err);
                    cx.notify();
                }
                return;
            }
            Ok(Err(wanted)) => wanted,
            Err(e) => {
                view.update(cx, |v, cx| {
                    let _ = v.cancel_chunk(request.entry, cx);
                });
                self.error = Some(e.to_string());
                cx.notify();
                return;
            }
        };
        let Ok(params) = encode_params(&self.namespace, Method::BlobGet, &wanted) else {
            view.update(cx, |v, cx| {
                let _ = v.cancel_chunk(request.entry, cx);
            });
            return;
        };
        let entry = request.entry;
        let offset = request.offset;
        let uid = binding.uid.clone();
        let guard =
            spawn_rpc(&self.host, &self.namespace, Method::BlobGet, params, cx, move |this, res, cx| {
                this.pending_chunks.remove(&entry);
                if this.binding.as_ref().map(|b| b.uid.as_str()) != Some(uid.as_str()) {
                    return;
                }
                let decoded = res.and_then(|v| decode_blob_response(&this.namespace, &wanted, v));
                match decoded {
                    Ok(bytes) => {
                        let mut supply_err = None;
                        let visible = this.visible_range.clone();
                        if let Some(binding) = this.binding.as_mut() {
                            binding.record_chunk(wanted.hash, offset, bytes.clone());
                            view.update(cx, |v, cx| {
                                if let Err(e) = v.supply_chunk(entry, offset, &bytes, cx) {
                                    supply_err = Some(e.to_string());
                                }
                                let at = v.model().index_of(entry).unwrap_or(0);
                                let range = visible.unwrap_or(at..at + 1);
                                binding.release_far(range, RELEASE_DISTANCE, &mut ViewSink { view: v, cx });
                            });
                        }
                        if let Some(err) = supply_err {
                            this.error = Some(err);
                            cx.notify();
                        }
                    }
                    Err(e) => {
                        view.update(cx, |v, cx| {
                            let _ = v.cancel_chunk(entry, cx);
                        });
                        this.error = Some(e.to_string());
                        cx.notify();
                    }
                }
            });
        self.pending_chunks.insert(entry, guard);
    }

    /// Fetch the rest of *picture* after *got*, piece by piece, and show it.
    fn fetch_picture(&mut self, picture: Picture, mut got: Vec<u8>, cx: &mut Context<Self>) {
        let refuse = |this: &mut Self, why: String, cx: &mut Context<Self>| {
            this.view.update(cx, |v, cx| v.fail_picture(&picture.key, why, cx));
        };
        if picture.size > agent_ui::MAX_PICTURE_BYTES {
            return refuse(self, "This picture is too large to show.".into(), cx);
        }
        let Ok(hash) = BlobHash::parse(&picture.key) else {
            return refuse(self, "This picture has no valid address.".into(), cx);
        };
        let offset = got.len() as u64;
        let Some(wanted) = BlobGet::chunks(&hash, offset, picture.size).next() else {
            return self.view.update(cx, |v, cx| v.supply_picture(&picture.key, got, cx));
        };
        let Ok(params) = encode_params(&self.namespace, Method::BlobGet, &wanted) else { return };
        let key = picture.key.clone();
        let guard =
            spawn_rpc(&self.host, &self.namespace, Method::BlobGet, params, cx, move |this, res, cx| {
                this.pending_pictures.remove(&picture.key);
                match res.and_then(|v| decode_blob_response(&this.namespace, &wanted, v)) {
                    Ok(bytes) if !bytes.is_empty() => {
                        got.extend(bytes);
                        this.fetch_picture(picture, got, cx);
                    }
                    Ok(_) | Err(ClientError::Rpc { code: agent_ui::codes::UNKNOWN_BLOB, .. }) => {
                        let why = "This picture is no longer stored.";
                        this.view.update(cx, |v, cx| v.fail_picture(&picture.key, why, cx));
                    }
                    Err(e) => {
                        let why = format!("This picture could not be loaded: {e}");
                        this.view.update(cx, |v, cx| v.fail_picture(&picture.key, why, cx));
                    }
                }
            });
        self.pending_pictures.insert(key, guard);
    }

    /// Ask for a file, and write the picture there.
    fn save_picture(&mut self, picture: &Picture, bytes: Arc<Vec<u8>>, cx: &mut Context<Self>) {
        let Some(window) = self.window else { return };
        let name = files::save_name(picture);
        let ending = name.rsplit('.').next().unwrap_or("png").to_string();
        let options = FileDialogOptions::save("Save As").name(name).filter("pictures", [ending]);
        cx.spawn(async move |this, cx| {
            let Ok(chosen) = window.update(cx, |_, window, cx| pick_path(options, window, cx)) else {
                return;
            };
            let Some(path) = chosen.await else { return };
            let to = path.clone();
            let saved = cx.background_executor().spawn(async move { std::fs::write(&to, &*bytes) }).await;
            let _ = this.update(cx, |this, cx| {
                this.error = saved.err().map(|e| format!("Could not save {}: {e}", path.display()));
                cx.notify();
            });
        })
        .detach();
    }

    /// Follow *uid* (scheduling one `history.page` the first time) and
    /// apply its frames not yet shown.
    pub fn sync(&mut self, uid: &str, streams: &[(String, J)], cx: &mut Context<Self>) {
        self.sync_window(uid, 0, 0, streams, cx);
    }

    /// Follow *uid* using a bounded stream window (`epoch`, `base`, `streams`).
    pub fn sync_window(
        &mut self,
        uid: &str,
        epoch: u64,
        base: usize,
        streams: &[(String, J)],
        cx: &mut Context<Self>,
    ) {
        self.open(uid, cx);
        let Some(binding) = self.binding.as_mut() else { return };
        self.view.update(cx, |v, cx| {
            binding.apply_stream_window(epoch, base, streams, &mut ViewSink { view: v, cx });
        });
        self.apply_actions(cx);
    }

    /// Show agent *uid* from its stored history, unless it is shown already.
    fn open(&mut self, uid: &str, cx: &mut Context<Self>) -> bool {
        if self.binding.as_ref().is_some_and(|b| b.uid == uid) {
            return false;
        }
        self.pending_page = None;
        self.pending_tree = None;
        self.pending_newest = None;
        self.pending_edit = None;
        self.newest_reason = None;
        self.retry_action = None;
        self.page_failed = false;
        self.pending_chunks.clear();
        self.pending_pictures.clear();
        self.tree = None;
        self.row = None;
        self.running = false;
        self.view.update(cx, |v, cx| v.clear(cx));
        self.binding = Some(TranscriptBinding::new(uid));
        self.error = None;
        self.load_older(cx);
        self.read_tree(cx);
        true
    }

    /// Show agent *uid*, which is not running. Its history holds what its last
    /// run said, so that run's *total* frames are not shown a second time;
    /// after a fork they would not even belong to the conversation.
    pub fn open_settled(&mut self, uid: &str, epoch: u64, total: usize, cx: &mut Context<Self>) {
        if self.open(uid, cx)
            && let Some(binding) = self.binding.as_mut()
        {
            binding.skip_stream(epoch, total);
        }
    }

    /// The followed node stopped running: finish its open message, then take
    /// final ids and times from the newest page. Repeated syncs do nothing.
    pub fn settled(&mut self, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.running, false) {
            return;
        }
        self.apply_actions(cx);
        if let Some(binding) = self.binding.as_mut() {
            self.view.update(cx, |v, cx| binding.finish_run(&mut ViewSink { view: v, cx }));
        }
        self.read_newest(NewestReason::Settled, cx);
        self.read_tree(cx);
    }

    /// Page in the next older entries asynchronously: the first page, then
    /// one whenever the view comes near its first entry.
    pub fn load_older(&mut self, cx: &mut Context<Self>) {
        let Some(binding) = self.binding.as_ref() else { return };
        let Some(params) = binding.older_params() else { return };
        let uid = binding.uid.clone();
        let Ok(json_params) = encode_params(&self.namespace, Method::HistoryPage, &params) else { return };
        let guard = spawn_rpc(
            &self.host,
            &self.namespace,
            Method::HistoryPage,
            json_params,
            cx,
            move |this, res, cx| {
                let had_error = this.page_failed;
                this.pending_page = None;
                this.page_failed = false;
                if this.binding.as_ref().map(|b| b.uid.as_str()) != Some(uid.as_str()) {
                    return;
                }
                match res.and_then(|v| decode_history_page(&this.namespace, v)) {
                    Ok(page) => {
                        if let Some(binding) = this.binding.as_mut() {
                            this.view.update(cx, |v, cx| {
                                binding.apply_page(&page, &mut ViewSink { view: v, cx });
                                v.set_older(matches!(binding.scrollback(), Scrollback::More(_)), cx);
                            });
                        }
                        if had_error {
                            this.error = None;
                        }
                        this.update_branches(cx);
                    }
                    // An agent that never ran has nothing to read yet; a plugin
                    // that started again may not know one that did.
                    Err(ClientError::Rpc { code, .. }) if code == agent_ui::codes::NOT_FOUND => {
                        if let Some(binding) = this.binding.as_mut().filter(|_| !this.running) {
                            binding.replay_stream();
                        }
                        if had_error {
                            this.error = None;
                        }
                    }
                    Err(e) => {
                        this.page_failed = true;
                        this.error = Some(e.to_string());
                    }
                }
                cx.notify();
            },
        );
        self.pending_page = Some(guard);
    }
}

impl TranscriptPanel {
    /// Read the conversation tree for the shown agent. Unknown methods and
    /// missing agents simply have no branch lines.
    fn read_tree(&mut self, cx: &mut Context<Self>) {
        if self.pending_tree.is_some() {
            return;
        }
        let Some(uid) = self.binding.as_ref().map(|binding| binding.uid.clone()) else { return };
        let Ok(json_params) =
            encode_params(&self.namespace, Method::SessionTree, &SessionTreeParams { uid: uid.clone() })
        else {
            return;
        };
        let guard = spawn_rpc(
            &self.host,
            &self.namespace,
            Method::SessionTree,
            json_params,
            cx,
            move |this, res, cx| {
                this.pending_tree = None;
                if this.binding.as_ref().map(|binding| binding.uid.as_str()) != Some(uid.as_str()) {
                    return;
                }
                match res.and_then(|v| decode_as::<SessionTree>(&this.namespace, Method::SessionTree, v)) {
                    Ok(tree) => this.tree = Some(tree),
                    Err(ClientError::Rpc {
                        code: agent_ui::codes::NOT_FOUND | agent_ui::codes::REFUSED | -32601,
                        ..
                    }) => {
                        this.tree = None;
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                this.update_branches(cx);
                cx.notify();
            },
        );
        self.pending_tree = Some(guard);
    }

    fn branch_lines(&self) -> Vec<BranchLine> {
        let Some(tree) = &self.tree else { return Vec::new() };
        if tree.branches.len() < 2 {
            return Vec::new();
        }
        tree.branches
            .iter()
            .map(|branch| {
                let current = branch.id == tree.current;
                let shared = if current {
                    None
                } else {
                    branch
                        .shared
                        .as_ref()
                        .and_then(|wire| self.binding.as_ref().and_then(|binding| binding.entry_for(wire)))
                };
                BranchLine {
                    id: SharedString::from(branch.id.clone()),
                    label: SharedString::from(if branch.label.is_empty() {
                        branch.id.clone()
                    } else {
                        branch.label.clone()
                    }),
                    current,
                    shared,
                }
            })
            .collect()
    }

    /// Recompute the lines after a tree or a page arrives: a shared entry
    /// older than the loaded pages stays `None` until its page is shown.
    fn update_branches(&mut self, cx: &mut Context<Self>) {
        let lines = self.branch_lines();
        self.view.update(cx, |view, cx| view.set_branches(lines, cx));
    }

    /// Read the newest page after a run, or before retrying an action whose
    /// live row did not have a stored wire id yet.
    fn read_newest(&mut self, reason: NewestReason, cx: &mut Context<Self>) {
        if self.pending_newest.is_some() {
            self.newest_reason = Some(reason);
            return;
        }
        let Some(binding) = self.binding.as_ref() else { return };
        let uid = binding.uid.clone();
        let epoch = binding.stream_epoch();
        let params = HistoryPageParams { uid: uid.clone(), session: None, before: None, limit: None };
        let Ok(json_params) = encode_params(&self.namespace, Method::HistoryPage, &params) else { return };
        self.newest_reason = Some(reason);
        let guard = spawn_rpc(
            &self.host,
            &self.namespace,
            Method::HistoryPage,
            json_params,
            cx,
            move |this, res, cx| {
                this.pending_newest = None;
                let reason = this.newest_reason.take().unwrap_or(NewestReason::Settled);
                let current = this
                    .binding
                    .as_ref()
                    .is_some_and(|binding| binding.uid == uid && binding.stream_epoch() == epoch);
                if !current || (this.running && reason == NewestReason::Settled) {
                    return;
                }
                match res.and_then(|v| decode_history_page(&this.namespace, v)) {
                    Ok(page) => {
                        this.apply_newest(page, cx);
                        this.update_branches(cx);
                        if reason == NewestReason::RetryAction
                            && let Some((entry, action)) = this.retry_action.take()
                        {
                            this.message_action_inner(entry, action, false, cx);
                        }
                    }
                    Err(e) => {
                        this.retry_action = None;
                        this.error = Some(e.to_string());
                    }
                }
                cx.notify();
            },
        );
        self.pending_newest = Some(guard);
    }

    /// Apply a newest page in place when its end matches the live rows, or
    /// replace the shown conversation when it does not. In both cases the
    /// binding keeps its applied stream position.
    fn apply_newest(&mut self, page: weave_contracts::agent_ui::HistoryPage, cx: &mut Context<Self>) {
        let Some(binding) = self.binding.as_mut() else { return };
        let mut matched = false;
        self.view.update(cx, |view, cx| {
            matched = binding.reconcile_finished(&page, &mut ViewSink { view, cx });
            view.set_older(matches!(binding.scrollback(), Scrollback::More(_)), cx);
        });
        if matched {
            return;
        }
        self.pending_page = None;
        binding.clear_history();
        self.view.update(cx, |view, cx| {
            view.clear(cx);
            binding.apply_page(&page, &mut ViewSink { view, cx });
            view.set_older(matches!(binding.scrollback(), Scrollback::More(_)), cx);
        });
    }
}

impl TranscriptPanel {
    /// A Lace message button. Copy is already done by Lace itself; the other
    /// actions need the stored wire id of the message itself.
    pub fn message_action(&mut self, entry: EntryId, action: MessageAction, cx: &mut Context<Self>) {
        self.message_action_inner(entry, action, true, cx);
    }

    fn message_action_inner(
        &mut self,
        entry: EntryId,
        action: MessageAction,
        read_if_missing: bool,
        cx: &mut Context<Self>,
    ) {
        match action {
            MessageAction::Copy => return,
            MessageAction::Reply => return self.reply(entry, cx),
            MessageAction::Fork | MessageAction::Rewind => {}
        }
        let wire =
            self.binding.as_ref().and_then(|binding| binding.wire_for_message(entry)).map(str::to_string);
        let Some(wire) = wire else {
            if read_if_missing {
                self.retry_action = Some((entry, action));
                self.read_newest(NewestReason::RetryAction, cx);
            } else {
                self.error = Some("The conversation was read again. Please try once more.".into());
                cx.notify();
            }
            return;
        };
        if action == MessageAction::Fork {
            self.start_edit(SessionOp::Fork { entry: wire }, EditKind::Fork, cx);
        } else {
            self.start_edit(SessionOp::Rewind { entry: wire }, EditKind::Rewind, cx);
        }
    }

    /// Quote the message on row *entry* in the Prompt.
    fn reply(&mut self, entry: EntryId, cx: &mut Context<Self>) {
        let Some(uid) = self.binding.as_ref().map(|binding| binding.uid.clone()) else { return };
        let text = self.view.read(cx).model().entry(entry).and_then(|found| match &found.kind {
            lace_widgets::agent::EntryKind::Message { text, .. } => Some(text.clone()),
            _ => None,
        });
        if let Some(text) = text {
            self.reply_in_prompt(&uid, text, cx);
        }
    }

    /// The Prompt of the same window and namespace, created if it has not
    /// been drawn yet, so a reply or an edit's draft is not lost.
    fn prompt_composer(&mut self, cx: &mut Context<Self>) -> Option<Entity<ComposerPanel>> {
        let window = self.window?;
        let key = window_key(window.window_id(), &crate::surfaces::dock_id(&self.namespace, "composer"));
        if let Some(panel) = COMPOSERS.with(|cell| cell.borrow().get(&key).cloned()) {
            return Some(panel);
        }
        let host = Rc::clone(&self.host);
        let namespace = self.namespace.clone();
        window
            .update(cx, move |_, window, cx| {
                cached(&COMPOSERS, &key, || cx.new(|cx| ComposerPanel::new(host, namespace, window, cx)))
            })
            .ok()
    }

    fn reply_in_prompt(&mut self, uid: &str, text: String, cx: &mut Context<Self>) {
        let Some(window) = self.window else {
            self.error = Some("Prompt is not available.".into());
            return;
        };
        // Lace emits the action while its window is borrowed. Defer the Prompt
        // write until that update is over, just as a failed submission does.
        let weak = cx.weak_entity();
        let uid = uid.to_string();
        let quote = state::reply_quote(&text);
        let key = window_key(window.window_id(), &crate::surfaces::dock_id(&self.namespace, "composer"));
        let host = Rc::clone(&self.host);
        let namespace = self.namespace.clone();
        cx.defer(move |cx| {
            let result = window.update(cx, move |_, window, cx| {
                let composer =
                    cached(&COMPOSERS, &key, || cx.new(|cx| ComposerPanel::new(host, namespace, window, cx)));
                composer.update(cx, |panel, cx| panel.reply_to(&uid, quote, window, cx))
            });
            let _ = weak.update(cx, |this, cx| {
                this.error = match result {
                    Ok(Ok(())) => None,
                    Ok(Err(why)) => Some(why),
                    Err(_) => Some("Prompt is not available.".into()),
                };
                cx.notify();
            });
        });
    }

    fn put_draft(&mut self, uid: &str, draft: String, cx: &mut Context<Self>) -> Result<(), String> {
        let window = self.window.ok_or_else(|| "Prompt is not available.".to_string())?;
        let composer = self.prompt_composer(cx).ok_or_else(|| "Prompt is not available.".to_string())?;
        let uid = uid.to_string();
        match window.update(cx, |_, window, cx| {
            composer.update(cx, |panel, cx| panel.restore_draft(&uid, draft, window, cx))
        }) {
            Ok(result) => result,
            Err(_) => Err("Prompt is not available.".into()),
        }
    }

    /// Send one conversation edit. The shown rows stay untouched unless the
    /// plugin answers with the new tree.
    fn start_edit(&mut self, edit: SessionOp, kind: EditKind, cx: &mut Context<Self>) {
        // One at a time: a double click must not fork twice.
        if self.pending_edit.is_some() {
            return;
        }
        let Some(uid) = self.binding.as_ref().map(|binding| binding.uid.clone()) else { return };
        self.error = None;
        self.retry_action = None;
        let params = SessionEdit { uid: uid.clone(), edit };
        let Ok(json_params) = encode_params(&self.namespace, Method::SessionEdit, &params) else { return };
        let guard = spawn_rpc(
            &self.host,
            &self.namespace,
            Method::SessionEdit,
            json_params,
            cx,
            move |this, res, cx| {
                this.pending_edit = None;
                if this.binding.as_ref().map(|binding| binding.uid.as_str()) != Some(uid.as_str()) {
                    return;
                }
                match res.and_then(|v| decode_as::<SessionEdited>(&this.namespace, Method::SessionEdit, v)) {
                    Ok(edited) => {
                        if let Some(window) = this.window {
                            refresh_run_rows(window, &this.host, &this.namespace, cx);
                        }
                        this.after_edit(edited, kind, cx);
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            },
        );
        self.pending_edit = Some(guard);
    }

    /// Clear and read the new current session, restore its branches and put
    /// the cut user message back into an empty Prompt.
    fn after_edit(&mut self, edited: SessionEdited, kind: EditKind, cx: &mut Context<Self>) {
        let SessionEdited { tree, draft } = edited;
        let Some(uid) = self.binding.as_ref().map(|binding| binding.uid.clone()) else { return };
        self.pending_page = None;
        self.pending_newest = None;
        self.pending_tree = None;
        self.page_failed = false;
        self.newest_reason = None;
        self.retry_action = None;
        if let Some(binding) = self.binding.as_mut() {
            binding.clear_history();
            binding.session = Some(tree.current.clone());
        }
        self.view.update(cx, |view, cx| view.clear(cx));
        self.tree = Some(tree);
        self.update_branches(cx);
        let as_text = self.row.as_ref().is_some_and(|row| row.abilities.as_text);
        let mut notes = Vec::new();
        if kind == EditKind::Rewind {
            notes.push("The agent forgot what came after. Files it changed stay as they are.".to_string());
        }
        if as_text && kind != EditKind::Switch {
            notes.push("It starts a new session and gets the conversation so far as text.".to_string());
        }
        if let Some(draft) = draft
            && let Err(why) = self.put_draft(&uid, draft, cx)
        {
            notes.push(why);
        }
        self.error = (!notes.is_empty()).then(|| notes.join(" "));
        self.load_older(cx);
        self.read_tree(cx);
        cx.notify();
    }

    pub fn branch_clicked(&mut self, id: SharedString, cx: &mut Context<Self>) {
        if self.tree.as_ref().is_some_and(|tree| tree.current == id) {
            return;
        }
        if self.running {
            self.error = Some("Stop the agent to change to another fork.".into());
            cx.notify();
            return;
        }
        self.start_edit(SessionOp::Switch { session: id.to_string() }, EditKind::Switch, cx);
    }
}

impl Render for TranscriptPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.window = Some(window.window_handle());
        let weak = cx.weak_entity();
        let mut head = self.agents.head("transcript", self.binding.as_ref().map(|b| b.uid.as_str()), cx);
        // Pages load by themselves; one that did not arrive is asked for again.
        if self.page_failed {
            let again = PushButton::new("agent-ui-load-again", "Try again").on_click(move |_, cx| {
                let _ = weak.update(cx, |p, cx| p.load_older(cx));
            });
            head = head.child(div().debug_selector(|| "agent-ui-load-again".into()).child(again));
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .debug_selector(|| "agent-ui.transcript".into())
            .child(head)
            .children(self.error.clone().map(|e| muted_line(e, cx)))
            .child(div().flex_1().min_h_0().child(self.view.clone()))
    }
}

// ---------------------------------------------------------------- composer

/// How often a prompt is sent to an agent the plugin has not met yet.
const INTRODUCE_TRIES: u32 = 40;

type OptionsKey = (String, AgentSettings);

/// The `composer` dock: Lace's prompt composer on `prompt.submit` /
/// `prompt.cancel`, for the focused agent node.
pub struct ComposerPanel {
    host: Rc<dyn ExtensionHost>,
    namespace: String,
    uid: Option<String>,
    agents: AgentList,
    composer: Entity<PromptComposer>,
    chips: Chips,
    /// The prompt on its way, given back if it does not arrive.
    sending: Option<Submission>,
    pending_upload: Option<CallGuard>,
    /// The window it is drawn in, for its file dialog.
    window: Option<AnyWindowHandle>,
    /// It keeps its agent for what is written, while the focus is another.
    held: bool,
    running: bool,
    /// A soft stop was sent this run; the next cancel forces.
    cancelled: bool,
    pending_submit: Option<CallGuard>,
    pending_trigger: Option<CallGuard>,
    pending_cancel: Option<CallGuard>,
    /// The shared run row and the options it and `agent.options` know.
    row: Option<RunRow>,
    options: Vec<AgentOption>,
    options_key: Option<OptionsKey>,
    options_asked: BTreeSet<OptionsKey>,
    options_pending: BTreeMap<OptionsKey, CallGuard>,
    options_answers: BTreeMap<OptionsKey, Vec<AgentOption>>,
    pending_option: Option<CallGuard>,
    live_key: String,
    status: Option<String>,
    _subscription: Subscription,
}

impl ComposerPanel {
    pub fn new(
        host: Rc<dyn ExtensionHost>,
        namespace: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| {
            PromptComposer::new("agent-ui-composer", window, cx)
                .modes(SUBMIT_MODES.iter().map(|m| submit_mode_label(*m)))
                .accept_files(true)
                .fill()
        });
        let subscription = cx.subscribe(&composer, |this, _, event: &ComposerEvent, cx| match event {
            ComposerEvent::Submit(submission) => this.submit(submission, cx),
            ComposerEvent::Cancel => this.cancel(cx),
            ComposerEvent::AttachRequested => this.choose_file(cx),
            ComposerEvent::FilesOffered(paths) => this.attach_files(paths.clone(), cx),
            ComposerEvent::PicturePasted(image) => {
                let image = Arc::clone(image);
                this.attach_read(move || vec![Offer::pasted(&image)], cx);
            }
            ComposerEvent::AttachmentRemoved(chip) => this.chips.remove(&chip.id),
            ComposerEvent::ModeChanged(_) => {}
        });
        ComposerPanel {
            host,
            namespace: namespace.into(),
            uid: None,
            agents: AgentList::default(),
            composer,
            chips: Chips::default(),
            sending: None,
            pending_upload: None,
            window: Some(window.window_handle()),
            held: false,
            running: false,
            cancelled: false,
            pending_submit: None,
            pending_trigger: None,
            pending_cancel: None,
            row: None,
            options: Vec::new(),
            options_key: None,
            options_asked: BTreeSet::new(),
            options_pending: BTreeMap::new(),
            options_answers: BTreeMap::new(),
            pending_option: None,
            live_key: String::new(),
            status: None,
            _subscription: subscription,
        }
    }

    pub fn composer(&self) -> &Entity<PromptComposer> {
        &self.composer
    }

    /// The agent node it sends to.
    pub fn uid(&self) -> Option<&str> {
        self.uid.as_deref()
    }

    pub fn running(&self) -> bool {
        self.running
    }

    /// The last submit or cancel's outcome, as shown under the composer.
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    pub fn row(&self) -> Option<&RunRow> {
        self.row.as_ref()
    }

    pub fn options(&self) -> &[AgentOption] {
        &self.options
    }

    pub fn options_loading(&self) -> bool {
        self.options_key.as_ref().is_some_and(|key| self.options_pending.contains_key(key))
    }

    /// Follow *uid* and its running state.
    ///
    /// Lace's composer refuses to submit while it is marked running, and the
    /// contract's Queue / Steer / Interrupt modes are exactly what is sent
    /// mid-run, so the composer stays submittable and the stop (with its
    /// force escalation) is the panel's own button while the node runs.
    pub fn sync(&mut self, uid: Option<&str>, running: bool, cx: &mut Context<Self>) {
        if self.uid.as_deref() != uid {
            self.uid = uid.map(str::to_string);
            cx.notify();
        }
        if self.running != running {
            self.running = running;
            if !running {
                self.cancelled = false;
            }
            cx.notify();
        }
    }

    /// Follow the live buffer's focus. While something is written here the
    /// message stays with its agent: only a pick in a list moves it.
    fn follow(&mut self, live: &Live, live_key: &str, cx: &mut Context<Self>) {
        let agents = AgentList::of(live, live_key);
        let picked = agents.choice.picks != self.agents.choice.picks;
        let composer = self.composer.read(cx);
        let written = !composer.text(cx).trim().is_empty() || !composer.model().attachments().is_empty();
        // Files still on their way go where they were sent.
        let writing = self.pending_upload.is_some() || (!picked && written);
        let kept = self.uid.clone().filter(|uid| writing && live.nodes.contains_key(uid));
        self.agents = agents;
        self.live_key = live_key.to_string();
        let uid = kept.or_else(|| live.focus.clone());
        let running = uid
            .as_ref()
            .and_then(|uid| live.nodes.get(uid))
            .is_some_and(|node| state::is_running(&node.state));
        self.held = uid != live.focus;
        self.row = uid.as_ref().and_then(|uid| live.runs.get(uid)).cloned();
        self.options_key =
            uid.as_ref().map(|uid| (uid.clone(), live.agent_settings.get(uid).cloned().unwrap_or_default()));
        let asked = self.options_key.as_ref().and_then(|key| self.options_answers.get(key)).cloned();
        self.options = state::merged_options(self.row.as_ref(), asked.as_deref());
        if let Some(key) = self.options_key.clone() {
            self.ask_options(key, cx);
        }
        self.sync(uid.as_deref(), running, cx);
    }

    /// Ask a node that has no row options yet, once for this agent and these
    /// settings. Answers stay under their own key, so a slow answer for one
    /// agent can never fill another agent's Prompt.
    fn ask_options(&mut self, key: OptionsKey, cx: &mut Context<Self>) {
        if self.row.as_ref().is_some_and(|row| !row.options.is_empty()) || self.options_asked.contains(&key) {
            return;
        }
        let (uid, settings) = key.clone();
        let params = AgentOptionsParams {
            uid,
            kind: (!settings.kind.is_empty()).then_some(settings.kind.clone()),
            settings: settings.settings.clone(),
        };
        let Ok(json_params) = encode_params(&self.namespace, Method::AgentOptions, &params) else {
            return;
        };
        self.options_asked.insert(key.clone());
        let answer_key = key.clone();
        let guard = spawn_rpc(
            &self.host,
            &self.namespace,
            Method::AgentOptions,
            json_params,
            cx,
            move |this, res, cx| {
                this.options_pending.remove(&answer_key);
                match res.and_then(|v| decode_as::<AgentOptions>(&this.namespace, Method::AgentOptions, v)) {
                    Ok(answer) => {
                        this.options_answers.insert(answer_key.clone(), answer.options);
                    }
                    Err(e) => {
                        let silent = matches!(
                            e,
                            ClientError::Rpc {
                                code: agent_ui::codes::REFUSED | agent_ui::codes::NOT_FOUND | -32601,
                                ..
                            }
                        );
                        if !silent && this.options_key.as_ref() == Some(&answer_key) {
                            this.status = Some(e.to_string());
                        }
                    }
                }
                if this.options_key.as_ref() == Some(&answer_key) {
                    let asked = this.options_answers.get(&answer_key).cloned();
                    this.options = state::merged_options(this.row.as_ref(), asked.as_deref());
                    cx.notify();
                }
            },
        );
        self.options_pending.insert(key, guard);
    }

    /// Pick an option value. Success updates this panel and asks for the
    /// shared row; an error leaves the old value and changes only the status.
    pub fn set_option(&mut self, option: &str, value: &str, cx: &mut Context<Self>) {
        let Some(uid) = self.uid.clone() else { return };
        let option = option.to_string();
        let value = value.to_string();
        let key = self.options_key.clone();
        let action = RunAction::SetOption { option: option.clone(), value: value.clone() };
        let Ok(json_params) =
            encode_params(&self.namespace, Method::RunAction, &RunActionParams { uid: uid.clone(), action })
        else {
            return;
        };
        let guard = spawn_rpc(
            &self.host,
            &self.namespace,
            Method::RunAction,
            json_params,
            cx,
            move |this, res, cx| {
                this.pending_option = None;
                match res {
                    Ok(_) => {
                        if this.uid.as_deref() == Some(uid.as_str())
                            && let Some(key) = key.as_ref()
                            && this.options_key.as_ref() == Some(key)
                        {
                            this.option_picked(key, &option, value, cx);
                        }
                        if let Some(window) = this.window {
                            refresh_run_rows(window, &this.host, &this.namespace, cx);
                        }
                    }
                    Err(e) => {
                        if this.uid.as_deref() == Some(uid.as_str()) {
                            this.status = Some(e.to_string());
                            cx.notify();
                        }
                    }
                }
            },
        );
        self.pending_option = Some(guard);
    }

    /// Record a successful pick locally too, including the empty value that
    /// means "Not set", so an older `agent.options` answer cannot put
    /// the previous choice back while `run.list` is on its way.
    fn option_picked(&mut self, key: &OptionsKey, option: &str, value: String, cx: &mut Context<Self>) {
        if let Some(current) =
            self.row.as_mut().and_then(|row| row.options.iter_mut().find(|current| current.id == option))
        {
            current.value = value.clone();
        }
        if let Some(current) = self
            .options_answers
            .get_mut(key)
            .and_then(|options| options.iter_mut().find(|current| current.id == option))
        {
            current.value = value;
        }
        let asked = self.options_answers.get(key).cloned();
        self.options = state::merged_options(self.row.as_ref(), asked.as_deref());
        self.status = None;
        cx.notify();
    }

    fn write_text(&mut self, uid: &str, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.uid = Some(uid.to_string());
        self.held = false;
        self.composer.update(cx, |composer, cx| composer.set_text(text, window, cx));
        cx.notify();
    }

    /// Put a Markdown quote before the current prompt and focus the text box.
    pub fn reply_to(
        &mut self,
        uid: &str,
        quote: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (current, written) = {
            let composer = self.composer.read(cx);
            let current = composer.text(cx);
            let written = !current.is_empty() || !composer.model().attachments().is_empty();
            (current, written)
        };
        if written && self.uid.as_deref() != Some(uid) {
            return Err(
                "Something for another agent is written in Prompt; the reply was not put there.".into()
            );
        }
        self.write_text(uid, format!("{quote}{current}"), window, cx);
        let focus = self.composer.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        Ok(())
    }

    /// Put an edit's draft back only while the text box is empty.
    pub fn restore_draft(
        &mut self,
        uid: &str,
        draft: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if !self.composer.read(cx).text(cx).is_empty() {
            return Err("The message's text was not put back, as something is written in Prompt".into());
        }
        self.write_text(uid, draft, window, cx);
        Ok(())
    }

    fn submit(&mut self, submission: &Submission, cx: &mut Context<Self>) {
        let Some(uid) = self.uid.clone() else {
            self.status = Some("No agent node to send to.".into());
            cx.notify();
            return;
        };
        if !self.live_key.is_empty() {
            with_live(&self.live_key, |live| live.note_prompt());
        }
        self.sending = Some(submission.clone());
        self.upload(self.chips.upload(&uid, submission), cx);
    }

    /// Send the files that do not go along with the prompt, piece by piece,
    /// then the prompt itself.
    fn upload(&mut self, mut upload: Upload, cx: &mut Context<Self>) {
        let Some((name, piece)) = upload.next_piece() else {
            let params = upload.prompt();
            let Ok(json_params) = encode_params(&self.namespace, Method::PromptSubmit, &params) else {
                return;
            };
            return self.send(params.uid, json_params, INTRODUCE_TRIES, cx);
        };
        let Ok(json_params) = encode_params(&self.namespace, Method::BlobPut, &piece) else { return };
        self.status = Some(format!("Sending {name}…"));
        cx.notify();
        let guard =
            spawn_rpc(&self.host, &self.namespace, Method::BlobPut, json_params, cx, move |this, res, cx| {
                this.pending_upload = None;
                let stored = res.and_then(|v| decode_as::<BlobStored>(&this.namespace, Method::BlobPut, v));
                match files::taken(stored).and_then(|stored| upload.arrived(stored)) {
                    Ok(()) => this.upload(upload, cx),
                    Err(why) => this.not_sent(why, cx),
                }
            });
        self.pending_upload = Some(guard);
    }

    /// The prompt did not go out: say why, and give it back unless something
    /// new is written already.
    fn not_sent(&mut self, why: String, cx: &mut Context<Self>) {
        self.status = Some(why);
        cx.notify();
        let (Some(submission), Some(window)) = (self.sending.take(), self.window) else { return };
        let composer = self.composer.clone();
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                composer.update(cx, |c, cx| {
                    if c.text(cx).trim().is_empty() {
                        c.restore(submission, window, cx);
                    }
                });
            });
        });
    }

    /// The prompt went out: its files are no longer needed.
    fn sent(&mut self) {
        for chip in self.sending.take().into_iter().flat_map(|s| s.attachments) {
            self.chips.remove(&chip.id);
        }
    }

    fn choose_file(&mut self, cx: &mut Context<Self>) {
        let Some(window) = self.window else { return };
        let options = FileDialogOptions::open("Attach").accept("Attach");
        cx.spawn(async move |this, cx| {
            let Ok(chosen) = window.update(cx, |_, window, cx| pick_path(options, window, cx)) else {
                return;
            };
            let Some(path) = chosen.await else { return };
            let _ = this.update(cx, |this, cx| this.attach_files(vec![path], cx));
        })
        .detach();
    }

    /// Attach the files at *paths*.
    pub fn attach_files(&mut self, mut paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        paths.truncate(files::MAX_FILES + 1);
        self.attach_read(move || paths.iter().map(|path| Offer::read(path)).collect(), cx);
    }

    /// Attach what *read* gives, read beside the window's work.
    fn attach_read(
        &mut self,
        read: impl FnOnce() -> Vec<Result<Offer, String>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let read = cx.background_executor().spawn(async move { read() });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |this, cx| {
                let held = this.composer.read(cx).model().attachments().len();
                let (chips, why) = this.chips.take(read, held);
                this.status = why;
                this.composer
                    .update(cx, |c, cx| chips.into_iter().for_each(|chip| c.add_attachment(chip, cx)));
                cx.notify();
            });
        })
        .detach();
    }

    /// Send a prompt to node *uid*. A plugin only knows the nodes that have
    /// called it, so the first message to an agent that never ran is not
    /// found: run the node once to introduce it, then send again, at most
    /// *tries* times.
    fn send(&mut self, uid: String, json_params: J, tries: u32, cx: &mut Context<Self>) {
        let again = json_params.clone();
        let guard = spawn_rpc(
            &self.host,
            &self.namespace,
            Method::PromptSubmit,
            json_params,
            cx,
            move |this, res, cx| {
                this.pending_submit = None;
                let decoded =
                    res.and_then(|v| decode_as::<Submitted>(&this.namespace, Method::PromptSubmit, v));
                match decoded {
                    Ok(done) => {
                        this.sent();
                        this.status = Some(sent_line(&done).into());
                        if done == Submitted::default() {
                            this.start(uid, cx);
                        }
                    }
                    Err(ClientError::Rpc { code: agent_ui::codes::NOT_FOUND, .. }) if tries > 0 => {
                        this.status = Some("Starting the agent…".into());
                        this.introduce(uid, again, tries, cx);
                    }
                    Err(e) => this.not_sent(e.to_string(), cx),
                }
                cx.notify();
            },
        );
        self.pending_submit = Some(guard);
    }

    /// Ask the host to run node *uid*: the plugin has the prompt and no run
    /// that takes it (Silk H1).
    fn start(&mut self, uid: String, cx: &mut Context<Self>) {
        let params = serde_json::json!({ "run": [uid] });
        let guard = spawn_control_raw(&self.host, None, "graph.start".into(), params, cx, |this, res, cx| {
            this.pending_trigger = None;
            if let Err(e) = res {
                this.status = Some(e.to_string());
                cx.notify();
            }
        });
        self.pending_trigger = Some(guard);
    }

    /// Run node *uid* (the first time only), then send its prompt again.
    fn introduce(&mut self, uid: String, json_params: J, tries: u32, cx: &mut Context<Self>) {
        if tries < INTRODUCE_TRIES {
            let wait = cx.background_executor().timer(std::time::Duration::from_millis(150));
            cx.spawn(async move |weak, cx| {
                wait.await;
                let _ = weak.update(cx, |this, cx| {
                    if this.uid.as_deref() == Some(uid.as_str()) {
                        this.send(uid, json_params, tries - 1, cx);
                    }
                });
            })
            .detach();
            return;
        }
        let params = serde_json::json!({ "run": [uid] });
        let guard =
            spawn_control_raw(&self.host, None, "graph.start".into(), params, cx, move |this, res, cx| {
                this.pending_trigger = None;
                match res {
                    Ok(_) => this.send(uid, json_params, tries - 1, cx),
                    Err(e) => this.not_sent(e.to_string(), cx),
                }
            });
        self.pending_trigger = Some(guard);
    }

    /// Stop the node's run: a soft stop first, a force stop the second time.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        let Some(uid) = self.uid.clone() else { return };
        let force = self.cancelled;
        let Ok(json_params) =
            encode_params(&self.namespace, Method::PromptCancel, &PromptCancel { uid, force })
        else {
            return;
        };
        let guard = spawn_rpc(
            &self.host,
            &self.namespace,
            Method::PromptCancel,
            json_params,
            cx,
            move |this, res, cx| {
                this.pending_cancel = None;
                this.cancelled |= res.is_ok();
                this.status = Some(stop_line(res, force));
                cx.notify();
            },
        );
        self.pending_cancel = Some(guard);
    }
}

/// Where a prompt went, in words.
fn sent_line(done: &Submitted) -> &'static str {
    match (&done.run, &done.queued) {
        (Some(_), Some(_)) => "Sent to the running agent.",
        (None, Some(_)) => "Queued for the next run.",
        _ => "Sent.",
    }
}

/// What a stop answered, in words.
fn stop_line(res: Result<J, ClientError>, force: bool) -> String {
    match res {
        Ok(_) if force => "Force stop sent.".into(),
        Ok(_) => "Stop sent (cancel again to force).".into(),
        Err(e) => e.to_string(),
    }
}

fn context_control(context: &agent_ui::ContextUse, cx: &App) -> AnyElement {
    let ratio = state::context_ratio(context);
    let warning = ratio.is_some_and(|ratio| ratio >= 0.8);
    let color = if warning { cx.theme().warning } else { cx.theme().muted_foreground };
    let meter = ratio.map(|ratio| {
        let bar = ProgressBar::new((ratio * 100.0).clamp(0.0, 100.0)).thickness(3.0);
        let bar = if warning { bar.fill(cx.lace().status.warning) } else { bar };
        div().w(px(64.0)).flex_none().child(bar).into_any_element()
    });
    div()
        .id(SharedString::from("agent-ui-context-tip"))
        .debug_selector(|| "agent-ui.context".into())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.0))
        .tooltip(|window, cx| {
            Tooltip::new("Tokens in this conversation / what the model takes").build(window, cx)
        })
        .children(meter)
        .child(div().text_xs().text_color(color).child(state::context_text(context)))
        .into_any_element()
}

impl Render for ComposerPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.window = Some(window.window_handle());
        let mut head = self.agents.head("composer", self.uid.as_deref(), cx);
        let held = self.uid.as_deref().filter(|_| self.held).and_then(|uid| self.agents.stays_with(uid));
        if self.running {
            let weak = cx.weak_entity();
            let label = if self.cancelled { "Force stop" } else { "Stop" };
            head = head.child(PushButton::new("agent-ui-composer-stop", label).on_click(move |_, cx| {
                let _ = weak.update(cx, |p, cx| p.cancel(cx));
            }));
        }
        let uid = self.uid.clone().unwrap_or_default();
        let weak = cx.weak_entity();
        let mut pickers = div().flex().flex_1().min_w_0().flex_wrap().items_center().gap(px(10.0));
        let mut has_pickers = false;
        for option in self.options.iter().filter(|option| !option.choices.is_empty()) {
            has_pickers = true;
            let option_id = option.id.clone();
            let values: Vec<String> = std::iter::once(String::new())
                .chain(option.choices.iter().map(|choice| choice.value.clone()))
                .collect();
            let items = std::iter::once(SharedString::from("Not set"))
                .chain(option.choices.iter().map(|choice| SharedString::from(choice.label.clone())));
            let selected = if option.value.is_empty() {
                Some(0)
            } else {
                option.choices.iter().position(|choice| choice.value == option.value).map(|ix| ix + 1)
            };
            let picked = option.choices.iter().find(|choice| choice.value == option.value);
            let tip = match picked.and_then(|choice| choice.note.as_ref()) {
                Some(note) => format!("{}: {note}", option.label),
                None => option.label.clone(),
            };
            let id = option_id.clone();
            let values_for_pick = values.clone();
            let weak = weak.clone();
            let combo =
                ComboBox::new(SharedString::from(format!("agent-ui-option-{uid}-{option_id}")), items)
                    .selected(selected)
                    .on_select(move |ix, _, cx| {
                        let value = values_for_pick.get(ix).cloned().unwrap_or_default();
                        let id = id.clone();
                        let _ = weak.update(cx, |panel, cx| panel.set_option(&id, &value, cx));
                    });
            let selector = format!("agent-ui.option.{option_id}");
            pickers = pickers.child(
                div()
                    .id(SharedString::from(format!("agent-ui-option-{uid}-{option_id}-tip")))
                    .debug_selector(move || selector.clone())
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .flex()
                    .flex_none()
                    .items_center()
                    .child(muted_line(option.label.clone(), cx))
                    .child(combo),
            );
        }
        let context = self.row.as_ref().and_then(|row| row.context.as_ref());
        let loading = self.options_loading();
        let controls = (has_pickers || context.is_some() || loading).then(|| {
            div()
                .flex()
                .flex_none()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .px(px(6.0))
                .py(px(4.0))
                .child(pickers)
                .children(context.map(|context| {
                    div().flex_none().ml_auto().child(context_control(context, cx)).into_any_element()
                }))
                .children(loading.then(|| muted_line("Reading the agent's models…", cx)))
                .into_any_element()
        });
        pane("composer")
            .child(head)
            .children(held.map(|text| muted_line(text, cx)))
            .child(self.composer.clone())
            .children(controls)
            .children(self.status.clone().map(|s| muted_line(s, cx)))
    }
}

// ---------------------------------------------------------------- decisions

/// The `decisions` dock: one Lace decision card per pending approval and one
/// question card with a typed answer field per pending question.
pub struct DecisionsPanel {
    host: Rc<dyn ExtensionHost>,
    namespace: String,
    state: DecisionsState,
    bound: bool,
    /// The task re-reading the list runs.
    watching: bool,
    pending_list: Option<CallGuard>,
    pending_resolve: Option<CallGuard>,
    /// One guard per question whose answer is on its way, so answering one
    /// question never cancels another's call.
    pending_answers: BTreeMap<String, CallGuard>,
    /// Typed answer drafts by question id, kept across list refreshes so a
    /// poll never clears what the person is writing.
    drafts: BTreeMap<String, Entity<TextareaState>>,
    /// A refusal or limit message for one question, shown under its field;
    /// the draft stays where it is.
    answer_errors: BTreeMap<String, String>,
    /// The `decisions` display last applied, per node.
    seen: BTreeMap<String, J>,
    error: Option<String>,
}

/// Maps a contract [`Verdict`] onto Lace's three-button `DecisionCard`.
/// `Verdict::AllowRun` folds onto `Decision::Allow` until Lace adds a
/// fourth "allow for run" button.
fn decision_of(verdict: Verdict) -> Decision {
    match verdict {
        Verdict::Allow | Verdict::AllowRun => Decision::Allow,
        Verdict::Deny => Decision::Deny,
        Verdict::Always => Decision::Always,
    }
}

/// How often the list of open decisions is read again.
const DECISIONS_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

impl DecisionsPanel {
    pub fn new(host: Rc<dyn ExtensionHost>, namespace: impl Into<String>) -> Self {
        DecisionsPanel {
            host,
            namespace: namespace.into(),
            state: DecisionsState::default(),
            bound: false,
            watching: false,
            pending_list: None,
            pending_resolve: None,
            pending_answers: BTreeMap::new(),
            drafts: BTreeMap::new(),
            answer_errors: BTreeMap::new(),
            seen: BTreeMap::new(),
            error: None,
        }
    }

    pub fn state(&self) -> &DecisionsState {
        &self.state
    }

    /// The draft field kept for question *id*, once its card has drawn.
    pub fn draft(&self, id: &str) -> Option<Entity<TextareaState>> {
        self.drafts.get(id).cloned()
    }

    /// The refusal shown under question *id*, if its last answer did not go.
    pub fn answer_error(&self, id: &str) -> Option<&str> {
        self.answer_errors.get(id).map(String::as_str)
    }

    /// Bind with one async `decision.list`, then apply every node's changed
    /// `decisions` display (pruning stale entries when nodes disappear or
    /// their `decisions` display clears).
    pub fn sync(&mut self, live: &Live, cx: &mut Context<Self>) {
        if !self.bound && self.pending_list.is_none() {
            self.refresh(cx);
        }
        self.watch(cx);
        let mut changed = false;
        let stale: Vec<String> =
            self.seen.keys().filter(|uid| !live.nodes.contains_key(*uid)).cloned().collect();
        for uid in stale {
            self.seen.remove(&uid);
            self.state.apply_event(weave_contracts::agent_ui::DecisionsEvent { uid, pending: Vec::new() });
            changed = true;
        }
        for (uid, node) in &live.nodes {
            let Some(display) = &node.decisions else {
                if self.seen.remove(uid).is_some() {
                    self.state.apply_event(weave_contracts::agent_ui::DecisionsEvent {
                        uid: uid.clone(),
                        pending: Vec::new(),
                    });
                    changed = true;
                }
                continue;
            };
            if self.seen.get(uid) == Some(display) {
                continue;
            }
            self.seen.insert(uid.clone(), display.clone());
            if let Ok(event) = serde_json::from_value(display.clone()) {
                self.state.apply_event(event);
                changed = true;
            }
        }
        if changed {
            self.prune_drafts();
            cx.notify();
        }
    }

    /// Read the list again and again while the panel lives: a node that is no
    /// agent (a gate) asks too, and has no body to tell the live buffer.
    fn watch(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.watching, true) {
            return;
        }
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(DECISIONS_EVERY).await;
                let alive = weak.update(cx, |this, cx| {
                    if this.pending_list.is_none() && this.pending_resolve.is_none() {
                        this.refresh(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Ok(json_params) = encode_params(
            &self.namespace,
            Method::DecisionList,
            &DecisionListParams { typed_answers: true, ..Default::default() },
        ) else {
            return;
        };
        let guard =
            spawn_rpc(&self.host, &self.namespace, Method::DecisionList, json_params, cx, |this, res, cx| {
                this.pending_list = None;
                let ids = |state: &DecisionsState| state.pending().map(|d| d.id.clone()).collect::<Vec<_>>();
                let before = (this.bound, ids(&this.state), this.error.clone());
                match res.and_then(|v| decode_as::<DecisionList>(&this.namespace, Method::DecisionList, v)) {
                    Ok(list) => {
                        this.bound = true;
                        this.state.replace_all(list.decisions);
                        this.prune_drafts();
                        this.error = None;
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                if before != (this.bound, ids(&this.state), this.error.clone()) {
                    cx.notify();
                }
            });
        self.pending_list = Some(guard);
    }

    pub fn resolve(&mut self, id: &str, verdict: Verdict, cx: &mut Context<Self>) {
        let id = id.to_string();
        let Ok(json_params) = encode_params(
            &self.namespace,
            Method::DecisionResolve,
            &DecisionResolve { id: id.clone(), verdict, note: None },
        ) else {
            return;
        };
        let guard = spawn_rpc(
            &self.host,
            &self.namespace,
            Method::DecisionResolve,
            json_params,
            cx,
            move |this, res, cx| {
                this.pending_resolve = None;
                match res {
                    Ok(_) => {
                        this.state.resolved.insert(id, verdict);
                        this.error = None;
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            },
        );
        self.pending_resolve = Some(guard);
    }

    /// Answer question *id* with a choice the plugin offered.
    pub fn choose(&mut self, id: &str, text: &str, cx: &mut Context<Self>) {
        self.answer(id, state::answer_text(text), cx);
    }

    /// Send the draft under question *id* as typed text. Blank or over-long
    /// text is refused here with a clear message; the draft is kept.
    pub fn submit_answer(&mut self, id: &str, cx: &mut Context<Self>) {
        let draft = self.drafts.get(id).cloned();
        let Some(draft) = draft else {
            self.answer_errors.insert(id.to_string(), "Write an answer first.".into());
            cx.notify();
            return;
        };
        let text = draft.read(cx).value().to_string();
        self.answer(id, state::answer_text(&text), cx);
    }

    /// Decline question *id*.
    pub fn decline(&mut self, id: &str, cx: &mut Context<Self>) {
        self.answer(id, Ok(DecisionAnswer::Declined), cx);
    }

    fn answer(&mut self, id: &str, answer: Result<DecisionAnswer, String>, cx: &mut Context<Self>) {
        let answer = match answer {
            Ok(answer) => answer,
            Err(message) => {
                self.answer_errors.insert(id.to_string(), message);
                cx.notify();
                return;
            }
        };
        let id = id.to_string();
        if self.pending_answers.contains_key(&id) {
            return;
        }
        let Ok(json_params) = encode_params(
            &self.namespace,
            Method::DecisionAnswer,
            &DecisionAnswerParams { id: id.clone(), answer: answer.clone() },
        ) else {
            return;
        };
        let key = id.clone();
        let answer_id = id.clone();
        let guard = spawn_rpc(
            &self.host,
            &self.namespace,
            Method::DecisionAnswer,
            json_params,
            cx,
            move |this, res, cx| {
                this.pending_answers.remove(&key);
                match res {
                    Ok(_) => {
                        this.state.answered.insert(answer_id.clone(), answer.clone());
                        this.answer_errors.remove(&answer_id);
                        this.error = None;
                    }
                    Err(e) => {
                        this.answer_errors.insert(answer_id.clone(), e.to_string());
                    }
                }
                cx.notify();
            },
        );
        self.pending_answers.insert(id, guard);
    }

    /// Drop drafts and messages for questions that are no longer listed;
    /// keep the ones that are still pending, so a refresh never clears them.
    fn prune_drafts(&mut self) {
        let live: Vec<String> = self.state.pending().map(|d| d.id.clone()).collect();
        self.drafts.retain(|id, _| live.contains(id));
        self.answer_errors.retain(|id, _| live.contains(id));
    }

    fn question_card(
        &mut self,
        request: &DecisionRequest,
        weak: &WeakEntity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = request.id.clone();
        let Some(question) = &request.question else {
            return div().into_any_element();
        };
        let draft = self
            .drafts
            .entry(id.clone())
            .or_insert_with(|| cx.new(|cx| TextareaState::new(window, cx).placeholder("Type your answer…")))
            .clone();
        let answered = self.state.answered.get(&id).cloned();
        let settled = answered.is_some();
        let blocked = settled || self.pending_answers.contains_key(&id);
        let error = self.answer_errors.get(&id).cloned();
        let chain = request.chain.join(" › ");
        let agent = if request.agent.is_empty() { &request.uid } else { &request.agent };
        let who = if chain.is_empty() { agent.clone() } else { format!("{chain} · {agent}") };

        let mut card = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .p(px(10.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().muted)
            .debug_selector(|| format!("agent-ui.question-{id}"))
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui_kit::gpui::FontWeight::SEMIBOLD)
                    .child(SharedString::from(question.prompt.clone())),
            )
            .child(muted_line(who, cx));
        if let Some(reason) = question.reason.as_deref().filter(|r| !r.trim().is_empty()) {
            card = card.child(div().text_sm().child(SharedString::from(reason.to_string())));
        }
        if let Some(choices) = &question.choices {
            let row = div().flex().flex_wrap().gap(px(6.0));
            let mut row = row;
            for (index, choice) in choices.iter().enumerate() {
                let choice = choice.clone();
                let id = id.clone();
                let weak = weak.clone();
                let button = PushButton::new(
                    SharedString::from(format!("agent-ui-question-{id}-choice-{index}")),
                    choice.clone(),
                )
                .disabled(blocked)
                .on_click(move |_, cx| {
                    let _ = weak.update(cx, |panel, cx| panel.choose(&id, &choice, cx));
                });
                row = row.child(button);
            }
            card = card.child(row);
        }
        card =
            card.child(div().h(px(72.0)).debug_selector(|| format!("agent-ui.question-{id}.field")).child(
                TextEdit::new(
                    gpui_kit::gpui::ElementId::Name(SharedString::from(format!(
                        "agent-ui-question-{id}-text"
                    ))),
                    &draft,
                ),
            ));
        if let Some(error) = error {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .debug_selector(|| format!("agent-ui.question-{id}.error"))
                    .child(SharedString::from(error)),
            );
        }
        if let Some(answer) = answered {
            let shown = match answer {
                DecisionAnswer::Text { text } => format!("Answered: {text}"),
                DecisionAnswer::Declined => "Declined.".to_string(),
            };
            card = card.child(muted_line(shown, cx));
        }
        let send = {
            let weak = weak.clone();
            let id = id.clone();
            PushButton::new(SharedString::from(format!("agent-ui-question-{id}-send")), "Send answer")
                .tone(lace_widgets::controls::Tone::Success)
                .disabled(blocked)
                .on_click(move |_, cx| {
                    let _ = weak.update(cx, |panel, cx| panel.submit_answer(&id, cx));
                })
        };
        let decline = {
            let weak = weak.clone();
            let id = id.clone();
            PushButton::new(SharedString::from(format!("agent-ui-question-{id}-decline")), "Decline")
                .disabled(blocked)
                .on_click(move |_, cx| {
                    let _ = weak.update(cx, |panel, cx| panel.decline(&id, cx));
                })
        };
        card.child(div().flex().justify_end().gap(px(6.0)).child(decline).child(send)).into_any_element()
    }
}

impl Render for DecisionsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let weak: WeakEntity<Self> = cx.weak_entity();
        let pending: Vec<DecisionRequest> = self.state.pending().cloned().collect();
        let mut cards: Vec<AnyElement> = Vec::new();
        for request in &pending {
            if state::is_question(request) {
                cards.push(self.question_card(request, &weak, window, cx));
                continue;
            }
            let id = request.id.clone();
            let weak = weak.clone();
            let card = DecisionCard::new(
                SharedString::from(format!("agent-ui-decision-{id}")),
                state::card_request(request),
            )
            .allow_always(true)
            .resolved(self.state.resolved.get(&id).copied().map(decision_of))
            .on_decide(move |decision, _, cx| {
                let id = id.clone();
                let _ = weak.update(cx, |p, cx| p.resolve(&id, state::verdict(decision), cx));
            })
            .into_any_element();
            cards.push(card);
        }
        let empty = cards.is_empty();
        pane("decisions")
            .gap(px(6.0))
            .child(header(format!("Decisions — {} waiting", self.state.len()), cx))
            .children(self.error.clone().map(|e| muted_line(e, cx)))
            .when(empty, |d| d.child(muted_line("Nothing is waiting on you.", cx)))
            .children(cards)
    }
}

// ---------------------------------------------------------------- run queue

/// The `run_queue` dock: every agent run, and the focused node's access
/// rows, on Lace's lazy item views.
pub struct RunQueuePanel {
    host: Rc<dyn ExtensionHost>,
    namespace: String,
    state: RunQueueState,
    runs: Entity<ItemModel>,
    runs_view: Entity<ItemView>,
    grants: Entity<ItemModel>,
    grants_view: Entity<ItemView>,
    /// The nodes' titles, as the live buffer had them.
    titles: BTreeMap<String, String>,
    window: Option<AnyWindowHandle>,
    grants_focus: Option<String>,
    grants_bound: bool,
    pending_grants: Option<CallGuard>,
    pending_action: Option<CallGuard>,
    /// The shared read's error, as last taken over into `error`.
    run_error: Option<String>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

const RUN_HEADERS: [&str; 7] = ["Agent", "State", "Context", "Outcome", "Queue", "Workers", ""];
const GRANT_HEADERS: [&str; 5] = ["Access", "Kind", "Scope", "On", ""];

fn kind_label(kind: GrantKind) -> &'static str {
    match kind {
        GrantKind::Grant => "grant",
        GrantKind::Pin => "pin",
        GrantKind::Tool => "tool",
    }
}

impl RunQueuePanel {
    pub fn new(host: Rc<dyn ExtensionHost>, namespace: impl Into<String>, cx: &mut Context<Self>) -> Self {
        let weak = cx.weak_entity();
        let runs = cx.new(|_| ItemModel::lazy_table(RUN_HEADERS, 0));
        let grants = cx.new(|_| ItemModel::lazy_table(GRANT_HEADERS, 0));
        let stop = weak.clone();
        let runs_view = cx.new(|cx| {
            ItemView::new(&runs, Mode::Table, cx)
                .header(true)
                .column(0, Column::stretch())
                .column(2, Column::fixed(120.0))
                .column(
                    6,
                    Column::fixed(72.0).delegate(Delegate::button("Stop", move |row, _, cx| {
                        let _ = stop.update(cx, |p, cx| p.stop_row(row, cx));
                    })),
                )
        });
        let toggle = weak.clone();
        let grants_view = cx.new(|cx| {
            ItemView::new(&grants, Mode::Table, cx).header(true).column(0, Column::stretch()).column(
                4,
                Column::fixed(72.0).delegate(Delegate::button("Toggle", move |row, _, cx| {
                    let _ = toggle.update(cx, |p, cx| p.toggle_row(row, cx));
                })),
            )
        });
        let subscriptions = vec![
            cx.subscribe(&runs, |this, _, event: &ModelEvent, cx| {
                if let ModelEvent::FetchRows { first, count, .. } = event {
                    this.fill_runs(*first, *count, cx);
                }
            }),
            cx.subscribe(&grants, |this, _, event: &ModelEvent, cx| {
                if let ModelEvent::FetchRows { first, count, .. } = event {
                    this.fill_grants(*first, *count, cx);
                }
            }),
        ];
        RunQueuePanel {
            host,
            namespace: namespace.into(),
            state: RunQueueState::default(),
            runs,
            runs_view,
            grants,
            grants_view,
            titles: BTreeMap::new(),
            window: None,
            grants_focus: None,
            grants_bound: false,
            pending_grants: None,
            pending_action: None,
            run_error: None,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn state(&self) -> &RunQueueState {
        &self.state
    }

    /// Follow the shared rows. The window's one run-list read updates these,
    /// whether this queue is open or not.
    pub fn sync(&mut self, live: &Live, cx: &mut Context<Self>) {
        let rows: Vec<RunRow> = live.run_rows().cloned().collect();
        if self.state.runs != rows {
            self.state.runs = rows;
            self.reset_runs(cx);
        }
        if live.focus.is_some() {
            self.state.focus = live.focus.clone();
        }
        if self.state.focus.as_ref().is_none_or(|focus| !self.state.runs.iter().any(|row| &row.uid == focus))
        {
            self.state.focus = self.state.runs.first().map(|row| row.uid.clone());
        }
        if self.titles != live.titles {
            self.titles = live.titles.clone();
            self.reset_runs(cx);
        }
        if self.run_error != live.run_error {
            self.run_error = live.run_error.clone();
            self.error = self.run_error.clone();
        }
        let focus = self.state.focus.clone();
        if (!self.grants_bound || self.grants_focus != focus) && self.pending_grants.is_none() {
            self.refresh_grants(cx);
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(window) = self.window {
            refresh_run_rows(window, &self.host, &self.namespace, cx);
        }
        self.grants_bound = false;
        if self.pending_grants.is_none() {
            self.refresh_grants(cx);
        }
    }

    fn reset_runs(&mut self, cx: &mut Context<Self>) {
        let runs = self.state.runs.len();
        self.runs.update(cx, |model, cx| {
            model.reset_rows(runs);
            cx.notify();
        });
        cx.notify();
    }

    fn refresh_grants(&mut self, cx: &mut Context<Self>) {
        let params = GrantListParams { uid: self.state.focus.clone() };
        let Ok(json_params) = encode_params(&self.namespace, Method::GrantList, &params) else { return };
        self.grants_focus = self.state.focus.clone();
        self.grants_bound = true;
        let guard =
            spawn_rpc(&self.host, &self.namespace, Method::GrantList, json_params, cx, |this, res, cx| {
                this.pending_grants = None;
                match res.and_then(|v| decode_as::<GrantList>(&this.namespace, Method::GrantList, v)) {
                    Ok(list) => {
                        this.state.grants = list.grants;
                        this.finish(Ok(()), cx);
                    }
                    Err(e) => this.finish(Err(e), cx),
                }
            });
        self.pending_grants = Some(guard);
    }

    fn finish(&mut self, result: Result<(), crate::ClientError>, cx: &mut Context<Self>) {
        self.error = result.err().map(|e| e.to_string());
        let grants = self.state.grants.len();
        self.grants.update(cx, |model, cx| {
            model.reset_rows(grants);
            cx.notify();
        });
        // `ItemModel::lazy_table` populates rows on demand via `ModelEvent::FetchRows`.
        cx.notify();
    }

    fn run_cells(&self, first: usize, count: usize) -> Vec<Vec<Value>> {
        self.state
            .runs
            .iter()
            .skip(first)
            .take(count)
            .map(|r| {
                // Its name on the canvas, as everywhere else in the panels.
                let title = self.titles.get(&r.uid).filter(|t| !t.is_empty());
                let label = match title {
                    Some(title) => title.clone(),
                    None if r.label.is_empty() => r.uid.clone(),
                    None => format!("{} ({})", r.label, r.uid),
                };
                vec![
                    Value::from(label.as_str()),
                    Value::from(run_state_label(r.state)),
                    Value::from(r.context.as_ref().map(state::context_text).unwrap_or_default().as_str()),
                    Value::from(outcome_label(r.outcome.as_ref()).as_str()),
                    Value::from(r.queue.len().to_string().as_str()),
                    Value::from(r.workers.len().to_string().as_str()),
                    Value::from(""),
                ]
            })
            .collect()
    }

    fn grant_cells(&self, first: usize, count: usize) -> Vec<Vec<Value>> {
        self.state
            .grants
            .iter()
            .skip(first)
            .take(count)
            .map(|g| {
                vec![
                    Value::from(g.subject.as_str()),
                    Value::from(kind_label(g.kind)),
                    Value::from(g.scope.as_str()),
                    Value::from(if g.enabled { "on" } else { "off" }),
                    Value::from(""),
                ]
            })
            .collect()
    }

    fn fill_runs(&mut self, first: usize, count: usize, cx: &mut Context<Self>) {
        let rows = self.run_cells(first, count);
        self.runs.update(cx, |m, cx| {
            m.fill_rows(first, rows);
            cx.notify();
        });
    }

    fn fill_grants(&mut self, first: usize, count: usize, cx: &mut Context<Self>) {
        let rows = self.grant_cells(first, count);
        self.grants.update(cx, |m, cx| {
            m.fill_rows(first, rows);
            cx.notify();
        });
    }

    pub fn stop_row(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(run) = self.state.runs.get(row) else { return };
        let uid = run.uid.clone();
        let action = match run.state {
            weave_contracts::agent_ui::RunState::Stopping => weave_contracts::agent_ui::RunAction::ForceStop,
            _ => weave_contracts::agent_ui::RunAction::SoftStop,
        };
        let Ok(json_params) =
            encode_params(&self.namespace, Method::RunAction, &RunActionParams { uid, action })
        else {
            return;
        };
        let guard =
            spawn_rpc(&self.host, &self.namespace, Method::RunAction, json_params, cx, |this, res, cx| {
                this.pending_action = None;
                match res {
                    Ok(_) => this.refresh(cx),
                    Err(e) => this.finish(Err(e), cx),
                }
            });
        self.pending_action = Some(guard);
    }

    pub fn toggle_row(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some((id, enabled, uid)) =
            self.state.grants.get(row).map(|g| (g.id.clone(), g.enabled, g.uid.clone()))
        else {
            return;
        };
        let Ok(json_params) =
            encode_params(&self.namespace, Method::GrantSet, &GrantSet { id, enabled: !enabled, uid })
        else {
            return;
        };
        let guard =
            spawn_rpc(&self.host, &self.namespace, Method::GrantSet, json_params, cx, |this, res, cx| {
                this.pending_action = None;
                match res {
                    Ok(_) => this.refresh(cx),
                    Err(e) => this.finish(Err(e), cx),
                }
            });
        self.pending_action = Some(guard);
    }
}

impl Render for RunQueuePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.window = Some(window.window_handle());
        let weak = cx.weak_entity();
        let focus = match &self.state.focus {
            Some(uid) => self.titles.get(uid).cloned().unwrap_or_else(|| uid.clone()),
            None => "—".into(),
        };
        pane("run_queue")
            .child(header(format!("Runs — {}", self.state.runs.len()), cx).child(
                PushButton::new("agent-ui-runs-refresh", "Refresh").on_click(move |_, cx| {
                    let _ = weak.update(cx, |p, cx| p.refresh(cx));
                }),
            ))
            .children(self.error.clone().map(|e| muted_line(e, cx)))
            .child(div().flex_1().min_h(px(80.0)).child(self.runs_view.clone()))
            .child(header(format!("Access — {focus}"), cx))
            .child(
                div()
                    .flex_1()
                    .min_h(px(80.0))
                    .debug_selector(|| "agent-ui.run_queue.access".into())
                    .child(self.grants_view.clone()),
            )
    }
}

// ---------------------------------------------------------------- docks

/// One declared dock surface of a set, in its namespace; or the named
/// fallback of a surface Weave doesn't know.
pub struct AgentUiDock {
    id: String,
    title: String,
    namespace: String,
    surface: Option<Surface>,
}

impl AgentUiDock {
    /// The native dock of *surface* for the set in *namespace*.
    pub fn native(id: impl Into<String>, namespace: impl Into<String>, surface: Surface) -> Self {
        let title = match surface {
            Surface::Transcript => "Transcript",
            Surface::Composer => "Prompt",
            Surface::Decisions => "Decisions",
            Surface::RunQueue => "Run queue",
            _ => "Agent",
        };
        AgentUiDock {
            id: id.into(),
            title: title.into(),
            namespace: namespace.into(),
            surface: Some(surface),
        }
    }

    /// The fallback dock of a surface named *kind* that has no native view.
    pub fn unknown(id: impl Into<String>, namespace: impl Into<String>, kind: &str) -> Self {
        AgentUiDock {
            id: id.into(),
            title: format!("{kind} (fallback)"),
            namespace: namespace.into(),
            surface: None,
        }
    }

    pub fn surface(&self) -> Option<Surface> {
        self.surface
    }
}

impl DockExtension for AgentUiDock {
    fn id(&self) -> &str {
        &self.id
    }

    fn title(&self) -> &str {
        &self.title
    }

    fn placement(&self) -> DockSide {
        match self.surface {
            Some(Surface::Composer) | Some(Surface::RunQueue) => DockSide::Bottom,
            _ => DockSide::Right,
        }
    }

    fn default_open(&self) -> bool {
        // A decision waits for a human, and the transcript is the agent's
        // face; the rest open when someone looks.
        matches!(self.surface, Some(Surface::Transcript) | Some(Surface::Decisions))
    }

    fn icon(&self) -> Option<&'static str> {
        match self.surface? {
            Surface::Composer => Some("message-plus"),
            Surface::RunQueue => Some("list-check"),
            Surface::Transcript => Some("messages"),
            Surface::Decisions => Some("gavel"),
            _ => None,
        }
    }

    fn rank(&self) -> u32 {
        // The prompt before the run queue, the transcript before the decisions.
        match self.surface {
            Some(Surface::Composer) => 0,
            Some(Surface::RunQueue) => 1,
            Some(Surface::Transcript) => 2,
            Some(Surface::Decisions) => 3,
            _ => 4,
        }
    }

    fn build(&self, ctx: &DockCtx, window: &mut Window, cx: &mut App) -> AnyElement {
        let Some(surface) = self.surface else {
            return render_unknown_dock_fallback(
                &self.id,
                cx.theme().muted_foreground,
                &format!("agent-ui:{}", self.id),
            );
        };
        let key = view_key(window, &self.id);
        let live_key = view_key(window, &self.namespace);
        // The frames are copied for the one agent whose transcript is shown.
        let live = with_live(&live_key, |live| live.outline());
        sync_run_rows(window, &ctx.host(), &self.namespace, live.generation, cx);
        let ns = self.namespace.clone();
        match surface {
            Surface::Transcript => {
                let panel =
                    cached(&TRANSCRIPTS, &key, || cx.new(|cx| TranscriptPanel::new(ctx.host(), ns, cx)));
                let shown =
                    with_live(&live_key, |live| live.focused().map(|(u, n)| (u.to_string(), n.clone())));
                panel.update(cx, |p, _| p.agents = AgentList::of(&live, &live_key));
                if let Some((uid, node)) = &shown {
                    panel.update(cx, |p, cx| {
                        if !state::is_running(&node.state) {
                            p.open_settled(uid, node.run_epoch, node.stream_base + node.streams.len(), cx);
                        }
                        p.sync_window(uid, node.run_epoch, node.stream_base, &node.streams, cx);
                        p.sync_live(&live, &live_key, cx);
                        p.sync_running(state::is_running(&node.state), cx);
                    });
                }
                panel.into_any_element()
            }
            Surface::Composer => {
                let panel =
                    cached(&COMPOSERS, &key, || cx.new(|cx| ComposerPanel::new(ctx.host(), ns, window, cx)));
                panel.update(cx, |p, cx| p.follow(&live, &live_key, cx));
                panel.into_any_element()
            }
            Surface::Decisions => {
                let panel = cached(&DECISIONS, &key, || cx.new(|_| DecisionsPanel::new(ctx.host(), ns)));
                panel.update(cx, |p, cx| p.sync(&live, cx));
                panel.into_any_element()
            }
            Surface::RunQueue => {
                let panel = cached(&QUEUES, &key, || cx.new(|cx| RunQueuePanel::new(ctx.host(), ns, cx)));
                panel.update(cx, |p, cx| p.sync(&live, cx));
                panel.into_any_element()
            }
            _ => render_unknown_dock_fallback(
                &self.id,
                cx.theme().muted_foreground,
                &format!("agent-ui:{}", self.id),
            ),
        }
    }
}

// ---------------------------------------------------------------- agent body

/// What a body's cached state was computed from.
#[derive(Clone, Debug, PartialEq)]
struct BodySig {
    frames: usize,
    first: Option<(String, J)>,
    last: Option<(String, J)>,
    state: String,
    progress: Option<i32>,
    decisions: Option<J>,
    row: Option<RunRow>,
}

/// The `agent_body` surface on one of a set's node kinds: live status,
/// latest output and quick actions, below the node's form.
pub struct AgentBodyRenderer {
    kind: String,
    namespace: String,
}

impl AgentBodyRenderer {
    pub fn new(kind: impl Into<String>, namespace: impl Into<String>) -> Self {
        AgentBodyRenderer { kind: kind.into(), namespace: namespace.into() }
    }

    /// The status line, three lines of the latest output and the buttons.
    pub const PREFERRED_HEIGHT: f64 = 136.0;
    pub const PREFERRED_WIDTH: f64 = 260.0;
}

/// The body state of *node*, recomputed only when its frames, state,
/// progress or decisions moved.
fn body_state(key: &str, node: &NodeView, ctx: &BodyCtx, row: Option<&RunRow>) -> AgentBodyState {
    let streams = ctx.streams();
    let sig = BodySig {
        frames: streams.len(),
        first: streams.first().cloned(),
        last: streams.last().cloned(),
        state: node.state.clone(),
        progress: ctx.progress(),
        decisions: ctx.displays().get(agent_ui::DECISIONS_DISPLAY).cloned(),
        row: row.cloned(),
    };
    if let Some(state) =
        BODIES.with(|c| c.borrow().get(key).filter(|(s, _)| *s == sig).map(|(_, b)| b.clone()))
    {
        return state;
    }
    let mut state = AgentBodyState::from_node(&node.state, ctx.progress(), ctx.streams(), ctx.displays());
    state.detail = state::run_summary(row);
    BODIES.with(|c| c.borrow_mut().insert(key.to_string(), (sig, state.clone())));
    state
}

impl BodyRenderer for AgentBodyRenderer {
    fn node_kind(&self) -> &str {
        &self.kind
    }

    /// Only on a node with a transcript to stream.
    fn draws(&self, node: &NodeView) -> bool {
        has_transcript(node)
    }

    fn placement(&self) -> BodyPlacement {
        BodyPlacement::BelowForm
    }

    fn preferred_height(&self, _node: &NodeView) -> f64 {
        Self::PREFERRED_HEIGHT
    }

    fn preferred_width(&self, _node: &NodeView) -> f64 {
        Self::PREFERRED_WIDTH
    }

    fn build(&self, ctx: &BodyCtx, window: &mut Window, cx: &mut App) -> AnyElement {
        let uid = ctx.node.uid.clone();
        let window_id = window.window_handle().window_id();
        let (generation, row) = with_live(&window_key(window_id, &self.namespace), |live| {
            if live.titles.get(&uid) != Some(&ctx.node.title) {
                live.titles.insert(uid.clone(), ctx.node.title.clone());
            }
            live.observe(&uid, &ctx.node.state, ctx.streams(), ctx.displays());
            (live.generation, live.runs.get(&uid).cloned())
        });
        sync_run_rows(window, &ctx.host(), &self.namespace, generation, cx);
        let body =
            body_state(&view_key(window, &format!("{}/{uid}", self.namespace)), &ctx.node, ctx, row.as_ref());
        let muted = cx.theme().muted_foreground;
        // Every line grows with the canvas and the font size.
        let text = px(12.0 * ctx.zoom() * cx.lace().font_scale);
        let actions: Vec<AnyElement> = body
            .quick_actions()
            .into_iter()
            .map(|(label, action)| {
                let host = ctx.host();
                let ns = self.namespace.clone();
                let uid = uid.clone();
                PushButton::new(SharedString::from(format!("agent-ui-body-{uid}-{label}")), label)
                    .on_click(move |_, cx| {
                        spawn_body_action(Rc::clone(&host), ns.clone(), uid.clone(), action.clone(), cx);
                    })
                    .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(4.0))
            .min_w_0()
            .debug_selector(|| "agent-ui.body".into())
            .when(!body.detail.is_empty(), |body_div| {
                body_div.child(
                    div()
                        .debug_selector(|| "agent-ui.body.detail".into())
                        .text_size(text)
                        .text_color(muted)
                        .line_clamp(1)
                        .text_ellipsis()
                        .overflow_hidden()
                        .child(SharedString::from(body.detail.clone())),
                )
            })
            .children(body.status_line().map(|line| div().text_size(text).child(SharedString::from(line))))
            .when(!body.latest.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(text)
                        .text_color(muted)
                        .line_clamp(2)
                        .text_ellipsis()
                        .overflow_hidden()
                        .child(SharedString::from(body.latest.clone())),
                )
            })
            .child(div().flex().gap(px(4.0)).children(actions))
            .into_any_element()
    }
}

// ---------------------------------------------------------------- registration

/// Register every plan's native docks and bodies, the hook that reads their
/// agents from the graph, and the window-close hook that prunes their views. Returns the load-report lines: each plan's own
/// (unknown surfaces, opaque controls) and one for a kind whose body another
/// extension already draws (that body is kept).
pub fn register(registry: &mut ExtensionRegistry, plans: &[SurfacePlan]) -> Vec<ReportLine> {
    let mut report = Vec::new();
    for plan in plans {
        for planned in &plan.surfaces {
            match &planned.placement {
                Placement::Dock { id, surface } => {
                    registry.register_dock(AgentUiDock::native(id.clone(), plan.namespace.clone(), *surface));
                }
                Placement::UnknownDock { id } => {
                    registry.register_dock(AgentUiDock::unknown(
                        id.clone(),
                        plan.namespace.clone(),
                        &planned.kind,
                    ));
                }
                Placement::Body => {
                    for kind in &plan.kinds {
                        if registry.has_body_renderer(kind) {
                            report.push(ReportLine {
                                set: plan.set.clone(),
                                location: "ui.surfaces",
                                kind: planned.kind.clone(),
                                message: format!(
                                    "`agent_body` on `{kind}`: another extension already draws this body; kept it"
                                ),
                            });
                        } else {
                            registry
                                .register_body(AgentBodyRenderer::new(kind.clone(), plan.namespace.clone()));
                        }
                    }
                }
                Placement::Form | Placement::OpaqueControl => {}
            }
        }
        report.extend(plan.report.iter().cloned());
        if !plan.surfaces.is_empty() {
            let (namespace, kinds) = (plan.namespace.clone(), plan.kinds.clone());
            registry.register_graph_shown(move |window, graph, selected| {
                observe_graph(window, &namespace, &kinds, graph, selected);
            });
        }
    }
    if !plans.is_empty() {
        registry.register_window_closed(prune_window);
    }
    report
}

/// [`register`] for every set of a `plugins.list` answer that declares
/// `weave-agent-ui`. Returns one line per refused set and fallback.
pub fn register_from_plugins_list(registry: &mut ExtensionRegistry, list: &J) -> Vec<String> {
    let (plans, refused) = SurfacePlan::from_plugins_list(list);
    let mut lines: Vec<String> = refused.iter().map(ToString::to_string).collect();
    lines.extend(register(registry, &plans).iter().map(ToString::to_string));
    lines
}

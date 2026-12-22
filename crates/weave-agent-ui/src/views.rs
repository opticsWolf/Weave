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
//! ## Live frames reach the docks through the body
//!
//! A dock is not handed a node; a body is. So the agent body records its
//! node's new `transcript` frames, `decisions` display and state in a
//! per-window, per-namespace buffer ([`Live`]); the docks of that namespace
//! drain it when they build, and resync over RPC (`history.page`,
//! `decision.list`, `run.list`) when they bind. The transcript and composer
//! follow the agent node whose frames moved last (the *focus*).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::gpui::{Context, Entity, Subscription, WeakEntity};
use gpui_kit::{AnyElement, App, SharedString, Window, WindowId, div, prelude::*, px};
use lace_widgets::agent::{
    ChunkRequest, ComposerEvent, Decision, DecisionCard, PromptComposer, Submission, TranscriptEvent,
    TranscriptView,
};
use lace_widgets::controls::PushButton;
use lace_widgets::views::{Column, Delegate, ItemModel, ItemView, Mode, ModelEvent, Value};
use serde_json::Value as J;
use weave_contracts::agent_ui::{
    self, DecisionList, DecisionListParams, DecisionResolve, GrantKind, GrantList, GrantListParams, GrantSet,
    Method, PromptCancel, RunActionParams, RunList, RunListParams, Submitted, Surface, Verdict,
};
use weave_gpui_ext::{
    BodyCtx, BodyPlacement, BodyRenderer, CallGuard, CancelToken, DockCtx, DockExtension, DockSide,
    ExtensionHost, ExtensionRegistry, render_unknown_dock_fallback,
};
use weave_view::NodeView;

use crate::client::{ClientError, decode_blob_response, decode_history_page};
use crate::state::{
    self, AgentBodyState, DecisionsState, RunQueueState, SUBMIT_MODES, outcome_label, run_state_label,
    submit_mode_label,
};
use crate::surfaces::{Placement, ReportLine, SurfacePlan};
use crate::transcript::{Scrollback, TranscriptBinding, ViewSink};

// ---------------------------------------------------------------- identity

/// Maximum number of recent live stream frames kept per node in [`Live`].
/// Older frames are dropped once delivered to `TranscriptBinding`, keeping
/// thread-local memory bounded on very long runs.
pub const MAX_LIVE_FRAMES: usize = 2_048;

/// What an agent body last saw of its node, for the docks of its namespace.
#[derive(Clone, Debug, Default)]
pub struct LiveNode {
    /// Recent `(port, value)` frames of the current run (capped at [`MAX_LIVE_FRAMES`]).
    pub streams: Vec<(String, J)>,
    /// Total frames already evicted from the front of `streams` in this run.
    pub stream_base: usize,
    /// Total frames seen in the current run (`stream_base + streams.len()`).
    pub total_frames: usize,
    /// Bumped whenever a run reset is detected (shrink, changed head or tail).
    pub run_epoch: u64,
    first_frame: Option<(String, J)>,
    last_frame: Option<(String, J)>,
    /// The node's `decisions` display, if any.
    pub decisions: Option<J>,
    pub state: String,
}

/// The live buffer of one namespace in one window.
#[derive(Clone, Debug, Default)]
pub struct Live {
    pub nodes: BTreeMap<String, LiveNode>,
    /// The agent node whose frames moved last.
    pub focus: Option<String>,
    /// Bumped when a node's state changes (the run queue re-reads).
    pub generation: u64,
}

impl Live {
    /// Record what a body (or a host event pump) sees of *node*. Returns
    /// whether anything changed.
    pub fn observe(
        &mut self,
        uid: &str,
        state: &str,
        streams: &[(String, J)],
        displays: &BTreeMap<String, J>,
    ) -> bool {
        let node = self.nodes.entry(uid.to_string()).or_default();
        let mut changed = false;
        let reset = streams.len() < node.total_frames
            || node.first_frame.as_ref().is_some_and(|first| streams.first().is_some_and(|cur| cur != first))
            || (streams.len() == node.total_frames
                && !streams.is_empty()
                && node.last_frame.as_ref() != streams.last());
        if reset {
            node.streams.clear();
            node.stream_base = 0;
            node.total_frames = 0;
            node.run_epoch += 1;
            node.first_frame = streams.first().cloned();
            node.last_frame = None;
            changed = true;
        }
        if streams.len() > node.total_frames {
            if node.first_frame.is_none() {
                node.first_frame = streams.first().cloned();
            }
            node.streams.extend_from_slice(&streams[node.total_frames..]);
            node.total_frames = streams.len();
            node.last_frame = streams.last().cloned();
            if node.streams.len() > MAX_LIVE_FRAMES {
                let drop = node.streams.len() - MAX_LIVE_FRAMES;
                node.streams.drain(..drop);
                node.stream_base += drop;
            }
            changed = true;
            self.focus = Some(uid.to_string());
        }
        let decisions = displays.get(agent_ui::DECISIONS_DISPLAY);
        if node.decisions.as_ref() != decisions {
            node.decisions = decisions.cloned();
            changed = true;
        }
        if node.state != state {
            node.state = state.to_string();
            self.generation += 1;
            changed = true;
        }
        if self.focus.is_none() {
            self.focus = Some(uid.to_string());
        }
        changed
    }

    /// Record a `<namespace>.decisions` event even when no `agent_body` is
    /// rendered for *event.uid*.
    pub fn observe_decisions(&mut self, event: &weave_contracts::agent_ui::DecisionsEvent) -> bool {
        let node = self.nodes.entry(event.uid.clone()).or_default();
        let value = serde_json::to_value(event).ok();
        if node.decisions != value {
            node.decisions = value;
            self.generation += 1;
            if self.focus.is_none() {
                self.focus = Some(event.uid.clone());
            }
            return true;
        }
        false
    }

    /// The focused node and its frames.
    pub fn focused(&self) -> Option<(&str, &LiveNode)> {
        let uid = self.focus.as_deref()?;
        self.nodes.get(uid).map(|n| (uid, n))
    }
}

thread_local! {
    static LIVE: RefCell<BTreeMap<String, Live>> = const { RefCell::new(BTreeMap::new()) };
    static BODIES: RefCell<BTreeMap<String, (BodySig, AgentBodyState)>> = const { RefCell::new(BTreeMap::new()) };
    static TRANSCRIPTS: RefCell<BTreeMap<String, Entity<TranscriptPanel>>> = const { RefCell::new(BTreeMap::new()) };
    static COMPOSERS: RefCell<BTreeMap<String, Entity<ComposerPanel>>> = const { RefCell::new(BTreeMap::new()) };
    static DECISIONS: RefCell<BTreeMap<String, Entity<DecisionsPanel>>> = const { RefCell::new(BTreeMap::new()) };
    static QUEUES: RefCell<BTreeMap<String, Entity<RunQueuePanel>>> = const { RefCell::new(BTreeMap::new()) };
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
    );
    drop(drained);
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
    div().px(px(6.0)).text_xs().text_color(cx.theme().muted_foreground).child(text.into()).into_any_element()
}

fn header(title: impl Into<SharedString>, cx: &App) -> gpui_kit::gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .px(px(6.0))
        .py(px(4.0))
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(title.into())
}

// ---------------------------------------------------------------- transcript

/// The `transcript` dock: Lace's transcript over a [`TranscriptBinding`].
pub struct TranscriptPanel {
    host: Rc<dyn ExtensionHost>,
    namespace: String,
    view: Entity<TranscriptView>,
    binding: Option<TranscriptBinding>,
    pending_page: Option<CallGuard>,
    pending_chunks: BTreeMap<lace_widgets::agent::EntryId, CallGuard>,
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
        let subscription = cx.subscribe(&view, |this, view, event: &TranscriptEvent, cx| {
            if let TranscriptEvent::FetchChunk(request) = event {
                this.fetch(view, request.clone(), cx);
            }
        });
        TranscriptPanel {
            host,
            namespace: namespace.into(),
            view,
            binding: None,
            pending_page: None,
            pending_chunks: BTreeMap::new(),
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
        if self.binding.as_ref().map(|b| b.uid.as_str()) != Some(uid) {
            self.pending_page = None;
            self.pending_chunks.clear();
            self.view.update(cx, |v, cx| v.clear(cx));
            self.binding = Some(TranscriptBinding::new(uid));
            self.error = None;
            self.load_older(cx);
        }
        let Some(binding) = self.binding.as_mut() else { return };
        self.view.update(cx, |v, cx| {
            binding.apply_stream_window(epoch, base, streams, &mut ViewSink { view: v, cx });
        });
    }

    /// Page in the next older entries asynchronously.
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
                this.pending_page = None;
                if this.binding.as_ref().map(|b| b.uid.as_str()) != Some(uid.as_str()) {
                    return;
                }
                match res.and_then(|v| decode_history_page(&this.namespace, v)) {
                    Ok(page) => {
                        if let Some(binding) = this.binding.as_mut() {
                            this.view.update(cx, |v, cx| {
                                binding.apply_page(&page, &mut ViewSink { view: v, cx });
                            });
                        }
                        this.error = None;
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            },
        );
        self.pending_page = Some(guard);
    }
}

impl Render for TranscriptPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match &self.binding {
            Some(b) => format!("Transcript — {}", b.uid),
            None => "Transcript — no agent node yet".to_string(),
        };
        let more = self.binding.as_ref().is_some_and(|b| !matches!(b.scrollback(), Scrollback::Start));
        let weak = cx.weak_entity();
        let mut head = header(title, cx);
        if more {
            head = head.child(PushButton::new("agent-ui-load-older", "Load older").on_click(move |_, cx| {
                let _ = weak.update(cx, |p, cx| p.load_older(cx));
            }));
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

/// The `composer` dock: Lace's prompt composer on `prompt.submit` /
/// `prompt.cancel`, for the focused agent node.
pub struct ComposerPanel {
    host: Rc<dyn ExtensionHost>,
    namespace: String,
    uid: Option<String>,
    composer: Entity<PromptComposer>,
    running: bool,
    /// A soft stop was sent this run; the next cancel forces.
    cancelled: bool,
    pending_submit: Option<CallGuard>,
    pending_trigger: Option<CallGuard>,
    pending_cancel: Option<CallGuard>,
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
        });
        let subscription = cx.subscribe(&composer, |this, _, event: &ComposerEvent, cx| match event {
            ComposerEvent::Submit(submission) => this.submit(submission, cx),
            ComposerEvent::Cancel => this.cancel(cx),
            _ => {}
        });
        ComposerPanel {
            host,
            namespace: namespace.into(),
            uid: None,
            composer,
            running: false,
            cancelled: false,
            pending_submit: None,
            pending_trigger: None,
            pending_cancel: None,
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

    fn submit(&mut self, submission: &Submission, cx: &mut Context<Self>) {
        let Some(uid) = self.uid.clone() else {
            self.status = Some("No agent node to send to.".into());
            cx.notify();
            return;
        };
        let params = state::prompt_for(&uid, submission);
        let Ok(json_params) = encode_params(&self.namespace, Method::PromptSubmit, &params) else { return };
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
                        match (done.run, done.queued) {
                            (_, Some(item)) => this.status = Some(format!("Queued ({item}).")),
                            (Some(run), None) => this.status = Some(format!("Started {run}.")),
                            (None, None) => {
                                // Silk H1: when `prompt.submit` returns no active
                                // run or queue item, ask the host to start the node.
                                this.status = Some("Sent.".into());
                                let trigger = spawn_control_raw(
                                    &this.host,
                                    None,
                                    "node.trigger".into(),
                                    serde_json::json!({ "uid": uid }),
                                    cx,
                                    |this, trigger_res, cx| {
                                        this.pending_trigger = None;
                                        if let Err(e) = trigger_res {
                                            this.status = Some(e.to_string());
                                            cx.notify();
                                        }
                                    },
                                );
                                this.pending_trigger = Some(trigger);
                            }
                        }
                    }
                    Err(e) => this.status = Some(e.to_string()),
                }
                cx.notify();
            },
        );
        self.pending_submit = Some(guard);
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
                this.status = Some(match res {
                    Ok(_) if force => {
                        this.cancelled = true;
                        "Force stop sent.".into()
                    }
                    Ok(_) => {
                        this.cancelled = true;
                        "Stop sent (cancel again to force).".into()
                    }
                    Err(e) => e.to_string(),
                });
                cx.notify();
            },
        );
        self.pending_cancel = Some(guard);
    }
}

impl Render for ComposerPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match &self.uid {
            Some(uid) => format!("Prompt — {uid}"),
            None => "Prompt — no agent node yet".into(),
        };
        let mut head = header(title, cx);
        if self.running {
            let weak = cx.weak_entity();
            let label = if self.cancelled { "Force stop" } else { "Stop" };
            head = head.child(PushButton::new("agent-ui-composer-stop", label).on_click(move |_, cx| {
                let _ = weak.update(cx, |p, cx| p.cancel(cx));
            }));
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .debug_selector(|| "agent-ui.composer".into())
            .child(head)
            .child(self.composer.clone())
            .children(self.status.clone().map(|s| muted_line(s, cx)))
    }
}

// ---------------------------------------------------------------- decisions

/// The `decisions` dock: one Lace decision card per pending decision.
pub struct DecisionsPanel {
    host: Rc<dyn ExtensionHost>,
    namespace: String,
    state: DecisionsState,
    bound: bool,
    pending_list: Option<CallGuard>,
    pending_resolve: Option<CallGuard>,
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

impl DecisionsPanel {
    pub fn new(host: Rc<dyn ExtensionHost>, namespace: impl Into<String>) -> Self {
        DecisionsPanel {
            host,
            namespace: namespace.into(),
            state: DecisionsState::default(),
            bound: false,
            pending_list: None,
            pending_resolve: None,
            seen: BTreeMap::new(),
            error: None,
        }
    }

    pub fn state(&self) -> &DecisionsState {
        &self.state
    }

    /// Bind with one async `decision.list`, then apply every node's changed
    /// `decisions` display (pruning stale entries when nodes disappear or
    /// their `decisions` display clears).
    pub fn sync(&mut self, live: &Live, cx: &mut Context<Self>) {
        if !self.bound && self.pending_list.is_none() {
            self.refresh(cx);
        }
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
            cx.notify();
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Ok(json_params) =
            encode_params(&self.namespace, Method::DecisionList, &DecisionListParams::default())
        else {
            return;
        };
        let guard =
            spawn_rpc(&self.host, &self.namespace, Method::DecisionList, json_params, cx, |this, res, cx| {
                this.pending_list = None;
                match res.and_then(|v| decode_as::<DecisionList>(&this.namespace, Method::DecisionList, v)) {
                    Ok(list) => {
                        this.bound = true;
                        this.state.replace_all(list.decisions);
                        this.error = None;
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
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
}

impl Render for DecisionsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let weak: WeakEntity<Self> = cx.weak_entity();
        let cards: Vec<AnyElement> = self
            .state
            .pending()
            .map(|request| {
                let id = request.id.clone();
                let weak = weak.clone();
                DecisionCard::new(
                    SharedString::from(format!("agent-ui-decision-{id}")),
                    state::card_request(request),
                )
                .allow_always(true)
                .resolved(self.state.resolved.get(&id).copied().map(decision_of))
                .on_decide(move |decision, _, cx| {
                    let id = id.clone();
                    let _ = weak.update(cx, |p, cx| p.resolve(&id, state::verdict(decision), cx));
                })
                .into_any_element()
            })
            .collect();
        let empty = cards.is_empty();
        div()
            .id("agent-ui-decisions")
            .debug_selector(|| "agent-ui.decisions".into())
            .flex()
            .flex_col()
            .gap(px(6.0))
            .size_full()
            .overflow_y_scroll()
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
    generation: Option<u64>,
    pending_runs: Option<CallGuard>,
    pending_grants: Option<CallGuard>,
    pending_action: Option<CallGuard>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

const RUN_HEADERS: [&str; 6] = ["Agent", "State", "Outcome", "Queue", "Workers", ""];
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
            ItemView::new(&runs, Mode::Table, cx).header(true).column(0, Column::stretch()).column(
                5,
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
            generation: None,
            pending_runs: None,
            pending_grants: None,
            pending_action: None,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn state(&self) -> &RunQueueState {
        &self.state
    }

    /// Re-read asynchronously when a node's state moved since the last read.
    /// Does not latch `generation` until `run.list` succeeds, so transient
    /// errors retry cleanly on the next sync.
    pub fn sync(&mut self, live: &Live, cx: &mut Context<Self>) {
        if self.generation == Some(live.generation) || self.pending_runs.is_some() {
            return;
        }
        if live.focus.is_some() {
            self.state.focus = live.focus.clone();
        }
        self.refresh_for(Some(live.generation), cx);
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_for(None, cx);
    }

    fn refresh_for(&mut self, target_generation: Option<u64>, cx: &mut Context<Self>) {
        let Ok(json_params) = encode_params(&self.namespace, Method::RunList, &RunListParams::default())
        else {
            return;
        };
        let guard =
            spawn_rpc(&self.host, &self.namespace, Method::RunList, json_params, cx, move |this, res, cx| {
                this.pending_runs = None;
                match res.and_then(|v| decode_as::<RunList>(&this.namespace, Method::RunList, v)) {
                    Ok(list) => {
                        if let Some(generation) = target_generation {
                            this.generation = Some(generation);
                        }
                        this.state.runs = list.runs;
                        if this
                            .state
                            .focus
                            .as_ref()
                            .is_none_or(|f| !this.state.runs.iter().any(|r| &r.uid == f))
                        {
                            this.state.focus = this.state.runs.first().map(|r| r.uid.clone());
                        }
                        this.refresh_grants(cx);
                        this.finish(Ok(()), cx);
                    }
                    Err(e) => this.finish(Err(e), cx),
                }
            });
        self.pending_runs = Some(guard);
    }

    fn refresh_grants(&mut self, cx: &mut Context<Self>) {
        let params = GrantListParams { uid: self.state.focus.clone() };
        let Ok(json_params) = encode_params(&self.namespace, Method::GrantList, &params) else { return };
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
        let (runs, grants) = (self.state.runs.len(), self.state.grants.len());
        self.runs.update(cx, |m, cx| {
            m.reset_rows(runs);
            cx.notify();
        });
        self.grants.update(cx, |m, cx| {
            m.reset_rows(grants);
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
                let label =
                    if r.label.is_empty() { r.uid.clone() } else { format!("{} ({})", r.label, r.uid) };
                vec![
                    Value::from(label.as_str()),
                    Value::from(run_state_label(r.state)),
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.weak_entity();
        let focus = self.state.focus.clone().unwrap_or_else(|| "—".into());
        div()
            .flex()
            .flex_col()
            .size_full()
            .debug_selector(|| "agent-ui.run_queue".into())
            .child(header(format!("Runs — {}", self.state.runs.len()), cx).child(
                PushButton::new("agent-ui-runs-refresh", "Refresh").on_click(move |_, cx| {
                    let _ = weak.update(cx, |p, cx| p.refresh(cx));
                }),
            ))
            .children(self.error.clone().map(|e| muted_line(e, cx)))
            .child(div().flex_1().min_h(px(80.0)).child(self.runs_view.clone()))
            .child(header(format!("Access — {focus}"), cx))
            .child(div().flex_1().min_h(px(80.0)).child(self.grants_view.clone()))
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

    fn build(&self, ctx: &DockCtx, window: &mut Window, cx: &mut App) -> AnyElement {
        let Some(surface) = self.surface else {
            return render_unknown_dock_fallback(
                &self.id,
                cx.theme().muted_foreground,
                &format!("agent-ui:{}", self.id),
            );
        };
        let key = view_key(window, &self.id);
        let live = live_for(window.window_handle().window_id(), &self.namespace);
        let ns = self.namespace.clone();
        match surface {
            Surface::Transcript => {
                let panel =
                    cached(&TRANSCRIPTS, &key, || cx.new(|cx| TranscriptPanel::new(ctx.host(), ns, cx)));
                if let Some((uid, node)) = live.focused() {
                    panel.update(cx, |p, cx| {
                        p.sync_window(uid, node.run_epoch, node.stream_base, &node.streams, cx)
                    });
                }
                panel.into_any_element()
            }
            Surface::Composer => {
                let panel =
                    cached(&COMPOSERS, &key, || cx.new(|cx| ComposerPanel::new(ctx.host(), ns, window, cx)));
                let focus = live.focused().map(|(uid, node)| (uid.to_string(), is_running(&node.state)));
                panel.update(cx, |p, cx| match &focus {
                    Some((uid, running)) => p.sync(Some(uid), *running, cx),
                    None => p.sync(None, false, cx),
                });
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

fn is_running(state: &str) -> bool {
    matches!(state, "computing" | "running" | "queued")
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

    pub const PREFERRED_HEIGHT: f64 = 96.0;
    pub const PREFERRED_WIDTH: f64 = 260.0;
}

/// The body state of *node*, recomputed only when its frames, state,
/// progress or decisions moved.
fn body_state(key: &str, node: &NodeView, ctx: &BodyCtx) -> AgentBodyState {
    let streams = ctx.streams();
    let sig = BodySig {
        frames: streams.len(),
        first: streams.first().cloned(),
        last: streams.last().cloned(),
        state: node.state.clone(),
        progress: ctx.progress(),
        decisions: ctx.displays().get(agent_ui::DECISIONS_DISPLAY).cloned(),
    };
    if let Some(state) =
        BODIES.with(|c| c.borrow().get(key).filter(|(s, _)| *s == sig).map(|(_, b)| b.clone()))
    {
        return state;
    }
    let state = AgentBodyState::from_node(&node.state, ctx.progress(), ctx.streams(), ctx.displays());
    BODIES.with(|c| c.borrow_mut().insert(key.to_string(), (sig, state.clone())));
    state
}

impl BodyRenderer for AgentBodyRenderer {
    fn node_kind(&self) -> &str {
        &self.kind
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
        with_live(&window_key(window_id, &self.namespace), |live| {
            live.observe(&uid, &ctx.node.state, ctx.streams(), ctx.displays())
        });
        let body = body_state(&view_key(window, &format!("{}/{uid}", self.namespace)), &ctx.node, ctx);
        let muted = cx.theme().muted_foreground;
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
            .child(div().text_xs().child(SharedString::from(body.status_line())))
            .when(!body.latest.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .max_h(px(48.0))
                        .overflow_hidden()
                        .child(SharedString::from(body.latest.clone())),
                )
            })
            .child(div().flex().gap(px(4.0)).children(actions))
            .into_any_element()
    }
}

// ---------------------------------------------------------------- registration

/// Register every plan's native docks and bodies, and the window-close hook
/// that prunes their views. Returns the load-report lines: each plan's own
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

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Silk's GPUI front end, wired into Weave (SILK_RUST_PLAN §17.1 item 4,
//! feature `gpui`).
//!
//! Two things and nothing else:
//!
//! * [`HostSilkBackend`] — `silk_gpui::SilkUiBackend` over Weave's
//!   [`ExtensionHost`]: every read and write is one `call_control("silk.…")` on
//!   the shell's own control client, so a Silk view never holds a run, a ledger
//!   or a pool (§5), and Weave needs no second protocol to draw it.
//! * [`register_extensions`] — silk-gpui's three bodies, six `x-silk.*` controls
//!   and two docks registered in an [`ExtensionRegistry`], which is all
//!   `weave-gpui`'s window needs to draw a Silk node.
//!
//! ## Reads and writes
//!
//! Writes are direct: `run_action`, `answer`, `revoke`, `stop_all` are one
//! control call each, and each wakes the subscribers (§16.1's `subscribe`).
//! Reads cannot be: `SilkUiBackend`'s read half takes `&App` and
//! `ExtensionHost::call_control` takes `&mut App`, and a shared borrow cannot be
//! upgraded. So a renderer — which *does* have the mutable borrow — calls
//! [`HostSilkBackend::refresh`] before it builds its view, and the trait's reads
//! serve that snapshot. A queue a body draws is the queue the last refresh saw;
//! nothing is ever invented.
//!
//! ## Where a view's identity lives
//!
//! A `BodyRenderer` and a `DockExtension` are registered once and asked for an
//! element every frame, so the entity behind a body or a dock is created once and
//! kept: per node uid for a body (two `silk.agent` nodes are two transcripts),
//! per node and field for a control (two tool trees are two trees), per dock id
//! for a dock. The maps are thread-locals, because GPUI is single-threaded and an
//! `Entity<T>` belongs to the `App` that made it — a `Send` bound on this crate's
//! registries would be a promise no GPUI host can keep.
//!
//! **The window drawing it is part of the key** ([`view_key`]). Two windows of
//! one `App` may show the same document — the same node uids — and an entity
//! cached per uid alone would be one window's view, backed by one window's host,
//! drawn in both: its `notify` would repaint the *other* window, which would
//! notify again, and the pair would never settle. That is a repaint loop at full
//! CPU in a live shell, and a `run_until_parked` that never returns in a test.
//!
//! A control is also only *told* what changed: `set_value` and `set_catalog` both
//! notify, so a control handed the same value every frame is a repaint loop on
//! its own ([`value_changed`], [`catalog_changed`]).
//!
//! The [`HostSilkBackend`] each view reads through is kept **with** it, under the
//! same key ([`backend_for`]). A view holds the backend it was made with, so the
//! `refresh` a renderer calls each frame must fill *that* one's snapshot: a fresh
//! backend per frame would fill a throwaway `Reads`, and the cached entity would
//! keep showing whatever the namespace answered when it was first built.
//!
//! Because those maps outlive one `App`, a process that builds more than one
//! (GPUI's `TestAppContext`, one per `#[gpui_kit::test]` on the same thread) must
//! clear them between apps: [`clear_cached_views`] does, and the tests call it.
//!
//! ## A closed window's views go with it
//!
//! A key names its window, so a window's entries can be taken as a group, and
//! they are: [`prune_window`] is registered as a window-close hook
//! ([`register_extensions`]), and `weave-gpui`'s window calls it when it closes.
//! Without that a shell keeps one window's worth of transcripts, control rows,
//! docks and backends for every window it ever opened — RAM that only the
//! process exit gave back.
//
//! ## Not here
//!
//! No `weave-gpui` dependency: this crate hands a registry its renderers and the
//! shell owns the window (`weave-gpui --features silk`). That is what keeps
//! `weave-silk`'s test binary free of a GUI stack, and the reason the `gpui`
//! feature is off by default.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::prelude::*;
use gpui_kit::{App, Entity, EventEmitter, Subscription, Window};
use serde::de::DeserializeOwned;
use serde_json::{Value as J, json};
use silk_gpui::agent_body::AgentBodyView;
use silk_gpui::backend::{
    Changed, Decision, DecisionId, DecisionRequest, GrantId, GrantRow, HookCatalogEntry, ParamCallback,
    PendingItem, PinId, PinRow, RunAction, SilkUiBackend, ToolCatalogView, UiError, WorkerItem,
};
use silk_gpui::controls::bands_table::BandsTable;
use silk_gpui::controls::hook_popover::HookPopover;
use silk_gpui::controls::model_picker::ModelPicker;
use silk_gpui::controls::preset_bar::PresetBar;
use silk_gpui::controls::tool_tree::ToolTree;
use silk_gpui::controls::toolchain_list::ToolchainList;
use silk_gpui::docks::decision_inbox::DecisionInboxDock;
use silk_gpui::docks::grant_manager::GrantManagerDock;
use silk_gpui::prompt_composer::PromptComposer;
use weave_gpui_ext::{
    BodyCtx, BodyPlacement, BodyRenderer, ControlRenderer, DockCtx, DockExtension, DockSide, ExtensionHost,
    ExtensionRegistry, FieldCtx,
};
use weave_view::geometry::RowSize;
use weave_view::{Field, NodeView};

/// The kind of a Silk agent node.
pub const AGENT: &str = "silk.agent";
/// The kind of a Silk orchestrator node.
pub const ORCHESTRATOR: &str = "silk.orchestrator";
/// The kind of a Silk prompt node.
pub const PROMPT: &str = "silk.prompt";

/// The `x-silk.tool_tree` control kind.
pub const TOOL_TREE: &str = "x-silk.tool_tree";
/// The `x-silk.hooks` control kind.
pub const HOOKS: &str = "x-silk.hooks";
/// The `x-silk.preset` control kind.
pub const PRESET: &str = "x-silk.preset";
/// The `x-silk.toolchains` control kind.
pub const TOOLCHAINS: &str = "x-silk.toolchains";
/// The `x-silk.bands` control kind.
pub const BANDS: &str = "x-silk.bands";
/// The `x-silk.model_picker` control kind.
pub const MODELS: &str = "x-silk.model_picker";

/// `silk.decision_inbox`.
pub const DECISION_INBOX: &str = "silk.decision_inbox";
/// `silk.grant_manager`.
pub const GRANT_MANAGER: &str = "silk.grant_manager";

/// How often the trait's read half may refresh its snapshot: a body polls its
/// queue once a frame, and a run's *stream* arrives as frames (§17.2), not from
/// here — so 10 Hz keeps a form current without a control call per paint.
pub const REFRESH_EVERY: Duration = Duration::from_millis(100);

/// What a read last answered, for the calls that cannot ask.
#[derive(Default)]
struct Reads {
    queues: BTreeMap<String, (Vec<PendingItem>, Vec<WorkerItem>)>,
    decisions: Vec<DecisionRequest>,
    grants: Vec<GrantRow>,
    pins: Vec<PinRow>,
    catalogs: BTreeMap<String, ToolCatalogView>,
    hooks: Vec<HookCatalogEntry>,
    /// When the snapshot was last filled; `None` once a write invalidated it.
    refreshed: Option<Instant>,
}

/// What [`HostSilkBackend::subscribe`] listens to.
struct SilkEvents;

impl EventEmitter<Changed> for SilkEvents {}

/// `silk_gpui::SilkUiBackend` over Weave's [`ExtensionHost`].
///
/// Every method is one `silk.*` control call — the writes as they come, the reads
/// through the snapshot [`HostSilkBackend::refresh`] fills — and every write
/// wakes the subscribers, which is what makes a dock repaint when a decision
/// arrives.
pub struct HostSilkBackend {
    host: Rc<dyn ExtensionHost>,
    events: Entity<SilkEvents>,
    reads: Rc<RefCell<Reads>>,
}

impl HostSilkBackend {
    /// A backend over *host*, with its event emitter: `cx` must be a live `App`
    /// (a `TestAppContext`'s, in a test).
    pub fn new(host: Rc<dyn ExtensionHost>, cx: &mut App) -> Self {
        HostSilkBackend {
            host,
            events: cx.new(|_| SilkEvents),
            reads: Rc::new(RefCell::new(Reads::default())),
        }
    }

    /// This backend as the seam wants it.
    pub fn shared(host: Rc<dyn ExtensionHost>, cx: &mut App) -> Rc<Self> {
        Rc::new(HostSilkBackend::new(host, cx))
    }

    /// One control call, with a refusal as the view's own error.
    fn call(&self, method: &str, params: J, cx: &mut App) -> Result<J, UiError> {
        self.host.call_control(method, params, cx).map_err(|error| UiError::Refused(error.message))
    }

    /// One control call whose answer is a list of rows.
    fn rows<T: DeserializeOwned>(&self, method: &str, params: J, cx: &mut App) -> Result<Vec<T>, UiError> {
        let answer = self.call(method, params, cx)?;
        let rows: Vec<J> = match answer {
            J::Array(rows) => rows,
            J::Null => Vec::new(),
            one => vec![one],
        };
        Ok(rows.iter().filter_map(|row| serde_json::from_value(row.clone()).ok()).collect())
    }

    /// One call whose failure a read does not report: a form that cannot answer
    /// shows nothing rather than an error, because a closed body or a session
    /// that has gone away is not a person's problem.
    fn rows_or_empty<T: DeserializeOwned>(&self, method: &str, params: J, cx: &mut App) -> Vec<T> {
        self.rows(method, params, cx).unwrap_or_default()
    }

    /// A write happened: everybody showing it repaints, and the next read asks
    /// the runtime rather than the last snapshot.
    fn changed(&self, cx: &mut App) {
        self.reads.borrow_mut().refreshed = None;
        let events = self.events.clone();
        events.update(cx, |_, cx| cx.emit(Changed));
    }

    /// Fill the snapshot a read serves, at most once per [`REFRESH_EVERY`] until
    /// a write invalidates it. *uid* is the node a body or a control is drawn
    /// for, when one is.
    pub fn refresh(&self, uid: Option<&str>, cx: &mut App) {
        let stale = self.reads.borrow().refreshed.is_none_or(|last| last.elapsed() >= REFRESH_EVERY);
        if !stale {
            return;
        }
        let decisions = self.rows_or_empty("silk.decisions.list", json!({}), cx);
        let grants = self.rows_or_empty("silk.grants.list", json!({}), cx);
        let pins = self.rows_or_empty("silk.pins.list", json!({}), cx);
        let hooks = self.rows_or_empty("silk.catalog.hooks", json!({}), cx);
        let mut queue = None;
        let mut catalog = None;
        if let Some(uid) = uid {
            if let Ok(answer) = self.call("silk.queue", json!({"uid": uid}), cx) {
                queue = Some((rows_of(answer.get("pending")), rows_of(answer.get("children"))));
            }
            catalog =
                self.rows("silk.catalog.tools", json!({"uid": uid}), cx).ok().and_then(|mut rows| rows.pop());
        }
        let mut reads = self.reads.borrow_mut();
        reads.decisions = decisions;
        reads.grants = grants;
        reads.pins = pins;
        reads.hooks = hooks;
        if let Some(uid) = uid {
            if let Some(queue) = queue {
                reads.queues.insert(uid.to_string(), queue);
            }
            if let Some(catalog) = catalog {
                reads.catalogs.insert(uid.to_string(), catalog);
            }
        }
        reads.refreshed = Some(Instant::now());
    }

    /// `{ok: bool}` — the namespace's answer to a write that may name something
    /// gone, which a dock shows as a row that is no longer there.
    fn ok_or_gone(&self, answer: &J, kind: &'static str, id: &str) -> Result<(), UiError> {
        match answer.get("ok").and_then(J::as_bool) {
            Some(true) => Ok(()),
            _ => match answer.get("reason").and_then(J::as_str) {
                Some(reason) => Err(UiError::Refused(reason.to_string())),
                None => Err(UiError::gone(kind, id)),
            },
        }
    }

    // ── the reads, with the mutable borrow a control call needs ───────────

    /// *uid*'s pending items, in order.
    pub fn queue_now(&self, uid: &str, cx: &mut App) -> Vec<PendingItem> {
        match self.call("silk.queue", json!({"uid": uid}), cx) {
            Ok(answer) => rows_of(answer.get("pending")),
            Err(_) => Vec::new(),
        }
    }

    /// *uid*'s orchestrator workers, from `silk.queue`'s `children`.
    pub fn workers_now(&self, uid: &str, cx: &mut App) -> Vec<WorkerItem> {
        match self.call("silk.queue", json!({"uid": uid}), cx) {
            Ok(answer) => rows_of(answer.get("children")),
            Err(_) => Vec::new(),
        }
    }

    /// Every open decision, across every graph (D59's inbox).
    pub fn decisions_now(&self, cx: &mut App) -> Vec<DecisionRequest> {
        self.rows_or_empty("silk.decisions.list", json!({}), cx)
    }

    /// Every standing grant.
    pub fn grants_now(&self, cx: &mut App) -> Vec<GrantRow> {
        self.rows_or_empty("silk.grants.list", json!({}), cx)
    }

    /// Every build pin.
    pub fn pins_now(&self, cx: &mut App) -> Vec<PinRow> {
        self.rows_or_empty("silk.pins.list", json!({}), cx)
    }

    /// *uid*'s tool catalog, for `x-silk.tool_tree`.
    pub fn tool_catalog_now(&self, uid: &str, cx: &mut App) -> ToolCatalogView {
        self.rows_or_empty("silk.catalog.tools", json!({"uid": uid}), cx).pop().unwrap_or_default()
    }

    /// Every hook, for `x-silk.hooks`.
    pub fn hook_catalog_now(&self, cx: &mut App) -> Vec<HookCatalogEntry> {
        self.rows_or_empty("silk.catalog.hooks", json!({}), cx)
    }
}

impl SilkUiBackend for HostSilkBackend {
    fn run_action(&self, uid: &str, action: RunAction, cx: &mut App) -> Result<(), UiError> {
        // `RunAction`'s own JSON is `{"action": …}`, which is exactly what
        // `silk.run_action` takes; the uid joins it.
        let mut params = serde_json::to_value(&action)
            .map_err(|error| UiError::Refused(format!("{action:?}: {error}")))?;
        params["uid"] = json!(uid);
        self.call("silk.run_action", params, cx)?;
        self.changed(cx);
        Ok(())
    }

    /// The queue the last [`HostSilkBackend::refresh`] read
    /// ([`HostSilkBackend::queue_now`] when a `&mut App` is at hand).
    fn queue(&self, uid: &str, _cx: &App) -> Vec<PendingItem> {
        self.reads.borrow().queues.get(uid).map(|(pending, _)| pending.clone()).unwrap_or_default()
    }

    fn workers(&self, uid: &str, _cx: &App) -> Vec<WorkerItem> {
        self.reads.borrow().queues.get(uid).map(|(_, children)| children.clone()).unwrap_or_default()
    }

    fn decisions(&self, _cx: &App) -> Vec<DecisionRequest> {
        self.reads.borrow().decisions.clone()
    }

    fn answer(&self, id: DecisionId, decision: Decision, cx: &mut App) -> Result<(), UiError> {
        let answer = self.call(
            "silk.decisions.answer",
            json!({"request_id": id.as_str(), "decision": decision.kind()}),
            cx,
        )?;
        let gone = self.ok_or_gone(&answer, "decision", id.as_str());
        self.changed(cx);
        gone
    }

    fn grants(&self, _cx: &App) -> Vec<GrantRow> {
        self.reads.borrow().grants.clone()
    }

    fn revoke(&self, id: GrantId, cx: &mut App) {
        if self.call("silk.grants.revoke", json!({"id": id.as_str()}), cx).is_ok() {
            self.changed(cx);
        }
    }

    fn pins(&self, _cx: &App) -> Vec<PinRow> {
        self.reads.borrow().pins.clone()
    }

    fn revoke_pin(&self, id: PinId, cx: &mut App) {
        if self.call("silk.pins.revoke", json!({"id": id.as_str()}), cx).is_ok() {
            self.changed(cx);
        }
    }

    /// D71's human-only action, as a runtime can do it: re-approve the build the
    /// node's kind is pinned to. Replacing the node's kind is a document edit,
    /// which the shell makes; `silk.pins.promote` answers whether the build is
    /// approved, and a screen says the rest.
    fn promote_node(&self, uid: &str, cx: &mut App) -> Result<(), UiError> {
        let answer = self.call("silk.pins.promote", json!({"uid": uid}), cx)?;
        let promoted = self.ok_or_gone(&answer, "pin", uid);
        self.changed(cx);
        promoted
    }

    fn tool_catalog(&self, uid: &str, _cx: &App) -> ToolCatalogView {
        self.reads.borrow().catalogs.get(uid).cloned().unwrap_or_default()
    }

    fn hook_catalog(&self, _cx: &App) -> Vec<HookCatalogEntry> {
        self.reads.borrow().hooks.clone()
    }

    /// The inbox's click-to-focus: Weave's `view.focus`, which brings the node
    /// into view (§17.3).
    fn focus_node(&self, uid: &str, cx: &mut App) {
        let _ = self.host.call_control("view.focus", json!({"uid": uid}), cx);
    }

    fn stop_all(&self, cx: &mut App) -> Result<(), UiError> {
        self.call("silk.stop_all", json!({}), cx)?;
        self.changed(cx);
        Ok(())
    }

    fn subscribe(&self, cx: &mut App, f: Box<dyn Fn(&mut App)>) -> Subscription {
        cx.subscribe(&self.events, move |_, _: &Changed, cx| f(cx))
    }
}

/// One row or a list of them, as a `Vec<T>`: a host that answers one row for a
/// single-row call is read the same way as one that answers a list.
fn rows_of<T: DeserializeOwned>(value: Option<&J>) -> Vec<T> {
    match value {
        Some(J::Array(rows)) => {
            rows.iter().filter_map(|row| serde_json::from_value(row.clone()).ok()).collect()
        }
        Some(row) if !row.is_null() => {
            serde_json::from_value(row.clone()).map(|row| vec![row]).unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

// ── where a view's entity lives ──────────────────────────────────────────

thread_local! {
    static AGENTS: RefCell<BTreeMap<String, Entity<AgentBodyView>>> = const { RefCell::new(BTreeMap::new()) };
    static PROMPTS: RefCell<BTreeMap<String, Entity<PromptComposer>>> = const { RefCell::new(BTreeMap::new()) };
    static TOOL_TREES: RefCell<BTreeMap<String, Entity<ToolTree>>> = const { RefCell::new(BTreeMap::new()) };
    static HOOKS_LIST: RefCell<BTreeMap<String, Entity<HookPopover>>> = const { RefCell::new(BTreeMap::new()) };
    static PRESETS: RefCell<BTreeMap<String, Entity<PresetBar>>> = const { RefCell::new(BTreeMap::new()) };
    static TOOLCHAIN_VIEWS: RefCell<BTreeMap<String, Entity<ToolchainList>>> = const { RefCell::new(BTreeMap::new()) };
    static BAND_VIEWS: RefCell<BTreeMap<String, Entity<BandsTable>>> = const { RefCell::new(BTreeMap::new()) };
    static MODEL_VIEWS: RefCell<BTreeMap<String, Entity<ModelPicker>>> = const { RefCell::new(BTreeMap::new()) };
    static INBOXES: RefCell<BTreeMap<String, Entity<DecisionInboxDock>>> = const { RefCell::new(BTreeMap::new()) };
    static GRANTS: RefCell<BTreeMap<String, Entity<GrantManagerDock>>> = const { RefCell::new(BTreeMap::new()) };
    /// The backend each cached view reads through, under the view's own key: a
    /// view holds the one it was built with, so a frame's `refresh` must land on
    /// this one and not on a throwaway.
    static BACKENDS: RefCell<BTreeMap<String, Rc<HostSilkBackend>>> = const { RefCell::new(BTreeMap::new()) };
    /// The value each cached control was last handed, under the control's key:
    /// a frame that changes nothing calls nothing ([`value_changed`]).
    static APPLIED: RefCell<BTreeMap<String, J>> = const { RefCell::new(BTreeMap::new()) };
    /// The same, for a tool tree's catalog ([`catalog_changed`]).
    static APPLIED_CATALOGS: RefCell<BTreeMap<String, ToolCatalogView>> =
        const { RefCell::new(BTreeMap::new()) };
}

/// The key a view is cached under: the window drawing it, then its own key
/// (this module's note on identity).
///
/// Two windows of one `App` showing the same document name the same nodes, so a
/// key of the uid alone would hand the second window the first one's view and
/// backend — one window's view repainted by the other's frames, forever.
fn view_key(window: &Window, key: &str) -> String {
    format!("{}.{key}", window.window_handle().window_id().as_u64())
}

/// Every key of the window *window_id*, and no key of another window's: the
/// trailing dot is what keeps window `1`'s prefix (`"1."`) off the keys of
/// windows `10`, `11`, … ([`prune_window`]).
fn window_prefix(window_id: gpui_kit::WindowId) -> String {
    format!("{}.", window_id.as_u64())
}

/// Take every entry of *slot* whose key is under *prefix*, leaving the rest —
/// and hand the values back instead of dropping them.
///
/// The values are **not** dropped here on purpose. Dropping an `Entity<T>` or
/// an `Rc<HostSilkBackend>` runs `Drop`, and a `Drop` may reach back into these
/// caches (a host that prunes the window it belonged to, a control that reads
/// [`cached_views_for`]); a `borrow_mut` held across that would panic with
/// `BorrowMutError`. So the map is drained inside the borrow and the values
/// leave the `RefCell` in a `Vec`, which the caller drops once no borrow is
/// held.
fn drain_window<T: 'static>(
    slot: &'static std::thread::LocalKey<RefCell<BTreeMap<String, T>>>,
    prefix: &str,
) -> Vec<T> {
    slot.with(|cell| {
        let mut map = cell.borrow_mut();
        // `retain` cannot hand the values back, so the keys under the prefix
        // are collected first. A key's prefix is its window's, dot included,
        // so window `1`'s entries are not window `10`'s.
        let keys: Vec<String> = map.keys().filter(|key| key.starts_with(prefix)).cloned().collect();
        keys.into_iter().filter_map(|key| map.remove(&key)).collect()
    })
}

/// Forget every view, control value and backend cached for *window_id*: what a
/// host calls when that window closes.
///
/// A key is `"{window}.{key}"` ([`view_key`]), so a window's entries are the
/// ones under its own prefix ([`window_prefix`]) — all thirteen maps are
/// drained, and nothing of the window is left for the next frame or the next
/// window to find.
///
/// Takes a [`WindowId`](gpui_kit::WindowId) rather than a key prefix: a caller
/// cannot forget the separator and take windows `10` and `11` with window `1`.
///
/// Safe to call from a `Drop`: every value is dropped after all thirteen maps
/// have been drained and no `RefCell` borrow is held (see [`drain_window`]), so
/// a `Drop` that re-enters this module — pruning again, or reading
/// [`cached_views_for`] — meets no borrow.
///
/// Because `silk-gpui`'s subscriptions hold weak entity handles rather than
/// strong self-cycles, pruning a closed window releases the cached views,
/// backends, and `ExtensionHost` references cleanly.
pub fn prune_window(window_id: gpui_kit::WindowId) {
    let prefix = window_prefix(window_id);
    // Drained first, dropped last: see `drain_window`.
    let drained = (
        drain_window(&AGENTS, &prefix),
        drain_window(&PROMPTS, &prefix),
        drain_window(&TOOL_TREES, &prefix),
        drain_window(&HOOKS_LIST, &prefix),
        drain_window(&PRESETS, &prefix),
        drain_window(&TOOLCHAIN_VIEWS, &prefix),
        drain_window(&BAND_VIEWS, &prefix),
        drain_window(&MODEL_VIEWS, &prefix),
        drain_window(&INBOXES, &prefix),
        drain_window(&GRANTS, &prefix),
        drain_window(&BACKENDS, &prefix),
        drain_window(&APPLIED, &prefix),
        drain_window(&APPLIED_CATALOGS, &prefix),
    );
    drop(drained);
}

/// How many views, control values and backends a host has cached for
/// *window_id*, across all thirteen maps: more than zero while the window
/// draws, zero once [`prune_window`] has run for it (a test asks).
pub fn cached_views_for(window_id: gpui_kit::WindowId) -> usize {
    let prefix = window_prefix(window_id);
    fn count<T: 'static>(
        slot: &'static std::thread::LocalKey<RefCell<BTreeMap<String, T>>>,
        prefix: &str,
    ) -> usize {
        slot.with(|cell| cell.borrow().keys().filter(|key| key.starts_with(prefix)).count())
    }
    count(&AGENTS, &prefix)
        + count(&PROMPTS, &prefix)
        + count(&TOOL_TREES, &prefix)
        + count(&HOOKS_LIST, &prefix)
        + count(&PRESETS, &prefix)
        + count(&TOOLCHAIN_VIEWS, &prefix)
        + count(&BAND_VIEWS, &prefix)
        + count(&MODEL_VIEWS, &prefix)
        + count(&INBOXES, &prefix)
        + count(&GRANTS, &prefix)
        + count(&BACKENDS, &prefix)
        + count(&APPLIED, &prefix)
        + count(&APPLIED_CATALOGS, &prefix)
}

/// Whether *value* differs from the one the cache *slot* holds under *key* was
/// last handed, recording it either way.
///
/// `true` is "tell the view": `set_value` and `set_catalog` notify, and a
/// control notified every frame it is drawn is a repaint loop.
fn changed<T: Clone + PartialEq>(
    slot: &'static std::thread::LocalKey<RefCell<BTreeMap<String, T>>>,
    key: &str,
    value: &T,
) -> bool {
    slot.with(|cell| {
        let mut map = cell.borrow_mut();
        if map.get(key) == Some(value) {
            return false;
        }
        map.insert(key.to_string(), value.clone());
        true
    })
}

/// [`changed`] for a control's value: `set_value` notifies.
fn value_changed(key: &str, value: &J) -> bool {
    changed(&APPLIED, key, value)
}

/// [`changed`] for a tool tree's catalog: `set_catalog` notifies too.
fn catalog_changed(key: &str, catalog: &ToolCatalogView) -> bool {
    changed(&APPLIED_CATALOGS, key, catalog)
}

/// The backend cached under *key*, or the one *make* builds: one per body, per
/// control and per dock, for the life of the app.
///
/// This is the fix for a silent staleness: an `Entity<AgentBodyView>` keeps the
/// backend it was created with, so building a new one per frame meant
/// `refresh` filled a `Reads` nobody read and the cached view never updated.
fn backend_for(key: &str, make: impl FnOnce() -> Rc<HostSilkBackend>) -> Rc<HostSilkBackend> {
    BACKENDS.with(|cell| {
        let mut map = cell.borrow_mut();
        if let Some(backend) = map.get(key) {
            return backend.clone();
        }
        let backend = make();
        map.insert(key.to_string(), backend.clone());
        backend
    })
}

/// The key a backend is cached under: the view's own key, then which of the
/// three kinds of view it belongs to — a body, a control and a dock may name
/// the same node, and each reads through a backend of its own.
///
/// The window's id stays the *first* thing in the key, because it is the view
/// key's: a window's backends are under its prefix like every other cache's, and
/// [`prune_window`] takes them with the views they serve.
fn backend_key(key: &str, kind: &str) -> String {
    format!("{key}\u{0}{kind}")
}

/// Forget every cached view and backend: what a host that builds more than one
/// `App` in a process (GPUI's `TestAppContext`, one per test on the same thread)
/// calls between them, so no `Entity` from a released app is drawn again.
///
/// A live window never needs this: [`prune_window`] takes a closed window's
/// entries, and its app outlives its views.
pub fn clear_cached_views() {
    // An empty prefix is every key, and the drain's drop discipline is the same
    // one `prune_window` needs: no value goes while a map is borrowed.
    let drained = (
        drain_window(&AGENTS, ""),
        drain_window(&PROMPTS, ""),
        drain_window(&TOOL_TREES, ""),
        drain_window(&HOOKS_LIST, ""),
        drain_window(&PRESETS, ""),
        drain_window(&TOOLCHAIN_VIEWS, ""),
        drain_window(&BAND_VIEWS, ""),
        drain_window(&MODEL_VIEWS, ""),
        drain_window(&INBOXES, ""),
        drain_window(&GRANTS, ""),
        drain_window(&BACKENDS, ""),
        drain_window(&APPLIED, ""),
        drain_window(&APPLIED_CATALOGS, ""),
    );
    drop(drained);
}

/// How many views a host has cached, in all thirteen maps and for every window
/// (a test checks that pruning or clearing emptied them).
#[cfg(test)]
fn cached_views() -> usize {
    fn len<T: 'static>(slot: &'static std::thread::LocalKey<RefCell<BTreeMap<String, T>>>) -> usize {
        slot.with(|cell| cell.borrow().len())
    }
    len(&AGENTS)
        + len(&PROMPTS)
        + len(&TOOL_TREES)
        + len(&HOOKS_LIST)
        + len(&PRESETS)
        + len(&TOOLCHAIN_VIEWS)
        + len(&BAND_VIEWS)
        + len(&MODEL_VIEWS)
        + len(&INBOXES)
        + len(&GRANTS)
        + len(&BACKENDS)
        + len(&APPLIED)
        + len(&APPLIED_CATALOGS)
}

/// The entity cached under *key*, or the one *make* builds: a body keeps its
/// transcript, a control its caret, a dock its rows across frames.
fn cached<T: 'static>(
    slot: &'static std::thread::LocalKey<RefCell<BTreeMap<String, Entity<T>>>>,
    key: &str,
    make: impl FnOnce() -> Entity<T>,
) -> Entity<T> {
    cached_fresh(slot, key, make).0
}

/// [`cached`], saying whether it had to build the entity: one just built holds
/// what it was handed, so a control need not be told its own first value (and
/// must not be — the telling notifies, and a notify during a draw never parks).
fn cached_fresh<T: 'static>(
    slot: &'static std::thread::LocalKey<RefCell<BTreeMap<String, Entity<T>>>>,
    key: &str,
    make: impl FnOnce() -> Entity<T>,
) -> (Entity<T>, bool) {
    slot.with(|cell| {
        let mut map = cell.borrow_mut();
        if let Some(entity) = map.get(key) {
            return (entity.clone(), false);
        }
        let entity = make();
        map.insert(key.to_string(), entity.clone());
        (entity, true)
    })
}

/// What a control's row is cached under: one entity per node and field, so two
/// nodes' tool trees are two trees.
fn control_key(ctx: &FieldCtx) -> String {
    format!("{}\u{0}{}", ctx.uid, ctx.field.name.clone().unwrap_or_default())
}

/// The parameter callback a control writes through: what
/// [`FieldCtx::set_own_param`] does, as the `'static` closure the seam takes
/// (`ParamCallback` outlives the frame it was built in, so it carries the host
/// and the field's name rather than the context).
fn own_param(ctx: &FieldCtx) -> ParamCallback {
    let host = ctx.host();
    let uid = ctx.uid.clone();
    let name = ctx.field.name.clone().unwrap_or_default();
    // `ParamCallback` is an `Arc` because that is the seam §16.1 asks for, and
    // GPUI's `&mut App` is single-threaded, so the callback is not `Send`.
    #[allow(clippy::arc_with_non_send_sync)]
    Arc::new(move |value: J, cx: &mut App| {
        if !name.is_empty() {
            host.set_param(&uid, &name, value, cx);
        }
    })
}

/// A preset bar's names: the parameter's own `presets`, which is what a ToolBox
/// node saves.
fn presets(ctx: &FieldCtx) -> Vec<String> {
    ctx.value()
        .get("presets")
        .and_then(J::as_array)
        .map(|rows| rows.iter().filter_map(J::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

// ── bodies ───────────────────────────────────────────────────────────────

/// One of silk-gpui's bodies, as Weave's renderer.
pub struct SilkBodyRenderer {
    node_kind: &'static str,
    placement: BodyPlacement,
}

impl SilkBodyRenderer {
    /// The body of node kind *node_kind*, drawn *placement*.
    pub fn new(node_kind: &'static str, placement: BodyPlacement) -> Self {
        SilkBodyRenderer { node_kind, placement }
    }

    /// The agent body (`silk.agent`), below the form.
    pub fn agent() -> Self {
        SilkBodyRenderer::new(AGENT, BodyPlacement::BelowForm)
    }

    /// The orchestrator's body: the same view, its own transcript.
    pub fn orchestrator() -> Self {
        SilkBodyRenderer::new(ORCHESTRATOR, BodyPlacement::BelowForm)
    }

    /// The prompt composer (`silk.prompt`), filling the node.
    pub fn prompt() -> Self {
        SilkBodyRenderer::new(PROMPT, BodyPlacement::Full)
    }
}

impl BodyRenderer for SilkBodyRenderer {
    fn node_kind(&self) -> &str {
        self.node_kind
    }

    fn placement(&self) -> BodyPlacement {
        self.placement
    }

    fn preferred_height(&self, _node: &NodeView) -> f64 {
        if self.node_kind == PROMPT {
            PromptComposer::PREFERRED_HEIGHT
        } else {
            AgentBodyView::PREFERRED_HEIGHT
        }
    }

    fn preferred_width(&self, _node: &NodeView) -> f64 {
        if self.node_kind == PROMPT {
            PromptComposer::PREFERRED_WIDTH
        } else {
            AgentBodyView::PREFERRED_WIDTH
        }
    }

    fn build(&self, ctx: &BodyCtx, window: &mut Window, cx: &mut App) -> gpui_kit::AnyElement {
        silk_gpui::style::ensure(cx);
        let uid = ctx.node.uid.clone();
        // Per window and node: two windows showing the same document show two
        // transcripts of the same node, each reading its own window's session
        // (this module's note on identity).
        let key = view_key(window, &uid);
        // The backend the cached body already holds, so this frame's `refresh`
        // is the snapshot the body reads (see this module's note on identity).
        let backend = backend_for(&backend_key(&key, "body"), || HostSilkBackend::shared(ctx.host(), cx));
        backend.refresh(Some(&uid), cx);
        if self.node_kind == PROMPT {
            let composer = cached(&PROMPTS, &key, || {
                let backend = backend.clone();
                let uid = uid.clone();
                cx.new(|cx| PromptComposer::new(backend, uid, cx))
            });
            return composer.into_any_element();
        }
        let body: Entity<AgentBodyView> = cached(&AGENTS, &key, || {
            let backend = backend.clone();
            let uid = uid.clone();
            cx.new(|cx| AgentBodyView::new(backend, uid, cx))
        });
        body.into_any_element()
    }
}

// ── controls ─────────────────────────────────────────────────────────────

/// One of silk-gpui's six `x-silk.*` controls, as Weave's renderer.
pub struct SilkControlRenderer {
    kind: &'static str,
}

impl SilkControlRenderer {
    /// The control of `x-silk.*` kind *kind*.
    pub fn new(kind: &'static str) -> Self {
        SilkControlRenderer { kind }
    }

    /// The height and least width this control asks a node for, straight from
    /// `silk-gpui`'s own layout constants so renderer and canvas cannot drift.
    fn size(&self) -> (f64, f64) {
        match self.kind {
            TOOL_TREE => (ToolTree::PREFERRED_HEIGHT, ToolTree::PREFERRED_WIDTH),
            HOOKS => (HookPopover::PREFERRED_HEIGHT, HookPopover::PREFERRED_WIDTH),
            PRESET => (PresetBar::PREFERRED_HEIGHT, PresetBar::PREFERRED_WIDTH),
            TOOLCHAINS => (ToolchainList::PREFERRED_HEIGHT, ToolchainList::PREFERRED_WIDTH),
            BANDS => (BandsTable::PREFERRED_HEIGHT, BandsTable::PREFERRED_WIDTH),
            MODELS => (ModelPicker::PREFERRED_HEIGHT, ModelPicker::PREFERRED_WIDTH),
            _ => (0.0, 0.0),
        }
    }
}

impl ControlRenderer for SilkControlRenderer {
    fn kind(&self) -> &str {
        self.kind
    }

    fn row_size(&self, _field: &Field) -> RowSize {
        match self.kind {
            // A preset bar is a header, a chooser and a name box: a field row.
            PRESET => RowSize::Field,
            _ => RowSize::Tall,
        }
    }

    fn preferred_height(&self, _field: &Field) -> f64 {
        self.size().0
    }

    fn preferred_width(&self, _field: &Field) -> f64 {
        self.size().1
    }

    fn build(&self, ctx: &FieldCtx, window: &mut Window, cx: &mut App) -> gpui_kit::AnyElement {
        silk_gpui::style::ensure(cx);
        // Per window, node and field, as the view itself is cached: the tool
        // tree a person opened is the one whose snapshot this frame refills.
        let key = view_key(window, &control_key(ctx));
        let backend = backend_for(&backend_key(&key, "control"), || HostSilkBackend::shared(ctx.host(), cx));
        backend.refresh(Some(&ctx.uid), cx);
        let value = ctx.value().clone();
        let on_change = own_param(ctx);
        match self.kind {
            TOOL_TREE => {
                let catalog = backend.tool_catalog_now(&ctx.uid, cx);
                let (tree, built) = cached_fresh(&TOOL_TREES, &key, || {
                    let (value, on_change, catalog) = (value.clone(), on_change.clone(), catalog.clone());
                    cx.new(|cx| ToolTree::new(catalog, value, on_change, cx))
                });
                // A frame that changes neither the value nor the catalog says
                // nothing: one just built already holds both, and every telling
                // notifies (`set_catalog` and `set_value`), which during a draw
                // is a repaint loop.
                if built {
                    catalog_changed(&key, &catalog);
                    value_changed(&key, &value);
                } else {
                    // A catalog another window loaded since the last frame is
                    // the one the tree shows.
                    if catalog_changed(&key, &catalog) {
                        tree.update(cx, |tree, cx| tree.set_catalog(catalog, cx));
                    }
                    if value_changed(&key, &value) {
                        tree.update(cx, |tree, cx| tree.set_value(value, cx));
                    }
                }
                tree.into_any_element()
            }
            HOOKS => {
                let hooks = backend.hook_catalog_now(cx);
                let (popover, built) = cached_fresh(&HOOKS_LIST, &key, || {
                    let (value, on_change, hooks) = (value.clone(), on_change.clone(), hooks.clone());
                    cx.new(|cx| HookPopover::new(hooks, value, on_change, cx))
                });
                if built {
                    value_changed(&key, &value);
                } else if value_changed(&key, &value) {
                    popover.update(cx, |popover, cx| popover.set_value(value, cx));
                }
                popover.into_any_element()
            }
            PRESET => {
                let names = presets(ctx);
                let (bar, built) = cached_fresh(&PRESETS, &key, || {
                    let (value, on_change, names) = (value.clone(), on_change.clone(), names.clone());
                    cx.new(|cx| PresetBar::new(names, value, on_change, cx))
                });
                if built {
                    value_changed(&key, &value);
                } else if value_changed(&key, &value) {
                    bar.update(cx, |bar, cx| bar.set_value(value, cx));
                }
                bar.into_any_element()
            }
            TOOLCHAINS => {
                let (list, built) = cached_fresh(&TOOLCHAIN_VIEWS, &key, || {
                    let (value, on_change) = (value.clone(), on_change.clone());
                    cx.new(|cx| ToolchainList::new(value, on_change, cx))
                });
                if built {
                    value_changed(&key, &value);
                } else if value_changed(&key, &value) {
                    list.update(cx, |list, cx| list.set_value(value, cx));
                }
                list.into_any_element()
            }
            BANDS => {
                let (table, built) = cached_fresh(&BAND_VIEWS, &key, || {
                    let (value, on_change) = (value.clone(), on_change.clone());
                    cx.new(|cx| BandsTable::new(value, on_change, cx))
                });
                if built {
                    value_changed(&key, &value);
                } else if value_changed(&key, &value) {
                    table.update(cx, |table, cx| table.set_value(value, cx));
                }
                table.into_any_element()
            }
            MODELS => {
                let (picker, built) = cached_fresh(&MODEL_VIEWS, &key, || {
                    let (value, on_change) = (value.clone(), on_change.clone());
                    cx.new(|cx| ModelPicker::new(Vec::new(), value, on_change, cx))
                });
                if built {
                    value_changed(&key, &value);
                } else if value_changed(&key, &value) {
                    picker.update(cx, |picker, cx| picker.set_value(value, cx));
                }
                picker.into_any_element()
            }
            other => {
                let _ = other;
                gpui_kit::div().into_any_element()
            }
        }
    }
}

// ── docks ────────────────────────────────────────────────────────────────

/// One of silk-gpui's two docks, as Weave's dock extension.
pub struct SilkDockExtension {
    id: &'static str,
    title: &'static str,
    side: DockSide,
}

impl SilkDockExtension {
    /// The inbox: every open decision, on the right.
    pub fn decision_inbox() -> Self {
        SilkDockExtension { id: DECISION_INBOX, title: "Decisions", side: DockSide::Right }
    }

    /// The grant manager: every standing grant and build pin, on the right.
    pub fn grant_manager() -> Self {
        SilkDockExtension { id: GRANT_MANAGER, title: "Grants", side: DockSide::Right }
    }
}

impl DockExtension for SilkDockExtension {
    fn id(&self) -> &str {
        self.id
    }

    fn title(&self) -> &str {
        self.title
    }

    fn placement(&self) -> DockSide {
        self.side
    }

    fn default_open(&self) -> bool {
        // A decision waits for a human, so its inbox opens itself; grants are
        // read when someone looks, so they do not.
        self.id == DECISION_INBOX
    }

    fn build(&self, ctx: &DockCtx, window: &mut Window, cx: &mut App) -> gpui_kit::AnyElement {
        silk_gpui::style::ensure(cx);
        // Per window and dock id: two windows are two inboxes, each reading its
        // own window's session.
        let key = view_key(window, &ctx.id);
        // A dock's entity is cached per key, so its backend is too: a decision
        // that arrives after the first frame reaches the dock that shows it.
        let backend = backend_for(&backend_key(&key, "dock"), || HostSilkBackend::shared(ctx.host(), cx));
        backend.refresh(None, cx);
        if self.id == DECISION_INBOX {
            let inbox = cached(&INBOXES, &key, || {
                let backend = backend.clone();
                cx.new(|cx| DecisionInboxDock::new(backend, cx))
            });
            return inbox.into_any_element();
        }
        let manager = cached(&GRANTS, &key, || {
            let backend = backend.clone();
            cx.new(|cx| GrantManagerDock::new(backend, cx))
        });
        manager.into_any_element()
    }
}

// ── registration ─────────────────────────────────────────────────────────

/// Every Silk extension, in the registry `weave-gpui`'s window draws from: the
/// three bodies, the six `x-silk.*` controls and the two docks.
///
/// ...and the window-close hook the caches need: a window that draws a Silk body
/// leaves an `Entity` and a backend behind for every one it drew, keyed by the
/// window, and [`prune_window`] is what gives them back when that window closes.
pub fn register_extensions(registry: &mut ExtensionRegistry) {
    registry
        .register_body(SilkBodyRenderer::agent())
        .register_body(SilkBodyRenderer::orchestrator())
        .register_body(SilkBodyRenderer::prompt())
        .register_control(SilkControlRenderer::new(TOOL_TREE))
        .register_control(SilkControlRenderer::new(HOOKS))
        .register_control(SilkControlRenderer::new(PRESET))
        .register_control(SilkControlRenderer::new(TOOLCHAINS))
        .register_control(SilkControlRenderer::new(BANDS))
        .register_control(SilkControlRenderer::new(MODELS))
        .register_dock(SilkDockExtension::decision_inbox())
        .register_dock(SilkDockExtension::grant_manager())
        .register_window_closed(prune_window);
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui_kit::{AnyElement, Render, TestAppContext, VisualTestContext, WindowHandle, WindowId};
    use weave_gpui_ext::BodyPlace;
    use weave_view::ViewError;
    use weave_view::form::field;

    use super::*;

    /// The host these tests' windows talk to: it answers nothing, so a view
    /// draws from an empty snapshot and the test is about the caches.
    ///
    /// It counts its own releases: a view holds the backend it was built with,
    /// so "the host is gone" is the test's proof that the views went with the
    /// window.
    #[derive(Default)]
    struct QuietHost {
        drops: Rc<Cell<usize>>,
    }

    impl ExtensionHost for QuietHost {
        fn set_param(&self, _uid: &str, _name: &str, _value: J, _cx: &mut App) {}

        fn press_action(&self, _uid: &str, _name: &str, _cx: &mut App) {}

        fn call_control(&self, _method: &str, _params: J, _cx: &mut App) -> Result<J, ViewError> {
            Ok(J::Null)
        }

        fn set_status(&self, _message: Option<String>, _cx: &mut App) {}
    }

    impl Drop for QuietHost {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
        }
    }

    fn quiet() -> Rc<dyn ExtensionHost> {
        Rc::new(QuietHost::default())
    }

    /// A control's write path in a test: it writes nothing.
    // `ParamCallback` is an `Arc` of a non-`Send` closure by design (§16.1's
    // seam, GPUI's single-threaded `&mut App`).
    #[allow(clippy::arc_with_non_send_sync)]
    fn param_callback() -> ParamCallback {
        Arc::new(|_value: J, _cx: &mut App| {})
    }

    /// Every cache's entries for *window*, by the name this module gives it, so
    /// a cache [`prune_window`] forgets fails a test by name and not only by a
    /// total.
    fn entries_for(window: WindowId) -> Vec<(&'static str, usize)> {
        fn count<T: 'static>(
            slot: &'static std::thread::LocalKey<RefCell<BTreeMap<String, T>>>,
            prefix: &str,
        ) -> usize {
            slot.with(|cell| cell.borrow().keys().filter(|key| key.starts_with(prefix)).count())
        }
        let prefix = window_prefix(window);
        vec![
            ("AGENTS", count(&AGENTS, &prefix)),
            ("PROMPTS", count(&PROMPTS, &prefix)),
            ("TOOL_TREES", count(&TOOL_TREES, &prefix)),
            ("HOOKS_LIST", count(&HOOKS_LIST, &prefix)),
            ("PRESETS", count(&PRESETS, &prefix)),
            ("TOOLCHAIN_VIEWS", count(&TOOLCHAIN_VIEWS, &prefix)),
            ("BAND_VIEWS", count(&BAND_VIEWS, &prefix)),
            ("MODEL_VIEWS", count(&MODEL_VIEWS, &prefix)),
            ("INBOXES", count(&INBOXES, &prefix)),
            ("GRANTS", count(&GRANTS, &prefix)),
            ("BACKENDS", count(&BACKENDS, &prefix)),
            ("APPLIED", count(&APPLIED, &prefix)),
            ("APPLIED_CATALOGS", count(&APPLIED_CATALOGS, &prefix)),
        ]
    }

    /// One entry in each of the thirteen caches under *window*'s prefix: what a
    /// frame that drew a body, a control and a dock leaves behind.
    fn fill_every_cache(window: WindowId, cx: &mut App) {
        let key = |name: &str| format!("{}.{name}", window.as_u64());
        let backend = HostSilkBackend::shared(quiet(), cx);
        let on_change = param_callback();
        let value = json!({"enabled": ["read_file"]});
        // Built before a map is borrowed: a constructor runs with `cx`, and
        // must not meet a `borrow_mut` of the map it is put in.
        let agents = cx.new(|cx| AgentBodyView::new(backend.clone(), "agent-1", cx));
        let prompts = cx.new(|cx| PromptComposer::new(backend.clone(), "prompt-1", cx));
        let trees =
            cx.new(|cx| ToolTree::new(ToolCatalogView::default(), value.clone(), on_change.clone(), cx));
        let hooks = cx.new(|cx| HookPopover::new(Vec::new(), value.clone(), on_change.clone(), cx));
        let presets = cx.new(|cx| PresetBar::new(Vec::new(), value.clone(), on_change.clone(), cx));
        let chains = cx.new(|cx| ToolchainList::new(value.clone(), on_change.clone(), cx));
        let bands = cx.new(|cx| BandsTable::new(value.clone(), on_change.clone(), cx));
        let models = cx.new(|cx| ModelPicker::new(Vec::new(), value.clone(), on_change.clone(), cx));
        let inboxes = cx.new(|cx| DecisionInboxDock::new(backend.clone(), cx));
        let grants = cx.new(|cx| GrantManagerDock::new(backend.clone(), cx));
        AGENTS.with(|cell| cell.borrow_mut().insert(key("body:agent-1"), agents));
        PROMPTS.with(|cell| cell.borrow_mut().insert(key("body:prompt-1"), prompts));
        TOOL_TREES.with(|cell| cell.borrow_mut().insert(key("control:agent-1\u{0}tools"), trees));
        HOOKS_LIST.with(|cell| cell.borrow_mut().insert(key("control:agent-1\u{0}hooks"), hooks));
        PRESETS.with(|cell| cell.borrow_mut().insert(key("control:agent-1\u{0}preset"), presets));
        TOOLCHAIN_VIEWS.with(|cell| cell.borrow_mut().insert(key("control:agent-1\u{0}toolchains"), chains));
        BAND_VIEWS.with(|cell| cell.borrow_mut().insert(key("control:agent-1\u{0}bands"), bands));
        MODEL_VIEWS.with(|cell| cell.borrow_mut().insert(key("control:agent-1\u{0}model"), models));
        INBOXES.with(|cell| cell.borrow_mut().insert(key("dock:silk.decision_inbox"), inboxes));
        GRANTS.with(|cell| cell.borrow_mut().insert(key("dock:silk.grant_manager"), grants));
        BACKENDS.with(|cell| cell.borrow_mut().insert(key("body:agent-1"), backend));
        APPLIED.with(|cell| cell.borrow_mut().insert(key("control:agent-1\u{0}tools"), value));
        let catalog_key = key("control:agent-1\u{0}tools");
        APPLIED_CATALOGS.with(|cell| cell.borrow_mut().insert(catalog_key, ToolCatalogView::default()));
    }

    /// A window holding whatever a test builds, so the renderers fill the caches
    /// the way a frame of a real window fills them.
    type Build = Box<dyn Fn(&mut Window, &mut App) -> AnyElement>;

    struct Harness {
        build: Build,
    }

    impl Render for Harness {
        fn render(&mut self, window: &mut Window, cx: &mut gpui_kit::Context<Self>) -> impl IntoElement {
            (self.build)(window, cx)
        }
    }

    #[test]
    fn clearing_the_cache_empties_every_map() {
        // The maps outlive an `App`, so a process that builds a second one must be
        // able to start it empty; nothing here needs a live `App`, which is the
        // point of the helper.
        clear_cached_views();
        assert_eq!(cached_views(), 0);
        BACKENDS.with(|cell| assert!(cell.borrow().is_empty(), "the backends go with the views"));
        clear_cached_views();
        assert_eq!(cached_views(), 0);
    }

    /// The trailing dot in the key is load-bearing: closing window `1` must not
    /// take windows `10` and `11` with it, and all thirteen caches are drained.
    #[gpui_kit::test]
    fn pruning_a_window_leaves_the_ten_and_eleven_alone(cx: &mut TestAppContext) {
        clear_cached_views();
        let (first, tenth, eleventh) = (WindowId::from(1u64), WindowId::from(10u64), WindowId::from(11u64));
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            for window in [first, tenth, eleventh] {
                fill_every_cache(window, cx);
            }
        });
        assert_eq!(cached_views(), 3 * 13, "thirteen maps, one entry each, three windows");
        for (name, count) in entries_for(first) {
            assert_eq!(count, 1, "{name}: window 1's entry is there before the prune");
        }

        prune_window(first);

        for (name, count) in entries_for(first) {
            assert_eq!(count, 0, "{name}: window 1's entry is gone");
        }
        for (window, which) in [(tenth, "10"), (eleventh, "11")] {
            for (name, count) in entries_for(window) {
                let kept = format!("{name}: window {which} keeps its own, not window 1's");
                assert_eq!(count, 1, "{kept}");
            }
        }
        assert_eq!(cached_views_for(first), 0);
        assert_eq!(cached_views_for(tenth), 13);
        assert_eq!(cached_views(), 26, "only window 1's entries went");

        // Pruning a window that never drew anything is a no-op, not a panic.
        prune_window(WindowId::from(12u64));
        assert_eq!(cached_views(), 26);
        clear_cached_views();
    }

    /// A host whose `Drop` reaches back into this module — the `BorrowMutError`
    /// a `borrow_mut` held across a dropped value would raise.
    struct PruningHost {
        drops: Rc<Cell<usize>>,
    }

    impl ExtensionHost for PruningHost {
        fn set_param(&self, _uid: &str, _name: &str, _value: J, _cx: &mut App) {}

        fn press_action(&self, _uid: &str, _name: &str, _cx: &mut App) {}

        fn call_control(&self, _method: &str, _params: J, _cx: &mut App) -> Result<J, ViewError> {
            Ok(J::Null)
        }

        fn set_status(&self, _message: Option<String>, _cx: &mut App) {}
    }

    impl Drop for PruningHost {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
            // Both halves of the re-entrancy a real host's drop can have: it
            // reads the caches, and it prunes (another window's — its own is
            // the one being drained).
            let _ = cached_views();
            let _ = cached_views_for(WindowId::from(10u64));
            prune_window(WindowId::from(10u64));
        }
    }

    /// The value `prune_window` drops is the last `Rc` of an extension host, and
    /// that host's `Drop` re-enters this module: it must complete, drop the host
    /// exactly once, and panic on no borrow.
    #[gpui_kit::test]
    fn a_host_that_prunes_while_being_dropped_does_not_panic(cx: &mut TestAppContext) {
        clear_cached_views();
        let window = WindowId::from(1u64);
        let drops = Rc::new(Cell::new(0usize));
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            let host: Rc<dyn ExtensionHost> = Rc::new(PruningHost { drops: drops.clone() });
            let backend = HostSilkBackend::shared(host, cx);
            // Only the cache holds it, so the prune below is what drops it.
            BACKENDS.with(|cell| {
                cell.borrow_mut().insert(format!("{}.body:agent-1", window.as_u64()), backend);
            });
            APPLIED.with(|cell| {
                let key = format!("{}.control:agent-1\u{0}tools", window.as_u64());
                cell.borrow_mut().insert(key, json!({"a": 1}));
            });
        });
        assert_eq!(cached_views_for(window), 2);
        assert_eq!(drops.get(), 0, "the host is alive while the window is");

        prune_window(window);

        assert_eq!(drops.get(), 1, "the host was dropped, and its own drop ran");
        assert_eq!(cached_views_for(window), 0, "and the window's entries are gone");
        assert_eq!(cached_views(), 0);
        clear_cached_views();
    }

    /// Every Silk body, control and dock drawn in one window — which fills all
    /// thirteen caches — and then that window pruned: nothing of it is cached,
    /// no map left holding an `Entity` or a host of a window that has gone.
    #[gpui_kit::test]
    fn pruning_the_window_that_drew_everything_empties_all_thirteen_caches(cx: &mut TestAppContext) {
        clear_cached_views();
        cx.update(gpui_kit::init);
        let opened: Rc<Cell<Option<WindowId>>> = Rc::default();
        let drops = Rc::new(Cell::new(0usize));
        let host: Rc<dyn ExtensionHost> = Rc::new(QuietHost { drops: drops.clone() });
        let build = {
            let opened = opened.clone();
            move |window: &mut Window, cx: &mut App| {
                opened.set(Some(window.window_handle().window_id()));
                let mut parts: Vec<AnyElement> = Vec::new();
                let bodies =
                    [SilkBodyRenderer::agent(), SilkBodyRenderer::orchestrator(), SilkBodyRenderer::prompt()];
                for body in bodies {
                    let node = NodeView::from_json(&json!({"uid": "agent-1", "kind": body.node_kind()}));
                    let ctx = BodyCtx::new(node, BodyPlace::Canvas { zoom: 1.0 }, host.clone());
                    parts.push(body.build(&ctx, window, cx));
                }
                let controls: [(&'static str, &'static str, J); 6] = [
                    (TOOL_TREE, "tools", json!({})),
                    (HOOKS, "hooks", json!({})),
                    (PRESET, "preset", json!({"presets": ["fast"]})),
                    (TOOLCHAINS, "toolchains", json!({"toolchains": []})),
                    (BANDS, "bands", json!({"bands": []})),
                    (MODELS, "model", json!({"model": "qwen3-8b"})),
                ];
                for (kind, name, value) in controls {
                    let f = field(&json!({"kind": kind, "name": name, "default": value, "value": value}));
                    let ctx = FieldCtx::new(
                        format!("agent-1-{name}"),
                        AGENT,
                        f,
                        BTreeMap::new(),
                        None,
                        None,
                        "canvas",
                        1.0,
                        host.clone(),
                    );
                    parts.push(SilkControlRenderer::new(kind).build(&ctx, window, cx));
                }
                for dock in [SilkDockExtension::decision_inbox(), SilkDockExtension::grant_manager()] {
                    let ctx = DockCtx::new(dock.id(), host.clone());
                    parts.push(dock.build(&ctx, window, cx));
                }
                gpui_kit::div().flex().flex_col().children(parts).into_any_element()
            }
        };
        let window: WindowHandle<Harness> =
            cx.add_window(move |_window, _cx| Harness { build: Box::new(build) });
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        let window_id = opened.get().expect("the window drew");

        for (name, count) in entries_for(window_id) {
            assert!(count > 0, "{name}: the frame that drew every Silk extension left an entry");
        }
        assert!(cached_views_for(window_id) >= 13, "{}: at least one per map", cached_views_for(window_id));

        // Close the window so its Harness (which held `host`) releases, then
        // prune the window's caches. With silk-gpui subscriptions downgraded to
        // WeakEntity, no strong cycle keeps the views or ExtensionHost alive.
        vcx.update(|w, _| w.remove_window());
        drop(vcx);
        prune_window(window_id);

        for (name, count) in entries_for(window_id) {
            assert_eq!(count, 0, "{name}: emptied by the prune");
        }
        assert_eq!(cached_views(), 0, "nothing of the closed window is cached");

        // Flush GPUI's deferred entity drops (root Harness -> Silk views ->
        // child entities/subscriptions) so dropped Rc<HostSilkBackend> handles
        // release deterministically in this test.
        for _ in 0..4 {
            cx.update(|_| {});
        }
        assert_eq!(
            drops.get(),
            1,
            "closing and pruning the window releases every Silk view, backend, and ExtensionHost"
        );

        clear_cached_views();
    }

    #[test]
    fn a_control_is_told_only_what_changed() {
        // The frame that builds a control records what it was handed; the frames
        // after it say nothing until the value differs. `set_value` and
        // `set_catalog` notify, and a control notified every frame it is drawn is
        // a repaint loop.
        clear_cached_views();
        let key = "7.node\u{0}enabled_tools";
        let value = json!({"enabled": ["read_file"], "search": ""});
        assert!(value_changed(key, &value), "the first value is a change");
        assert!(!value_changed(key, &value), "the same value is not told again");
        assert!(!value_changed(key, &value.clone()), "nor is a copy of it");
        let wider = json!({"enabled": ["read_file", "write_file"], "search": ""});
        assert!(value_changed(key, &wider), "a new value is");
        assert!(!value_changed(key, &wider), "and is not told twice");
        assert!(value_changed("7.node\u{0}bands", &wider), "another field is another control");
        assert!(value_changed("8.node\u{0}enabled_tools", &value), "another window is another control");

        let catalog = ToolCatalogView::default();
        assert!(catalog_changed(key, &catalog), "the first catalog is a change");
        assert!(!catalog_changed(key, &catalog), "the same catalog is not told again");
        assert!(!catalog_changed(key, &ToolCatalogView::default()), "equal is not a change");

        clear_cached_views();
        assert_eq!(cached_views(), 0, "clearing forgets what was told");
        assert!(value_changed(key, &value), "so the next frame tells it again");
    }
}

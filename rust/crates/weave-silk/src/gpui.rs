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

/// Whether *value* differs from the one the control cached under *key* was last
/// handed, recording it either way.
///
/// `true` is "tell the view": `set_value` notifies, and a control notified every
/// frame it is drawn is a repaint loop.
fn value_changed(key: &str, value: &J) -> bool {
    APPLIED.with(|cell| {
        let mut map = cell.borrow_mut();
        if map.get(key) == Some(value) {
            return false;
        }
        map.insert(key.to_string(), value.clone());
        true
    })
}

/// [`value_changed`] for a tool tree's catalog: `set_catalog` notifies too.
fn catalog_changed(key: &str, catalog: &ToolCatalogView) -> bool {
    APPLIED_CATALOGS.with(|cell| {
        let mut map = cell.borrow_mut();
        if map.get(key) == Some(catalog) {
            return false;
        }
        map.insert(key.to_string(), catalog.clone());
        true
    })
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

/// Forget every cached view and backend: what a host that builds more than one
/// `App` in a process (GPUI's `TestAppContext`, one per test on the same thread)
/// calls between them, so no `Entity` from a released app is drawn again.
///
/// A live window never needs this: its app outlives its views.
pub fn clear_cached_views() {
    fn clear<T: 'static>(slot: &'static std::thread::LocalKey<RefCell<BTreeMap<String, Entity<T>>>>) {
        slot.with(|cell| cell.borrow_mut().clear());
    }
    clear(&AGENTS);
    clear(&PROMPTS);
    clear(&TOOL_TREES);
    clear(&HOOKS_LIST);
    clear(&PRESETS);
    clear(&TOOLCHAIN_VIEWS);
    clear(&BAND_VIEWS);
    clear(&MODEL_VIEWS);
    clear(&INBOXES);
    clear(&GRANTS);
    BACKENDS.with(|cell| cell.borrow_mut().clear());
    APPLIED.with(|cell| cell.borrow_mut().clear());
    APPLIED_CATALOGS.with(|cell| cell.borrow_mut().clear());
}

/// How many views a host has cached (a test checks that clearing emptied them).
#[cfg(test)]
fn cached_views() -> usize {
    fn len<T: 'static>(slot: &'static std::thread::LocalKey<RefCell<BTreeMap<String, Entity<T>>>>) -> usize {
        slot.with(|cell| cell.borrow().len())
    }
    fn len_plain<T: 'static>(slot: &'static std::thread::LocalKey<RefCell<BTreeMap<String, T>>>) -> usize {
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
        + len_plain(&APPLIED)
        + len_plain(&APPLIED_CATALOGS)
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

/// How tall a Silk body is on a node, and how wide (logical pixels, before a
/// shell's font scale): enough for `AgentBodyView`'s model row, a few lines
/// of transcript, its strip and its queue, and for `PromptComposer`'s box,
/// its modes and its buttons.
const AGENT_HEIGHT: f64 = 260.0;
const PROMPT_HEIGHT: f64 = 250.0;
const BODY_WIDTH: f64 = 360.0;

/// How tall each `x-silk.*` control is on a node, and how wide (logical
/// pixels, before a shell's font scale): the `item_box` each of silk-gpui's
/// controls draws, plus its header, its search box and its padding — and, for
/// the two that foot their view with a sentence, enough for that sentence to
/// wrap in a narrow row.
const TOOL_TREE_SIZE: (f64, f64) = (348.0, 340.0);
const HOOKS_SIZE: (f64, f64) = (210.0, 320.0);
const PRESET_SIZE: (f64, f64) = (124.0, 320.0);
const TOOLCHAINS_SIZE: (f64, f64) = (240.0, 340.0);
const BANDS_SIZE: (f64, f64) = (300.0, 320.0);
const MODELS_SIZE: (f64, f64) = (320.0, 340.0);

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
            PROMPT_HEIGHT
        } else {
            AGENT_HEIGHT
        }
    }

    fn preferred_width(&self, _node: &NodeView) -> f64 {
        BODY_WIDTH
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
        let backend = backend_for(&format!("body:{key}"), || HostSilkBackend::shared(ctx.host(), cx));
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

    /// The height and least width this control asks a node for.
    fn size(&self) -> (f64, f64) {
        match self.kind {
            TOOL_TREE => TOOL_TREE_SIZE,
            HOOKS => HOOKS_SIZE,
            PRESET => PRESET_SIZE,
            TOOLCHAINS => TOOLCHAINS_SIZE,
            BANDS => BANDS_SIZE,
            MODELS => MODELS_SIZE,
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
        let backend = backend_for(&format!("control:{key}"), || HostSilkBackend::shared(ctx.host(), cx));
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
        let backend = backend_for(&format!("dock:{key}"), || HostSilkBackend::shared(ctx.host(), cx));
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
        .register_dock(SilkDockExtension::grant_manager());
}

#[cfg(test)]
mod tests {
    use super::*;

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

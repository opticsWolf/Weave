// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The graph a front end shows, kept current from the control API.
//!
//! [`GraphModel::load`] reads `graph.describe`; after that the model
//! follows the event log: each event names what it touched, the model marks
//! it stale ([`Stale`]) and [`GraphModel::sync`] reads back only that --
//! a node with `node.describe`, the whole graph when the structure changed
//! in a way one node cannot say (a wire, a group, a load). Nothing here
//! knows a toolkit; a shell draws from the model and calls the API to edit.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value as J, json};

use crate::client::{Client, ViewError};

/// A port as the graph shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct PortView {
    pub name: String,
    pub datatype: String,
    /// Display name for the port type, sent by the host from its type registry.
    /// Falls back to `datatype` when absent (for older servers).
    pub type_label: String,
    pub connected: bool,
}

/// A parameter (a control's value) as `node.describe` reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamView {
    pub name: String,
    pub role: String,
    pub value: J,
    pub enabled: bool,
    pub backs_input: bool,
    /// A path control with a history (`Path(history=N)`): its recent paths,
    /// newest first. `None` for every other parameter.
    pub recent: Option<Vec<String>>,
}

/// A node as the graph shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeView {
    pub uid: String,
    pub kind: String,
    pub title: String,
    pub state: String,
    pub dirty: bool,
    pub pos: (f64, f64),
    pub size: Option<(f64, f64)>,
    pub minimized: bool,
    /// Its ports folded into one summary port a side at the header's ends
    /// (the minimize button's middle step); its body and form stay.
    pub ports_collapsed: bool,
    pub color: Option<i64>,
    pub inputs: Vec<PortView>,
    pub outputs: Vec<PortView>,
    pub group: Option<String>,
    /// Read with `node.describe` (empty until the node was described).
    pub params: Vec<ParamView>,
    /// A dynamic node's control rows for its current shape (`node.describe`
    /// `"controls"`, weave-control 1.1-draft), in place of its kind's
    /// declared rows. `None`: the declared rows are the form.
    pub controls: Option<Vec<J>>,
    /// What the node's display controls show now (`ctx.display`), read
    /// with `node.describe`: a table display holding an array comes as its
    /// size (`{"$table": ...}`, weave-control 1.1-draft) and is read by
    /// window with `node.table`.
    pub displays: BTreeMap<String, J>,
    /// Which `node.describe` read these displays (the model's count of
    /// describes then): a table described the same size twice is still a
    /// new table when this moved.
    pub described: usize,
    /// Its last run's error message (`node.describe` sends `{"message",
    /// "traceback", "upstream"?}`; a bare string is taken as the message).
    pub error: Option<String>,
    /// `true` when `error` is a follow-up failure caused only by an upstream
    /// node failing (`node.describe` sends `"upstream": true`).
    pub error_upstream: bool,
    /// It failed in the background and does not run again until an edit or
    /// a Run Node (`"waiting"`, weave-control 1.1-draft).
    pub waiting: bool,
    pub busy: bool,
    /// Live or described progress (`0..=100`).
    pub progress: Option<i32>,
    /// Live streamed chunks `(port, value)` for the current `run_gen`.
    pub streams: Vec<(String, J)>,
    /// Chunks its stream ports lost to the live mailbox's byte cap, per port,
    /// for the current run: `node.live` reports them out of band
    /// (`"truncated": [{"port", "dropped"}]`), so a shell can show that a
    /// stream it drew is short instead of silently drawing less. A newer
    /// `run_gen` clears them with `streams`.
    pub stream_dropped: BTreeMap<String, u64>,
    /// Monotonic run generation for filtering stale `node.live` frames.
    pub run_gen: u64,
    /// Set to `Some(run_gen)` when `node.live` has updated this run, so a
    /// subsequent `evaluated` event for the same live run does not reset
    /// `explicit_displays`.
    pub live_run_gen: Option<u64>,
    /// Display keys explicitly updated via `ctx.display` in the current run
    /// (so an explicit `ctx.display("progress", 0.0)` takes precedence over
    /// `node.progress`, while declaration defaults or prior-run display values
    /// do not shadow `ctx.progress(...)`).
    pub explicit_displays: BTreeSet<String>,
    /// Room its form takes in its body (see `Metrics::field_row`): the
    /// canvas sets it from the node's declaration.
    pub form_height: f64,
    /// The least width its form takes (captions, the longest choice; see
    /// `Metrics::form_char`), 0 when not measured: the node is never laid
    /// out narrower, whatever its saved size.
    pub form_width: f64,
}

/// A wire: `(source uid, output, destination uid, input)`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WireView {
    pub src: String,
    pub output: String,
    pub dst: String,
    pub input: String,
}

/// What the events since the last sync made stale.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stale {
    /// Read the whole graph again.
    pub graph: bool,
    /// Describe these nodes again.
    pub nodes: BTreeSet<String>,
    /// Nodes that are gone.
    pub removed: BTreeSet<String>,
    /// Nodes updated directly via `node.live` (no `node.describe` needed).
    pub live: BTreeSet<String>,
    /// The history's revision and dirty flag, if it moved.
    pub history: Option<(i64, bool)>,
    /// `view.select` (weave-control 1.1-draft): the nodes a control client asked
    /// the shell to select — an agent pointing at its own nodes, a decision
    /// naming what it is about. `None` when nobody asked (§17.3).
    pub view_select: Option<Vec<String>>,
    /// `view.focus`: the node a client asked the shell to show, centred and
    /// selected.
    pub view_focus: Option<String>,
    /// `app.relaunch_requested`: why an agent asks the person to restart Weave.
    /// A shell shows a banner with Restart and Not now, and never restarts by
    /// itself (D79, §17.3).
    pub relaunch_requested: Option<String>,
}

impl Stale {
    pub fn is_empty(&self) -> bool {
        !self.graph
            && self.nodes.is_empty()
            && self.removed.is_empty()
            && self.live.is_empty()
            && self.history.is_none()
            && self.view_select.is_none()
            && self.view_focus.is_none()
            && self.relaunch_requested.is_none()
    }

    /// What the view was *asked* to do, if anything: [`Stale::view_select`],
    /// [`Stale::view_focus`], [`Stale::relaunch_requested`] — the three things a
    /// shell acts on rather than reads back (§17.3).
    pub fn view_asked(&self) -> bool {
        self.view_select.is_some() || self.view_focus.is_some() || self.relaunch_requested.is_some()
    }
}

fn s(j: &J) -> String {
    j.as_str().unwrap_or_default().to_string()
}

fn pair(j: &J) -> Option<(f64, f64)> {
    Some((j.get(0)?.as_f64()?, j.get(1)?.as_f64()?))
}

fn ports(j: &J) -> Vec<PortView> {
    j.as_array()
        .map(|a| {
            a.iter()
                .map(|p| {
                    let datatype = p["datatype"].as_str().unwrap_or("any").to_string();
                    let type_label = p["type_label"].as_str().unwrap_or(&datatype).to_string();
                    PortView {
                        name: s(&p["name"]),
                        datatype,
                        type_label,
                        connected: p["connected"].as_bool().unwrap_or(false),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

impl NodeView {
    /// A node from a `graph.describe` or `node.describe` entry.
    pub fn from_json(j: &J) -> NodeView {
        let params = j["params"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|p| ParamView {
                        name: s(&p["name"]),
                        role: s(&p["role"]),
                        value: p["value"].clone(),
                        enabled: p["enabled"].as_bool().unwrap_or(true),
                        backs_input: p["backs_input"].as_bool().unwrap_or(false),
                        recent: p["recent"]
                            .as_array()
                            .map(|r| r.iter().filter_map(J::as_str).map(str::to_string).collect()),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let displays: BTreeMap<String, J> = j["displays"]
            .as_object()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        let progress = j.get("progress").and_then(J::as_i64).map(|p| p.clamp(0, 100) as i32);
        let mut explicit_displays = BTreeSet::new();
        if progress.unwrap_or(0) == 0 {
            for (k, v) in &displays {
                if v.as_f64().is_some_and(|x| x > 0.0) {
                    explicit_displays.insert(k.clone());
                }
            }
        }
        let error = j["error"].as_str().or_else(|| j["error"]["message"].as_str()).map(str::to_string);
        let error_upstream = error.is_some() && j["error"]["upstream"].as_bool().unwrap_or(false);
        NodeView {
            uid: s(&j["uid"]),
            kind: s(&j["kind"]),
            title: s(&j["title"]),
            state: j["state"].as_str().unwrap_or("NORMAL").to_string(),
            dirty: j["dirty"].as_bool().unwrap_or(false),
            pos: pair(&j["pos"]).unwrap_or_default(),
            size: pair(&j["size"]),
            minimized: j["minimized"].as_bool().unwrap_or(false),
            ports_collapsed: j["ports_collapsed"].as_bool().unwrap_or(false),
            color: j["color"].as_i64(),
            inputs: ports(&j["inputs"]),
            outputs: ports(&j["outputs"]),
            group: j["group"].as_str().map(str::to_string),
            params,
            controls: j["controls"].as_array().cloned(),
            displays,
            described: 0,
            error,
            error_upstream,
            waiting: j["waiting"].as_bool().unwrap_or(false),
            busy: j["busy"].as_bool().unwrap_or(false),
            progress,
            streams: Vec::new(),
            stream_dropped: BTreeMap::new(),
            run_gen: j.get("run_gen").and_then(J::as_u64).unwrap_or(0),
            live_run_gen: None,
            explicit_displays,
            form_height: 0.0,
            form_width: 0.0,
        }
    }

    pub fn param(&self, name: &str) -> Option<&ParamView> {
        self.params.iter().find(|p| p.name == name)
    }
}

/// The event kinds a control client asks the view to act on (§17.3): the
/// router (`GraphModel::apply_event`) sends exactly these to
/// `StaleBatch::apply_view_event`, and that is every kind it answers.
pub const VIEW_EVENT_KINDS: &[&str] = &["view.select", "view.focus", "app.relaunch_requested"];

/// What [`GraphModel::stale`] gathers over one batch of events.
#[derive(Default)]
struct StaleBatch {
    out: Stale,
    /// A `step` was seen.
    steps: bool,
    /// Nodes a `node.live` frame of this batch updated.
    live_in_batch: BTreeSet<String>,
    /// Display keys this batch set explicitly, per node.
    display_keys_in_batch: BTreeMap<String, BTreeSet<String>>,
}

impl StaleBatch {
    /// §17.3: what a control client asked the front end to show. Not an
    /// edit and nothing to read back -- a shell acts on it (its selection,
    /// its viewport, its banner).
    fn apply_view_event(&mut self, event: &J) {
        let kind = event["kind"].as_str().unwrap_or_default();
        match kind {
            "view.select" => {
                self.out.view_select = Some(
                    event["uids"]
                        .as_array()
                        .map(|uids| uids.iter().filter_map(J::as_str).map(str::to_string).collect())
                        .unwrap_or_default(),
                );
            }
            "view.focus" => self.out.view_focus = event["uid"].as_str().map(str::to_string),
            "app.relaunch_requested" => {
                self.out.relaunch_requested = event["reason"].as_str().map(str::to_string)
            }
            // The router only sends [`VIEW_EVENT_KINDS`] here; a kind that
            // slips through is a missing arm, not a relaunch.
            _ => debug_assert!(false, "unrouted view event {kind:?} (not in {VIEW_EVENT_KINDS:?})"),
        }
    }

    fn finish(mut self) -> Stale {
        let out = &mut self.out;
        if (self.steps || out.history.is_some()) && !out.graph && out.nodes.is_empty() {
            // A change no node reported: layout and colour are the
            // document's alone (a move, a resize, their undo).
            out.graph = true;
        }
        self.out
    }
}

/// A newer run's first live frame: what the last run left is cleared.
fn start_live_run(node: &mut NodeView, run_gen: u64) {
    node.run_gen = run_gen;
    node.streams.clear();
    // A newer run's stream starts whole: what an earlier run lost says
    // nothing about it, and a panel that kept the count would call a
    // complete run short (P7).
    node.stream_dropped.clear();
    node.progress = None;
    node.explicit_displays.clear();
}

/// A live frame's displays; whether one of them is a number.
fn apply_live_displays(node: &mut NodeView, batch: &mut StaleBatch, uid: &str, event: &J) -> bool {
    let Some(displays) = event["displays"].as_object() else { return false };
    if displays.is_empty() {
        return false;
    }
    let entry = batch.display_keys_in_batch.entry(uid.to_string()).or_default();
    let mut touched_numeric_display = false;
    for (k, v) in displays {
        node.displays.insert(k.clone(), v.clone());
        node.explicit_displays.insert(k.clone());
        entry.insert(k.clone());
        touched_numeric_display |= v.is_number();
    }
    node.described += 1;
    touched_numeric_display
}

/// A live frame's progress: it shadows numeric displays this frame did not set.
fn apply_live_progress(node: &mut NodeView, event: &J, touched_numeric_display: bool) {
    let Some(p) = event["progress"].as_i64() else { return };
    node.progress = Some(p.clamp(0, 100) as i32);
    if !touched_numeric_display {
        node.explicit_displays.retain(|k| !node.displays.get(k).is_some_and(J::is_number));
    }
}

/// A live frame's stream chunks, and the chunks the mailbox's cap refused.
fn apply_live_streams(node: &mut NodeView, event: &J) {
    for chunk in event["streams"].as_array().into_iter().flatten() {
        if let Some(port) = chunk.get("port").and_then(J::as_str) {
            node.streams.push((port.to_string(), chunk["value"].clone()));
        }
    }
    // A port whose chunks the mailbox's cap refused: the event says which
    // and how many, so the count a panel shows follows the stream it
    // belongs to -- this run's stream, which starts over with a newer
    // `run_gen`.
    for entry in event["truncated"].as_array().into_iter().flatten() {
        if let Some(port) = entry["port"].as_str() {
            let dropped = entry["dropped"].as_u64().unwrap_or(0);
            *node.stream_dropped.entry(port.to_string()).or_insert(0) += dropped;
        }
    }
}

/// The graph: nodes in the order the document made them, wires, groups.
#[derive(Clone, Debug, Default)]
pub struct GraphModel {
    pub order: Vec<String>,
    /// What lies over what, backmost first, once a node was raised: the
    /// view's own, never sent. Nodes it does not name lie on top, in order.
    pub(crate) stack: Vec<String>,
    pub nodes: BTreeMap<String, NodeView>,
    pub wires: Vec<WireView>,
    /// Each group's spec (`GroupSpec.to_dict()`), as the document holds it.
    pub groups: Vec<J>,
    /// The last event seen (`events.take` from here).
    pub seq: u64,
    pub revision: i64,
    pub dirty: bool,
    /// How many times the model was read back (whole graph, one node).
    pub reads: (usize, usize),
    /// The group splits standing restacked, as (group, split path): the
    /// layout's memory, so a split turns back only with
    /// [`RESTACK_HYSTERESIS`](crate::group::RESTACK_HYSTERESIS) to spare
    /// (Weave's `WeaveSplitter`). The view's own; never sent.
    pub restacked: std::cell::RefCell<std::collections::BTreeSet<(String, Vec<usize>)>>,
}

impl GraphModel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read the whole graph (`graph.describe`); events before now are
    /// skipped.
    pub fn load(&mut self, client: &mut dyn Client) -> Result<(), ViewError> {
        let events = client.call("events.take", json!({"since": self.seq}))?;
        self.seq = events["last"].as_u64().unwrap_or(self.seq);
        self.read_graph(client)?;
        let history = client.call("history.state", json!({}))?;
        self.revision = history["revision"].as_i64().unwrap_or(0);
        self.dirty = history["dirty"].as_bool().unwrap_or(false);
        Ok(())
    }

    fn read_graph(&mut self, client: &mut dyn Client) -> Result<(), ViewError> {
        let graph = client.call("graph.describe", json!({}))?;
        self.reads.0 += 1;
        let old = std::mem::take(&mut self.nodes);
        self.order.clear();
        for entry in graph["nodes"].as_array().into_iter().flatten() {
            let mut node = NodeView::from_json(entry);
            if let Some(previous) = old.get(&node.uid) {
                // The graph lists no parameters: keep the ones last read.
                node.params = previous.params.clone();
                node.controls = previous.controls.clone();
                node.displays = previous.displays.clone();
                node.described = previous.described;
                if node.error.is_none() {
                    node.error = previous.error.clone();
                    node.error_upstream = previous.error_upstream;
                }
                node.progress = node.progress.or(previous.progress);
                node.streams = previous.streams.clone();
                node.stream_dropped = previous.stream_dropped.clone();
                node.run_gen = node.run_gen.max(previous.run_gen);
                node.live_run_gen = previous.live_run_gen;
                node.explicit_displays = previous.explicit_displays.clone();
            }
            self.order.push(node.uid.clone());
            self.nodes.insert(node.uid.clone(), node);
        }
        self.wires = graph["wires"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|w| {
                Some(WireView {
                    src: w.get(0)?.as_str()?.into(),
                    output: w.get(1)?.as_str()?.into(),
                    dst: w.get(2)?.as_str()?.into(),
                    input: w.get(3)?.as_str()?.into(),
                })
            })
            .collect();
        self.groups = graph["groups"].as_array().cloned().unwrap_or_default();
        Ok(())
    }

    /// For a follow-up failure on *uid*, walk upstream through follow-up
    /// failures to find the first node that failed for its own reason.
    /// Returns `(uid, title)`. Cycle-safe.
    pub fn root_cause(&self, uid: &str) -> Option<(String, String)> {
        let start = self.nodes.get(uid)?;
        if start.error.is_none() || !start.error_upstream {
            return None;
        }
        let mut visited = BTreeSet::from([uid.to_string()]);
        let mut queue = std::collections::VecDeque::from([uid.to_string()]);
        while let Some(cur) = queue.pop_front() {
            for w in &self.wires {
                if w.dst != cur || !visited.insert(w.src.clone()) {
                    continue;
                }
                let Some(src) = self.nodes.get(&w.src) else { continue };
                if src.error.is_some() {
                    if !src.error_upstream {
                        return Some((src.uid.clone(), src.title.clone()));
                    }
                    queue.push_back(w.src.clone());
                }
            }
        }
        None
    }

    /// Read one node with `node.describe` (its parameters too).
    pub fn describe(&mut self, client: &mut dyn Client, uid: &str) -> Result<&NodeView, ViewError> {
        let entry = client.call("node.describe", json!({"uid": uid}))?;
        self.reads.1 += 1;
        let mut node = NodeView::from_json(&entry);
        node.described = self.reads.1;
        if let Some(previous) = self.nodes.get(uid) {
            node.streams = previous.streams.clone();
            node.stream_dropped = previous.stream_dropped.clone();
            node.run_gen = node.run_gen.max(previous.run_gen);
            node.live_run_gen = previous.live_run_gen;
            let mut explicit = previous.explicit_displays.clone();
            for (k, v) in &node.displays {
                if previous.displays.get(k) != Some(v) {
                    explicit.insert(k.clone());
                }
            }
            node.explicit_displays = explicit;
        }
        if !self.nodes.contains_key(uid) {
            self.order.push(uid.to_string());
        }
        self.nodes.insert(uid.to_string(), node);
        Ok(&self.nodes[uid])
    }

    /// What *events* make stale (they are seen: `seq` moves past them).
    pub fn stale(&mut self, events: &[J]) -> Stale {
        let mut batch = StaleBatch::default();
        for event in events {
            if self.seen(event) {
                continue;
            }
            self.apply_event(&mut batch, event);
        }
        batch.finish()
    }

    /// Whether *event* was seen already; moves `seq` past it if not.
    fn seen(&mut self, event: &J) -> bool {
        let Some(seq) = event["seq"].as_u64() else { return false };
        if seq <= self.seq {
            return true;
        }
        self.seq = seq;
        false
    }

    /// Mark what one event touched in *batch*.
    fn apply_event(&mut self, batch: &mut StaleBatch, event: &J) {
        let uid = event["uid"].as_str().map(str::to_string);
        let kind = event["kind"].as_str().unwrap_or_default();
        // §17.3: what a client asked the view to act on is
        // [`VIEW_EVENT_KINDS`] and nothing else.
        if VIEW_EVENT_KINDS.contains(&kind) {
            return batch.apply_view_event(event);
        }
        match kind {
            // The structure: wires and ports change other nodes'
            // "connected", groups and loads change everything.
            "node_added" | "wire" | "group" | "ports" | "shape" | "rebound" | "loaded" => {
                batch.out.graph = true
            }
            "node_removed" => {
                batch.out.graph = true;
                if let Some(uid) = uid.or_else(|| event["detail"].as_str().map(str::to_string)) {
                    batch.out.removed.insert(uid);
                }
            }
            "history" => {
                batch.out.history = Some((
                    event["revision"].as_i64().unwrap_or(self.revision),
                    event["dirty"].as_bool().unwrap_or(self.dirty),
                ));
            }
            "step" => batch.steps = true,
            "settled" => {}
            "node.live" => self.apply_live_event(batch, uid, event),
            "computing" => self.apply_computing_event(batch, uid),
            "display" => self.apply_display_event(batch, uid, event),
            "evaluated" | "failed" => self.apply_terminal_event(batch, uid),
            _ => {
                // param, display, title, state, dirty, evaluated,
                // failed, ui, activity, execute, meta, color: one node.
                if let Some(uid) = uid {
                    batch.out.nodes.insert(uid);
                }
            }
        }
    }

    /// `node.live`: the node's live frame, applied in place (no describe).
    fn apply_live_event(&mut self, batch: &mut StaleBatch, uid: Option<String>, event: &J) {
        let Some(uid) = uid else { return };
        let Some(node) = self.nodes.get_mut(&uid) else { return };
        let run_gen = event["run_gen"].as_u64().unwrap_or(0);
        if run_gen < node.run_gen {
            return;
        }
        if run_gen > node.run_gen {
            start_live_run(node, run_gen);
        }
        node.live_run_gen = Some(node.run_gen);
        batch.live_in_batch.insert(uid.clone());
        let touched_numeric_display = apply_live_displays(node, batch, &uid, event);
        apply_live_progress(node, event, touched_numeric_display);
        apply_live_streams(node, event);
        batch.out.live.insert(uid);
    }

    /// `computing`: a run starts, unless a live frame of this batch already
    /// spoke for it.
    fn apply_computing_event(&mut self, batch: &mut StaleBatch, uid: Option<String>) {
        let Some(uid) = uid else { return };
        if !batch.live_in_batch.contains(&uid)
            && let Some(node) = self.nodes.get_mut(&uid)
        {
            node.live_run_gen = None;
            node.explicit_displays.clear();
            node.progress = None;
        }
        batch.out.nodes.insert(uid);
    }

    /// `display`: an explicit `ctx.display` of the key in `detail`.
    fn apply_display_event(&mut self, batch: &mut StaleBatch, uid: Option<String>, event: &J) {
        let Some(uid) = uid else { return };
        if let Some(key) = event["detail"].as_str() {
            if let Some(node) = self.nodes.get_mut(&uid) {
                node.explicit_displays.insert(key.to_string());
            }
            batch.display_keys_in_batch.entry(uid.clone()).or_default().insert(key.to_string());
        }
        batch.out.nodes.insert(uid);
    }

    /// `evaluated` / `failed`: a run ended.
    fn apply_terminal_event(&mut self, batch: &mut StaleBatch, uid: Option<String>) {
        let Some(uid) = uid else { return };
        if let Some(node) = self.nodes.get_mut(&uid) {
            if node.live_run_gen == Some(node.run_gen) {
                node.live_run_gen = None;
            } else {
                let kept = batch.display_keys_in_batch.get(&uid);
                node.explicit_displays.retain(|k| {
                    !node.displays.get(k).is_some_and(J::is_number) || kept.is_some_and(|s| s.contains(k))
                });
            }
        }
        batch.out.nodes.insert(uid);
    }

    /// Follow the events since the last sync (pushed ones, then
    /// `events.take`): read back what they made stale. Returns it.
    pub fn sync(&mut self, client: &mut dyn Client) -> Result<Stale, ViewError> {
        let mut events = client.pushed();
        let taken = client.call("events.take", json!({"since": self.seq}))?;
        events.extend(taken["events"].as_array().cloned().unwrap_or_default());
        // `dropped` from the reply, or from a pushed note that said the same
        // (P4): the log no longer holds every event after our sequence number,
        // so what is missing cannot be fetched -- read everything instead of
        // keeping a graph that silently lost an edit or a run's ending. The
        // flag is read whatever the reply says, so a note cannot leave it set.
        let note_said_dropped = client.needs_resync();
        if taken["dropped"].as_bool() == Some(true) || note_said_dropped {
            self.seq = taken["last"].as_u64().unwrap_or(self.seq);
            self.read_graph(client)?;
            return Ok(Stale { graph: true, ..Stale::default() });
        }
        let stale = self.stale(&events);
        self.apply(client, &stale)?;
        Ok(stale)
    }

    /// Read back what *stale* names.
    pub fn apply(&mut self, client: &mut dyn Client, stale: &Stale) -> Result<(), ViewError> {
        if stale.graph {
            self.read_graph(client)?;
        }
        for uid in &stale.removed {
            self.nodes.remove(uid);
            self.order.retain(|u| u != uid);
        }
        for uid in &stale.nodes {
            if self.nodes.contains_key(uid) && !stale.removed.contains(uid) {
                self.describe(client, uid)?;
            }
        }
        if let Some((revision, dirty)) = stale.history {
            self.revision = revision;
            self.dirty = dirty;
        }
        Ok(())
    }

    /// Add or replace *node* (after the others, if new): for tests and for
    /// a front end that builds a model without a server.
    pub fn insert(&mut self, node: NodeView) {
        if !self.nodes.contains_key(&node.uid) {
            self.order.push(node.uid.clone());
        }
        self.nodes.insert(node.uid.clone(), node);
    }

    /// The nodes in document order.
    pub fn ordered(&self) -> impl Iterator<Item = &NodeView> {
        self.order.iter().filter_map(|u| self.nodes.get(u))
    }

    /// The nodes as they are painted, backmost first ([`Self::raise`]).
    pub fn painted(&self) -> impl Iterator<Item = &NodeView> {
        let known: std::collections::HashSet<&str> = self.stack.iter().map(String::as_str).collect();
        let rest: Vec<&String> = self.order.iter().filter(|u| !known.contains(u.as_str())).collect();
        self.stack.iter().chain(rest).filter_map(|u| self.nodes.get(u))
    }

    /// Paint *uids* over the others, their own order kept; whether that
    /// changed anything. The document's order stays as it is.
    pub(crate) fn raise(&mut self, uids: &std::collections::BTreeSet<String>) -> bool {
        let old: Vec<String> = self.painted().map(|n| n.uid.clone()).collect();
        let (up, mut new): (Vec<String>, Vec<String>) = old.iter().cloned().partition(|u| uids.contains(u));
        new.extend(up);
        if new == old {
            return false;
        }
        self.stack = new;
        true
    }

    /// The wire into `dst.input`, if any.
    pub fn wire_into(&self, dst: &str, input: &str) -> Option<&WireView> {
        self.wires.iter().find(|w| w.dst == dst && w.input == input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// §17.3: every kind [`VIEW_EVENT_KINDS`] names is routed by
    /// [`GraphModel::apply_event`] and answered by
    /// [`StaleBatch::apply_view_event`]. A kind listed with no arm, or an arm
    /// with no kind, panics here on the debug assert rather than at a user's
    /// desk.
    #[test]
    fn every_view_event_kind_is_routed_and_answered() {
        for kind in VIEW_EVENT_KINDS {
            let event = json!({
                "seq": 1,
                "kind": kind,
                "uids": ["n1"],
                "uid": "n1",
                "reason": "a node kind needs the new build",
            });
            let stale = GraphModel::new().stale(std::slice::from_ref(&event));
            assert!(stale.view_asked(), "{kind} is not routed by apply_event");
            let mut batch = StaleBatch::default();
            batch.apply_view_event(&event);
            assert!(batch.out.view_asked(), "{kind} has no arm in apply_view_event");
        }
    }
}

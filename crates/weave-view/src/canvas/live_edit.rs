// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! What the places a node shows in have in common besides its values: the
//! value being dragged, and which sections and tabs are open.
//!
//! A drag lives here, not in the slider that is dragged. [`CanvasView::form`]
//! lays it over the node's values, so the node, its inspector and its
//! mirrors all show it in the same frame, and none of them has code for it.
//! The node gets it at most every [`SEND_EVERY`], and once more at the end;
//! one drag is one undo step (`param.drag`).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde_json::{Value as J, json};
use weave_component::{Choose, Commit, State};

use super::{CanvasView, measure};
use crate::client::{Client, ViewError};
use crate::graph::ParamView;

/// The least time between two values sent during a drag, unless
/// [`CanvasView::set_send_every`] says otherwise.
pub const SEND_EVERY: Duration = Duration::from_millis(33);

/// The codes of a method a server does not have.
const NO_METHOD: i64 = -32601;

/// One dragged value.
#[derive(Clone, Debug, PartialEq)]
struct Dragged {
    start: J,
    now: J,
    sent: J,
}

/// The drag under way: a pointer has one at a time.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveDrag {
    /// Its number, unlike any other's (`param.drag`'s `gesture`).
    gesture: u64,
    uid: String,
    commit: Commit,
    values: BTreeMap<String, Dragged>,
    last_sent: Option<Instant>,
}

/// The view state of a node's component: `(node, control)`.
type StateKey = (String, String);

/// The drag and the view state of a canvas.
#[derive(Debug)]
pub struct LiveEdits {
    drag: Option<LiveDrag>,
    /// The pointer has not let go of what it began to drag.
    held: bool,
    send_every: Duration,
    state: BTreeMap<StateKey, State>,
}

impl Default for LiveEdits {
    fn default() -> Self {
        LiveEdits { drag: None, held: false, send_every: SEND_EVERY, state: BTreeMap::new() }
    }
}

impl LiveEdits {
    /// *params* of node *uid* with what is being dragged in place of what
    /// the node holds; none when nothing of it is.
    pub(super) fn over(&self, uid: &str, params: &[ParamView]) -> Option<Vec<ParamView>> {
        let drag = self.drag.as_ref().filter(|d| d.uid == uid)?;
        let mut params = params.to_vec();
        for p in &mut params {
            if let Some(v) = drag.values.get(&p.name) {
                p.value = v.now.clone();
            }
        }
        Some(params)
    }
}

/// A gesture's number: another one each time, in this window and the others
/// of the session, and small enough for a JSON number.
fn new_gesture() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let micros = since.map_or(0, |d| d.as_micros() as u64);
    (micros + NEXT.fetch_add(1, Ordering::Relaxed)) & ((1 << 53) - 1)
}

impl<C: Client> CanvasView<C> {
    /// The view state of component *control* of node *uid*: open sections,
    /// current tabs. The same in every place it shows.
    pub fn view_state(&self, uid: &str, control: &str) -> Option<&State> {
        self.live.state.get(&(uid.to_string(), control.to_string()))
    }

    /// Set *name* of that state, and lay the node out for it.
    pub fn set_view_state(&mut self, uid: &str, control: &str, name: &str, value: J) {
        let state = self.live.state.entry((uid.to_string(), control.to_string())).or_default();
        state.insert(name.to_string(), value);
        measure::relayout(self);
    }

    /// Whether something of node *uid* is being dragged.
    pub fn is_dragging(&self, uid: &str) -> bool {
        self.live.drag.as_ref().is_some_and(|d| d.uid == uid)
    }

    /// Whether the pointer still holds what it began to drag, also after
    /// the drag itself was given up (Esc) or lost: what it does until it
    /// lets go changes nothing then.
    pub fn is_held(&self) -> bool {
        self.live.held
    }

    /// Send a drag's values at most this often.
    pub fn set_send_every(&mut self, every: Duration) {
        self.live.send_every = every;
    }

    /// Start dragging a value of node *uid*. A drag that was never let go
    /// ends first.
    pub fn begin_drag(&mut self, uid: &str, commit: Commit) -> Result<(), ViewError> {
        let ended = self.end_drag();
        self.live.held = true;
        if self.graph.nodes.contains_key(uid) {
            self.live.drag = Some(LiveDrag {
                gesture: new_gesture(),
                uid: uid.to_string(),
                commit,
                values: BTreeMap::new(),
                last_sent: None,
            });
        }
        ended
    }

    /// The drag moved control *name* to *value* (as `param.set` takes it):
    /// every place shows it now, the node hears of it in time.
    pub fn drag_to(&mut self, name: &str, value: J) -> Result<(), ViewError> {
        let Some(drag) = self.live.drag.as_mut() else { return Ok(()) };
        let Some(held) =
            self.graph.nodes.get(&drag.uid).and_then(|n| n.params.iter().find(|p| p.name == name))
        else {
            return Ok(());
        };
        let entry = drag.values.entry(name.to_string()).or_insert_with(|| Dragged {
            start: held.value.clone(),
            now: held.value.clone(),
            sent: held.value.clone(),
        });
        if entry.now == value {
            return Ok(());
        }
        entry.now = value;
        // What it shows may decide what else shows, and so the node's size.
        measure::relayout(self);
        self.flush_drag()
    }

    /// The value control *name* had when the drag began.
    pub fn drag_start(&self, name: &str) -> Option<&J> {
        self.live.drag.as_ref()?.values.get(name).map(|v| &v.start)
    }

    /// Send what the drag moved, if it is time to (a shell calls this as it
    /// polls, so the last move is not left waiting for the next one).
    pub fn flush_drag(&mut self) -> Result<(), ViewError> {
        let due = self.live.drag.as_ref().is_some_and(|d| {
            d.commit == Commit::Live && d.last_sent.is_none_or(|at| at.elapsed() >= self.live.send_every)
        });
        if due { self.send_drag() } else { Ok(()) }
    }

    fn send_drag(&mut self) -> Result<(), ViewError> {
        let Some(drag) = self.live.drag.as_mut() else { return Ok(()) };
        let mut moved = Vec::new();
        for (name, v) in drag.values.iter_mut().filter(|(_, v)| v.now != v.sent) {
            v.sent = v.now.clone();
            moved.push((name.clone(), v.now.clone()));
        }
        if moved.is_empty() {
            return Ok(());
        }
        drag.last_sent = Some(Instant::now());
        let (uid, gesture) = (drag.uid.clone(), drag.gesture);
        for (name, value) in moved {
            if let Err(e) = self.drag_call(&uid, &name, value, gesture, false) {
                // Refused: every place shows the node's own value again.
                self.live.drag = None;
                measure::relayout(self);
                return Err(e);
            }
        }
        self.sync()?;
        Ok(())
    }

    /// One `param.drag`, or `param.set` for a server without it (1.0): its
    /// undo steps are then those of its merge window.
    fn drag_call(
        &mut self,
        uid: &str,
        name: &str,
        value: J,
        gesture: u64,
        cancel: bool,
    ) -> Result<(), ViewError> {
        let mut params = json!({"uid": uid, "name": name, "value": value.clone(), "gesture": gesture});
        if cancel {
            params["cancel"] = json!(true);
        }
        match self.client.call("param.drag", params) {
            Err(e) if e.code == NO_METHOD || e.code == ViewError::UNSUPPORTED => {
                self.client.call("param.set", json!({"uid": uid, "name": name, "value": value})).map(|_| ())
            }
            other => other.map(|_| ()),
        }
    }

    /// The pointer let go: the last value goes to the node, and every place
    /// shows what the node made of it.
    pub fn end_drag(&mut self) -> Result<(), ViewError> {
        self.live.held = false;
        if self.live.drag.is_none() {
            return Ok(());
        }
        let sent = self.send_drag();
        self.live.drag = None;
        measure::relayout(self);
        sent
    }

    /// Give the drag up (Esc): the values it started with, no undo step.
    /// Whether there was one.
    pub fn cancel_drag(&mut self) -> Result<bool, ViewError> {
        let Some(drag) = self.live.drag.take() else { return Ok(false) };
        let sent: Vec<_> = drag.values.iter().filter(|(_, v)| v.sent != v.start).collect();
        let last = sent.len().saturating_sub(1);
        let mut out = Ok(true);
        for (i, (name, v)) in sent.into_iter().enumerate() {
            // The step goes with the last value put back.
            if let Err(e) = self.drag_call(&drag.uid, name, v.start.clone(), drag.gesture, i == last) {
                out = Err(e);
            }
        }
        self.sync()?;
        measure::relayout(self);
        out
    }

    /// Do what a click in a drawing asks for: set its values, then press its
    /// button, as one undo step.
    pub fn choose(&mut self, uid: &str, choice: &Choose) -> Result<(), ViewError> {
        self.end_drag()?;
        let several = choice.set.len() + usize::from(choice.press.is_some()) > 1;
        if several {
            self.client.call("history.begin", json!({"label": "Choose"}))?;
        }
        let mut done = Ok(());
        for (name, value) in &choice.set {
            let set = json!({"uid": uid, "name": name, "value": value});
            done = done.and_then(|()| self.client.call("param.set", set).map(|_| ()));
        }
        if let Some(action) = &choice.press {
            let press = json!({"uid": uid, "action": action});
            done = done.and_then(|()| self.client.call("node.press", press).map(|_| ()));
        }
        if several {
            // Closed also when something was refused.
            let closed = self.client.call("history.end", json!({})).map(|_| ());
            done = done.and(closed);
        }
        self.sync()?;
        done
    }

    /// End the drag when what it holds can no longer be changed: the node
    /// went, a wire took the value over, or it was disabled. The node keeps
    /// the last value it was sent. The view state of nodes that went goes too.
    pub(super) fn retain_live(&mut self) {
        let nodes = &self.graph.nodes;
        self.live.state.retain(|(uid, _), _| nodes.contains_key(uid));
        let lost = self.live.drag.as_ref().is_some_and(|d| {
            let Some(node) = nodes.get(&d.uid) else { return true };
            d.values.keys().any(|name| {
                let wired = node.inputs.iter().any(|p| p.connected && p.name == *name);
                node.params
                    .iter()
                    .find(|p| p.name == *name)
                    .is_none_or(|p| !p.enabled || (p.backs_input && wired))
            })
        });
        if lost {
            self.live.drag = None;
        }
    }
}

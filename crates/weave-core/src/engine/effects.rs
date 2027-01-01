// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! What an edit or an evaluation leaves behind, besides computed values: the
//! events a host is told about, the dirtiness that spreads downstream, and the
//! effects a hook asks for.
//!
//! Dirty propagation is the Python worklist walk, rule for rule (`set_dirty`,
//! `mark_downstream_dirty`): it stops at a node that is already dirty, and the
//! downstream walk is an explicit stack, so a long chain does not run out of
//! depth.  A hook's [`UiEffect`]s are applied in the order it asked them
//! ([`Effects::apply_ui`]), which is also where one node can wake another
//! ([`Effects::pulse_with`], [`Effects::wake`]) and where an edit of a
//! structure key turns into a shape ([`ShapeSession`]).

use super::*;

use super::eval::{EvalCtx, Evaluator};
use super::events::EventLog;

use crate::node::LiveEffect;

/// The engine's effects on the graph and on the host: the event log, dirty
/// propagation, and the UI effects a hook asks for.
#[derive(Default)]
pub(super) struct Effects {
    /// The queue a host drains ([`EventLog`]).
    pub(super) log: EventLog,
    /// A host (the canvas) decides what evaluates and when: a pull never
    /// evaluates a dirty source, it serves the cache; and the host keeps
    /// the dirty flags (wiring does not dirty anything).
    pub(super) host_driven: bool,
    /// While this is a list, a node a hook or a pulse wakes is put on it
    /// instead of run ([`Engine::defer_runs`]).
    pub(super) deferred: Option<Vec<NodeId>>,
    /// How many `on_stream` forwards are in flight (a wire cycle between
    /// stream readers stops at [`STREAM_HOPS`] instead of recursing).
    hops: usize,
}

impl Effects {
    // ── events ───────────────────────────────────────────────────

    /// Tell the host, if it asked to be told ([`EventLog::emit`]).
    pub(super) fn emit(&mut self, event: Event) {
        self.log.emit(event);
    }

    // ── dirty propagation ────────────────────────────────────────

    /// Mark the node and its downstream closure dirty (stops at a node
    /// that is already dirty).
    pub(super) fn set_dirty(&mut self, topo: &mut Topology, id: NodeId) {
        let host_driven = self.host_driven;
        let Ok(node) = topo.node_mut(id) else { return };
        if node.computing && !host_driven {
            if node.detached.is_some() {
                node.inputs_changed = true;
            } else {
                node.rerun = true;
            }
        }
        let cleared_failure = std::mem::take(&mut node.failed_unchanged);
        if node.dirty && !cleared_failure {
            return;
        }
        if !node.dirty {
            node.dirty = true;
            self.emit(Event::Dirty(id));
        }
        self.mark_downstream_dirty(topo, id);
    }

    /// Dirty the whole downstream closure of `id` -- iteratively, and clear
    /// cached failures so changed inputs or settings make failed nodes run
    /// again on the next pull.
    pub(super) fn mark_downstream_dirty(&mut self, topo: &mut Topology, id: NodeId) {
        self.mark_downstream_dirty_inner(topo, id, true);
    }

    /// As [`Effects::mark_downstream_dirty`], without clearing
    /// `failed_unchanged` on already-failed nodes (used after a failure, so a
    /// cycle or repeated failure cannot bounce a failed node back into being
    /// pullable).
    pub(super) fn mark_downstream_dirty_on_failure(&mut self, topo: &mut Topology, id: NodeId) {
        self.mark_downstream_dirty_inner(topo, id, false);
    }

    fn mark_downstream_dirty_inner(&mut self, topo: &mut Topology, id: NodeId, clear_failure: bool) {
        let mut stack = vec![id];
        let mut seen = HashSet::from([id]);
        while let Some(node) = stack.pop() {
            for downstream in topo.dirty_successors(node) {
                if !seen.insert(downstream) {
                    continue;
                }
                let host_driven = self.host_driven;
                let d = topo.n_mut(downstream);
                if d.computing && !host_driven {
                    if d.detached.is_some() {
                        d.inputs_changed = true;
                    } else {
                        d.rerun = true;
                    }
                }
                let cleared_failure =
                    if clear_failure { std::mem::take(&mut d.failed_unchanged) } else { false };
                if !d.dirty || cleared_failure {
                    if !d.dirty {
                        d.dirty = true;
                        self.emit(Event::Dirty(downstream));
                    }
                    stack.push(downstream);
                }
            }
        }
    }

    /// The downstream dirty walk for a host that runs a hook on every node
    /// it reaches (R5c-5; see [`Engine::walk_dirty`]).
    pub(super) fn walk_dirty(
        &mut self,
        topo: &mut Topology,
        root: NodeId,
    ) -> Result<Vec<(NodeId, bool)>, EngineError> {
        topo.node(root)?;
        let mut visits = Vec::new();
        let mut stack = vec![root];
        let mut seen = HashSet::from([root]);
        while let Some(node) = stack.pop() {
            for downstream in topo.dirty_successors(node) {
                if !seen.insert(downstream) {
                    continue;
                }
                let d = topo.n_mut(downstream);
                let cleared_failure = std::mem::take(&mut d.failed_unchanged);
                let turned = !d.dirty;
                d.dirty = true;
                visits.push((downstream, turned));
                if turned || cleared_failure {
                    if turned {
                        self.emit(Event::Dirty(downstream));
                    }
                    stack.push(downstream);
                }
            }
        }
        Ok(visits)
    }

    /// A wire into `dst.input` was made: say so and, unless the host
    /// propagates dirtiness itself, dirty the target and everything below
    /// it (`set_dirty` stops at a dirty node; new wiring must still reach
    /// everything downstream of the target).
    pub(super) fn wired(&mut self, topo: &mut Topology, dst: NodeId, input: &str) {
        self.emit(Event::Wire(dst, input.to_string()));
        if !self.host_driven {
            self.set_dirty(topo, dst);
            self.mark_downstream_dirty(topo, dst);
        }
    }

    /// The wire into `dst.input` was cut: say so and, unless the host
    /// drives it, dirty the target.
    pub(super) fn cut(&mut self, topo: &mut Topology, dst: NodeId, input: &str) {
        self.emit(Event::Wire(dst, input.to_string()));
        if !self.host_driven {
            self.set_dirty(topo, dst);
        }
    }

    /// A user state change (see [`Engine::set_state`]).
    pub(super) fn set_state(
        &mut self,
        topo: &mut Topology,
        id: NodeId,
        state: NodeState,
    ) -> Result<(), EngineError> {
        if self.host_driven {
            // The host's own state change does the snapshot, the dirtying
            // and the repaint, and writes the state back (set_state_quiet).
            topo.node(id)?;
            self.emit(Event::State(id, state));
            return Ok(());
        }
        if topo.node(id)?.state == state {
            return Ok(());
        }
        if state == NodeState::Disabled {
            Evaluator::cancel_detached(topo, id)?;
        }
        let node = topo.n_mut(id);
        if state == NodeState::Disabled {
            node.store.snapshot_valid(&node.cache);
        }
        node.state = state;
        node.dirty = true;
        node.failed_unchanged = false;
        self.emit(Event::Dirty(id));
        self.mark_downstream_dirty(topo, id);
        Ok(())
    }

    // ── hooks, exec and streams ──────────────────────────────────

    /// Apply what a hook asked, in order (see [`Engine::apply_ui`]).
    pub(super) fn apply_ui(
        &mut self,
        eval: &mut Evaluator,
        ctx: &mut EvalCtx<'_>,
        id: NodeId,
        effects: Vec<UiEffect>,
    ) -> Result<(), EngineError> {
        ctx.topo.node(id)?;
        let mut first_error = None;
        for effect in effects {
            if !ctx.topo.contains(id) {
                break;
            }
            match effect {
                UiEffect::Display(name, value) => self.show(ctx.topo, id, name, value),
                UiEffect::Set(name, value) => {
                    if let Err(e) =
                        ShapeSession::new(&mut *ctx.topo, ctx.types, self).set_param(id, &name, value)
                    {
                        first_error.get_or_insert(e);
                    }
                }
                UiEffect::Enabled(name, enabled) => self.enable_control(ctx.topo, id, name, enabled),
                UiEffect::Label(name, text) => self.relabel(ctx.topo, id, name, text),
                UiEffect::Busy(busy) => self.show_activity(ctx.topo, id, busy),
                UiEffect::Execute => self.wake(eval, ctx, id)?,
                UiEffect::Pulse(port, payload) => self.pulse_with(eval, ctx, id, &port, &payload)?,
                UiEffect::Stream(port, value) => {
                    ctx.topo.n_mut(id).store.streams.push((port.clone(), value.clone()));
                    self.forward_stream(eval, ctx, id, &port, &value);
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// `display`: a value the hook showed.  The event names it, so a view
    /// redraws that one control.
    fn show(&mut self, topo: &mut Topology, id: NodeId, name: String, value: Value) {
        let node = topo.n_mut(id);
        if node.computing {
            node.displays_written.insert(name.clone());
        }
        node.store.displays.insert(name.clone(), value);
        self.emit(Event::Display(id, name));
    }

    /// `set_enabled`: a control takes edits and presses, or does not.
    fn enable_control(&mut self, topo: &mut Topology, id: NodeId, name: String, enabled: bool) {
        if let Ok(true) = topo.n_mut(id).store.set_enabled(id, &name, enabled) {
            self.emit(Event::Ui(id, name));
        }
    }

    /// `set_label`: an action's caption.
    fn relabel(&mut self, topo: &mut Topology, id: NodeId, name: String, text: String) {
        if topo.n_mut(id).store.set_label(&name, &text) {
            self.emit(Event::Ui(id, name));
        }
    }

    /// `set_busy`: the node's activity indicator.
    fn show_activity(&mut self, topo: &mut Topology, id: NodeId, busy: bool) {
        if topo.n_mut(id).store.set_activity(busy) {
            self.emit(Event::Activity(id));
        }
    }

    /// Fire output `port`'s pulse, carrying `payload` (see
    /// [`Engine::pulse_with`]).
    pub(super) fn pulse_with(
        &mut self,
        eval: &mut Evaluator,
        ctx: &mut EvalCtx<'_>,
        id: NodeId,
        port: &str,
        payload: &Value,
    ) -> Result<(), EngineError> {
        let targets: Vec<(NodeId, String)> = match ctx.topo.node(id)?.outputs.iter().find(|p| p.name == port)
        {
            Some(p) => p.targets.clone(),
            None => return Ok(()),
        };
        let mut seen = HashSet::new();
        for (dst, in_port) in targets {
            if !ctx.topo.contains(dst) {
                continue;
            }
            // A node that reads pulses decides for itself (a *stop* pulse
            // must not start a run), so the default never runs it too.
            let node = ctx.topo.n(dst);
            if let Some(hooks) = node.hooks.clone().filter(|h| h.wants_pulse()) {
                let mut ui = node.store.ui(&node.cache);
                // A hook that raises leaves the pulse applied: a pulse is a
                // wake-up, not a call whose result the upstream waits on.
                let _ = hooks.on_pulse(&in_port, payload, &mut ui);
                let _ = self.apply_ui(eval, ctx, dst, ui.into_effects());
            } else if seen.insert(dst) {
                if node.manual {
                    self.wake(eval, ctx, dst)?;
                } else {
                    self.set_dirty(ctx.topo, dst);
                }
            }
        }
        Ok(())
    }

    /// Forward a live chunk on `id`'s output `port` to the nodes wired to it
    /// that read streams ([`Hooks::on_stream`], §17.2), applying what each
    /// asks; their displays reach the host as the upstream's own do. Nodes
    /// that do not read streams, and disabled ones, are left alone.
    fn forward_stream(
        &mut self,
        eval: &mut Evaluator,
        ctx: &mut EvalCtx<'_>,
        id: NodeId,
        port: &str,
        value: &Value,
    ) {
        if self.hops >= STREAM_HOPS {
            return;
        }
        self.hops += 1;
        for (dst, in_port) in ctx.topo.targets_of(id, port).unwrap_or_default() {
            if !ctx.topo.contains(dst) || ctx.topo.n(dst).state == NodeState::Disabled {
                continue;
            }
            let node = ctx.topo.n(dst);
            let Some(hooks) = node.hooks.clone().filter(|h| h.wants_stream()) else { continue };
            let mut ui = node.store.ui(&node.cache);
            // A hook that raises must not fail the run it was reading.
            let _ = hooks.on_stream(&in_port, value, &mut ui);
            let _ = self.apply_ui(eval, ctx, dst, ui.into_effects());
        }
        self.hops -= 1;
    }

    /// Run the node now (`ui.execute()`, a pulse at a manual node). A node
    /// that is computing is only marked dirty, as in Python, where the
    /// evaluation guard turns the nested run away; a host-driven engine
    /// asks its host to run it (`Event::Execute`), and one that defers runs
    /// ([`Engine::defer_runs`]) notes it for its caller.
    fn wake(&mut self, eval: &mut Evaluator, ctx: &mut EvalCtx<'_>, id: NodeId) -> Result<(), EngineError> {
        if ctx.topo.n(id).computing {
            self.set_dirty(ctx.topo, id);
        } else if self.host_driven {
            self.emit(Event::Execute(id));
        } else if let Some(deferred) = &mut self.deferred {
            deferred.push(id);
        } else {
            eval.trigger(ctx, self, id)?;
        }
        Ok(())
    }

    /// Apply a live effect emitted mid-compute (see [`Engine::apply_live`]).
    pub(super) fn apply_live(
        &mut self,
        eval: &mut Evaluator,
        ctx: &mut EvalCtx<'_>,
        frame: &LiveFrame,
    ) -> bool {
        if !ctx.topo.contains(frame.node) {
            return false;
        }
        {
            let node = ctx.topo.n(frame.node);
            if !node.computing || node.run_gen != frame.run_gen || node.rerun {
                return false;
            }
        }
        match &frame.effect {
            LiveEffect::Display { name, value } => {
                let node = ctx.topo.n_mut(frame.node);
                node.displays_written.insert(name.clone());
                node.store.displays.insert(name.clone(), value.clone());
                self.emit(Event::Display(frame.node, name.clone()));
            }
            LiveEffect::Progress { percent } => {
                ctx.topo.n_mut(frame.node).store.progress = *percent;
            }
            LiveEffect::Stream { port, value } => {
                ctx.topo.n_mut(frame.node).store.streams.push((port.clone(), value.clone()));
                // §17.2: a reader downstream (a chat display, a hook
                // monitor) sees the chunk while this node is still
                // computing, and its displays reach the host now.
                self.forward_stream(eval, ctx, frame.node, port, value);
            }
            // A run's ending is not a live effect: it is applied by
            // `finish_detached`, checked against `run_gen`.
            LiveEffect::Complete(_) => return false,
        }
        true
    }

    /// The displays, streams and progress a compute left, whatever its
    /// outcome.
    pub(super) fn apply_compute_effects(
        &mut self,
        eval: &mut Evaluator,
        ctx: &mut EvalCtx<'_>,
        id: NodeId,
        compute: Context,
    ) {
        let mut shown = Vec::new();
        let streams = compute.streams;
        {
            let node = ctx.topo.n_mut(id);
            for (name, value) in compute.displays {
                node.displays_written.insert(name.clone());
                node.store.displays.insert(name.clone(), value);
                shown.push(name);
            }
            node.store.streams.extend(streams.iter().cloned());
            if let Some(p) = compute.progress {
                node.store.progress = p;
            }
        }
        for name in shown {
            self.emit(Event::Display(id, name));
        }
        // Chunks gathered while no live channel was attached reach the nodes
        // that read streams, as the live ones did (`forward_stream`).
        for (port, value) in streams {
            self.forward_stream(eval, ctx, id, &port, &value);
        }
    }

    /// Reset every non-persisted display that the current run did not write
    /// itself: text displays become empty text (so defaults such as "Waiting
    /// for input", "Ready" or "Idle" never appear beside an error), and all
    /// other displays go back to their declared default. Emits
    /// `Event::Display` for each one that changed.
    pub(super) fn reset_unwritten_displays(&mut self, topo: &mut Topology, id: NodeId) {
        let reset: Vec<String> = {
            let node = topo.n_mut(id);
            let mut out = Vec::new();
            for (name, param) in &node.store.params {
                if param.role != Role::Display || param.persist || node.displays_written.contains(name) {
                    continue;
                }
                let target = match &param.default {
                    Value::Str(_) => Value::str(""),
                    other => other.clone(),
                };
                let changed = match node.store.displays.get(name) {
                    Some(cur) => {
                        std::mem::discriminant(cur) != std::mem::discriminant(&target) || *cur != target
                    }
                    None => true,
                };
                if changed {
                    node.store.displays.insert(name.clone(), target);
                    out.push(name.clone());
                }
            }
            out
        };
        for name in reset {
            self.emit(Event::Display(id, name));
        }
    }
}

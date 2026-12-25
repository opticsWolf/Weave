// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Undo history with fence-aware macros: the V6 `canvas/undo_manager.py`,
//! without Qt.
//!
//! The Python `UndoManager` is a command stack plus a set of timers: it
//! opens a macro on the first change, closes it once the evaluation fence
//! has been idle and the macro has stopped growing for two ticks, merges
//! rapid value changes inside a 600 ms window, folds runs of coalescing
//! changes, blocks value echoes while an undo settles, defers structural
//! edits that arrive meanwhile, and tracks a revision against a clean
//! mark. All of that is a state machine; the timers only decide *when* it
//! steps.
//!
//! [`History`] is that state machine. The host owns the clock: it calls
//! [`History::tick`] with the current time and the fence count, whenever
//! it likes (a 0 ms timer, a frame callback, a test loop). Nothing here
//! sleeps, posts or spawns. A change is recorded *after* it has been
//! applied, with the operations that redo and undo it ([`Change`]);
//! [`History::undo`] and [`History::redo`] hand back the operations to
//! apply. What an operation is belongs to the caller (`O`); the
//! [`crate::document`] module supplies the graph operations.
//!
//! Deliberate differences from the Python manager:
//!
//! * An explicit macro ([`History::begin_macro`]) stays open until
//!   [`History::end_macro`]; the Python one can be closed early by the
//!   stability check while its body is still running.
//! * The fence wait is measured in time, not retries, so it means the
//!   same at any tick rate. It is a budget *without progress*
//!   (`fence_budget_ms`): any change of the fence count, or the macro
//!   growing, restarts it, so a long cascade that keeps moving is not cut
//!   off, while `fence_hard_limit_ms` still ends a wait that "progresses"
//!   forever. A wait ends only after `min_busy_ticks` busy ticks, so the
//!   first tick after a stalled event loop cannot force a close on its
//!   own. There is no leak audit: fence tokens release themselves
//!   ([`crate::fence`]).
//! * An undo/redo whose operations fail is put back where it was
//!   ([`History::undo_failed`] / [`History::redo_failed`]); Python drops
//!   the command.

use std::collections::VecDeque;

/// Tuning, with the Python manager's values as defaults.
#[derive(Clone, Debug)]
pub struct HistoryConfig {
    /// Undo depth (`max_steps`); the oldest entry falls off.
    pub max_steps: usize,
    /// Window in which repeated changes of one value merge (`merge_window_ms`).
    pub merge_window_ms: u64,
    /// Consecutive idle-fence ticks before a macro or a restore completes.
    pub stable_ticks: u32,
    /// How long a busy fence may go *without progress* (its count moving,
    /// the macro growing) before the wait ends anyway. The
    /// Python manager's 20 retries of 500 ms.
    pub fence_budget_ms: u64,
    /// The longest a single wait may last however much progress it makes
    /// (a node that re-fires forever keeps "progressing").
    pub fence_hard_limit_ms: u64,
    /// Busy ticks the host must have shown since the last progress before
    /// a wait may end: one late tick after a stalled event loop is not
    /// evidence that the fence is stuck.
    pub min_busy_ticks: u32,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        HistoryConfig {
            max_steps: 100,
            merge_window_ms: 600,
            stable_ticks: 2,
            fence_budget_ms: 10_000,
            fence_hard_limit_ms: 120_000,
            min_busy_ticks: 3,
        }
    }
}

/// One wait on a busy fence: when it began, when it last moved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FenceWait {
    /// First busy tick of this wait; the hard limit runs from here.
    started: Option<u64>,
    /// Last progress; the budget runs from here.
    progress_at: u64,
    last_fence: usize,
    /// Busy ticks observed since the last progress.
    busy_ticks: u32,
    /// Busy ticks observed in this whole wait.
    total_ticks: u32,
}

impl FenceWait {
    /// One tick with `fence` evaluations in flight. `progressed` is
    /// progress the caller saw itself (the macro grew). Returns whether
    /// the wait should end now.
    fn expired(&mut self, cfg: &HistoryConfig, now: u64, fence: usize, progressed: bool) -> bool {
        let started = *self.started.get_or_insert(now);
        // Any movement of the count is activity: an evaluation finished,
        // or the cascade started the next one. Only a count that sits still
        // is a stuck fence. (The first busy tick, or busy again after an
        // idle one, moves it from 0.)
        if progressed || fence != self.last_fence {
            self.progress_at = now;
            self.busy_ticks = 0;
        }
        self.last_fence = fence;
        self.busy_ticks += 1;
        self.total_ticks += 1;
        let stalled = self.busy_ticks >= cfg.min_busy_ticks
            && now.saturating_sub(self.progress_at) > cfg.fence_budget_ms;
        let too_long =
            self.total_ticks >= cfg.min_busy_ticks && now.saturating_sub(started) > cfg.fence_hard_limit_ms;
        stalled || too_long
    }

    /// The fence was idle on this tick (the wait itself goes on).
    fn idle(&mut self) {
        self.last_fence = 0;
    }
}

/// How consecutive changes of one value fold together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coalesce {
    /// Merge only inside the time window (slider drags).
    Window,
    /// Fold the whole unbroken run into one entry, however slow
    /// (`WidgetBinding.coalesce_undo`: browsing a list).
    Run,
    /// A run value whose rule said "not part of the run": it starts a new
    /// entry, which later `Run` changes of the same value can fold into
    /// (a `coalesce_undo` callable returning false).
    RunBreak,
    /// Every change of one gesture (a drag) is one entry, however slow it is
    /// and however many values of the node it moves. The number names the
    /// gesture; any other edit in between ends the fold.
    Gesture(u64),
}

/// What kind of change, for merging and for the fence wait.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// One value of one node (`WidgetValueCommand`): `(node uid, name)`.
    Value { node: String, name: String, coalesce: Coalesce },
    /// Graph structure: nodes, wires, states. Waits on the fence.
    Structure,
    /// Layout only (move, resize, minimize, title): cannot start a
    /// compute, so its undo does not wait on the fence.
    Ui,
}

/// One applied edit: what redoes it and what undoes it.
#[derive(Clone, Debug)]
pub struct Change<O> {
    pub label: String,
    pub kind: Kind,
    /// Applied in order to redo.
    pub forward: Vec<O>,
    /// Applied in order to undo.
    pub inverse: Vec<O>,
}

impl<O> Change<O> {
    fn affects_dataflow(&self) -> bool {
        !matches!(self.kind, Kind::Ui)
    }

    fn value_key(&self) -> Option<(&str, &str)> {
        match &self.kind {
            Kind::Value { node, name, .. } => Some((node, name)),
            _ => None,
        }
    }
}

/// One step of history: a single change or a macro of several.
#[derive(Clone, Debug)]
pub struct Entry<O> {
    pub label: String,
    pub changes: Vec<Change<O>>,
}

impl<O: Clone> Entry<O> {
    fn affects_dataflow(&self) -> bool {
        self.changes.iter().any(Change::affects_dataflow)
    }

    /// The `(node, name)` of a `Coalesce::Run` change this entry leads with.
    fn run_lead(&self) -> Option<(String, String)> {
        match self.changes.first().map(|c| &c.kind) {
            Some(Kind::Value { node, name, coalesce: Coalesce::Run | Coalesce::RunBreak }) => {
                Some((node.clone(), name.clone()))
            }
            _ => None,
        }
    }

    /// The gesture and node this entry belongs to, when one gesture made all
    /// of it.
    fn gesture(&self) -> Option<(u64, String)> {
        let of = |c: &Change<O>| match &c.kind {
            Kind::Value { node, coalesce: Coalesce::Gesture(g), .. } => Some((*g, node.clone())),
            _ => None,
        };
        let first = of(self.changes.first()?)?;
        self.changes.iter().all(|c| of(c).as_ref() == Some(&first)).then_some(first)
    }

    /// Whether the lead change asked to join a run (as opposed to break it).
    fn joins_run(&self) -> bool {
        matches!(self.changes.first().map(|c| &c.kind), Some(Kind::Value { coalesce: Coalesce::Run, .. }))
    }

    /// A single value change outside a run: what the time window merges.
    fn window_key(&self) -> Option<(String, String)> {
        match self.changes.as_slice() {
            [c] => match &c.kind {
                Kind::Value { node, name, coalesce: Coalesce::Window } => Some((node.clone(), name.clone())),
                _ => None,
            },
            _ => None,
        }
    }

    /// Operations that undo the entry: changes in reverse, each change's
    /// inverse in its own order.
    pub fn undo_ops(&self) -> Vec<O> {
        self.changes.iter().rev().flat_map(|c| c.inverse.iter().cloned()).collect()
    }

    pub fn redo_ops(&self) -> Vec<O> {
        self.changes.iter().flat_map(|c| c.forward.iter().cloned()).collect()
    }

    /// Every op the entry mentions, forward and inverse: what it touches.
    pub fn all_ops(&self) -> Vec<O> {
        self.changes.iter().flat_map(|c| c.forward.iter().chain(c.inverse.iter()).cloned()).collect()
    }
}

/// What [`History::push`] did with a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pushed {
    /// Joined the open macro (opening one if needed).
    Collected,
    /// Merged into the top entry (time window).
    Merged,
    /// A value change echoed while an undo/redo settles: not recorded.
    Dropped,
    /// A structural change during an undo/redo: recorded once it settles.
    Deferred,
}

/// Something the host may want to show or log.
#[derive(Clone, Debug, PartialEq)]
pub enum HistoryEvent {
    /// Revision or clean mark moved (window title, autosave).
    Changed {
        revision: i64,
        dirty: bool,
    },
    MacroClosed {
        label: String,
        changes: usize,
        forced: bool,
    },
    /// An undo/redo finished settling; deferred changes were recorded.
    RestoreSettled {
        replayed: usize,
        forced: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    /// Waiting for the fence (UI-only restores skip this).
    Waiting,
    /// The fence was idle once; confirm on the next tick.
    Confirming,
    /// Settled; leaves on the next tick (lets host echoes drain).
    Quiescent {
        forced: bool,
    },
}

pub struct History<O> {
    cfg: HistoryConfig,
    undo: VecDeque<Entry<O>>,
    redo: Vec<Entry<O>>,

    in_macro: bool,
    explicit_macro: bool,
    explicit_ended: bool,
    macro_label: String,
    macro_changes: Vec<Change<O>>,
    stability: u32,
    last_macro_size: usize,
    macro_wait: FenceWait,
    /// Macro size the last busy tick saw (growth is progress).
    macro_wait_size: usize,
    restore_wait: FenceWait,

    merge_deadline: Option<u64>,
    run_key: Option<(String, String)>,
    /// The gesture the top entry may still grow with: any other entry, a
    /// save, an undo or a redo ends it.
    gesture_key: Option<(u64, String)>,

    phase: Phase,
    deferred: Vec<Change<O>>,
    /// Forward and inverse ops of the entry being undone or redone (scope).
    restoring_ops: Vec<O>,

    revision: i64,
    generation: u64,
    clean_revision: Option<i64>,
    now: u64,
    events: Vec<HistoryEvent>,
}

impl<O: Clone> Default for History<O> {
    fn default() -> Self {
        Self::new(HistoryConfig::default())
    }
}

impl<O: Clone> History<O> {
    pub fn new(cfg: HistoryConfig) -> Self {
        History {
            cfg,
            undo: VecDeque::new(),
            redo: Vec::new(),
            in_macro: false,
            explicit_macro: false,
            explicit_ended: false,
            macro_label: String::new(),
            macro_changes: Vec::new(),
            stability: 0,
            last_macro_size: 0,
            macro_wait: FenceWait::default(),
            macro_wait_size: 0,
            restore_wait: FenceWait::default(),
            merge_deadline: None,
            run_key: None,
            gesture_key: None,
            phase: Phase::Idle,
            deferred: Vec::new(),
            restoring_ops: Vec::new(),
            revision: 0,
            generation: 0,
            clean_revision: Some(0),
            now: 0,
            events: Vec::new(),
        }
    }

    pub fn config(&self) -> &HistoryConfig {
        &self.cfg
    }

    /// Change how long a busy fence is waited on (the host's breaker).
    pub fn set_fence_budget_ms(&mut self, ms: u64) {
        self.cfg.fence_budget_ms = ms;
    }

    // ── recording ─────────────────────────────────────────────────

    /// Record an applied change. Never applies anything.
    pub fn push(&mut self, change: Change<O>, now: u64) -> Pushed {
        self.now = self.now.max(now);
        if self.restoring() {
            if matches!(change.kind, Kind::Value { .. }) {
                return Pushed::Dropped;
            }
            self.deferred.push(change);
            return Pushed::Deferred;
        }
        if self.try_window_merge_change(&change) {
            return Pushed::Merged;
        }
        if !self.in_macro {
            let label = format!("Auto: {}", change.label);
            self.open_macro(label, false);
        }
        self.macro_changes.push(change);
        self.stability = 0;
        Pushed::Collected
    }

    /// Open an explicit macro; it closes after [`History::end_macro`]
    /// once the fence is idle. Ignored while one is open.
    pub fn begin_macro(&mut self, label: &str) {
        if self.in_macro {
            return;
        }
        self.open_macro(label.to_string(), true);
    }

    pub fn end_macro(&mut self) {
        if self.in_macro && self.explicit_macro {
            self.explicit_ended = true;
            self.stability = 0;
        }
    }

    fn open_macro(&mut self, label: String, explicit: bool) {
        self.close_merge_window();
        self.in_macro = true;
        self.explicit_macro = explicit;
        self.explicit_ended = false;
        self.macro_label = label;
        self.macro_changes.clear();
        self.stability = 0;
        self.last_macro_size = 0;
        self.macro_wait = FenceWait::default();
        self.macro_wait_size = 0;
    }

    // ── time ──────────────────────────────────────────────────────

    /// Advance: close a settled macro, settle a restore, expire the merge
    /// window. `fence` is the number of evaluations in flight.
    pub fn tick(&mut self, now: u64, fence: usize) {
        self.now = self.now.max(now);
        if let Some(deadline) = self.merge_deadline
            && self.now > deadline
        {
            self.merge_deadline = None;
        }
        self.tick_macro(fence);
        self.tick_restore(fence);
    }

    fn tick_macro(&mut self, fence: usize) {
        if !self.in_macro || (self.explicit_macro && !self.explicit_ended) {
            return;
        }
        if fence > 0 {
            self.stability = 0;
            let size = self.macro_changes.len();
            let grew = size > self.macro_wait_size;
            self.macro_wait_size = size;
            if self.macro_wait.expired(&self.cfg, self.now, fence, grew) {
                self.finalize_macro(true);
            }
            return;
        }
        self.macro_wait.idle();
        self.stability += 1;
        if self.stability < self.cfg.stable_ticks {
            return;
        }
        let size = self.macro_changes.len();
        if size > self.last_macro_size {
            self.last_macro_size = size;
            self.stability = 0;
            return;
        }
        self.finalize_macro(false);
    }

    fn tick_restore(&mut self, fence: usize) {
        match self.phase {
            Phase::Idle => {}
            Phase::Waiting | Phase::Confirming if fence > 0 => {
                self.phase = if self.restore_wait.expired(&self.cfg, self.now, fence, false) {
                    Phase::Quiescent { forced: true }
                } else {
                    Phase::Waiting
                };
            }
            Phase::Waiting => {
                self.restore_wait.idle();
                self.phase = Phase::Confirming;
            }
            Phase::Confirming => self.phase = Phase::Quiescent { forced: false },
            Phase::Quiescent { forced } => {
                self.phase = Phase::Idle;
                self.restoring_ops.clear();
                let deferred = std::mem::take(&mut self.deferred);
                let replayed = deferred.len();
                let now = self.now;
                for change in deferred {
                    self.push(change, now);
                }
                self.events.push(HistoryEvent::RestoreSettled { replayed, forced });
            }
        }
    }

    // ── closing a macro ───────────────────────────────────────────

    /// Close the open macro now (before undo, save, or a forced close).
    pub fn force_close_macro(&mut self) {
        if self.in_macro {
            self.finalize_macro(false);
        }
    }

    fn finalize_macro(&mut self, forced: bool) {
        self.in_macro = false;
        self.explicit_macro = false;
        self.explicit_ended = false;
        self.stability = 0;
        self.last_macro_size = 0;
        self.macro_wait = FenceWait::default();
        self.macro_wait_size = 0;
        let changes = std::mem::take(&mut self.macro_changes);
        let label = std::mem::take(&mut self.macro_label);
        if changes.is_empty() {
            return;
        }
        let entry = if changes.len() == 1 {
            Entry { label: changes[0].label.clone(), changes }
        } else {
            Entry { label, changes }
        };
        self.events.push(HistoryEvent::MacroClosed {
            label: entry.label.clone(),
            changes: entry.changes.len(),
            forced,
        });
        if self.try_run_fold(&entry) || self.try_gesture_fold(&entry) {
            return;
        }
        if self.try_window_merge_entry(&entry) {
            return;
        }
        // The clean state sat in the redo branch this edit discards: no
        // undo or redo reaches it any more.
        if !self.redo.is_empty() && self.clean_revision.is_some_and(|c| c > self.revision) {
            self.clean_revision = None;
        }
        self.redo.clear();
        let dropped = self.undo.len() >= self.cfg.max_steps;
        if dropped {
            self.undo.pop_front();
        }
        self.run_key = entry.run_lead();
        self.gesture_key = entry.gesture();
        let opens_window = entry.window_key().is_some();
        self.undo.push_back(entry);
        self.commit_revision(dropped);
        if opens_window {
            self.merge_deadline = Some(self.now + self.cfg.merge_window_ms);
        }
    }

    /// `_try_coalesce`: fold an entry into the top one when both lead with
    /// the same `Coalesce::Run` value and the run is unbroken.
    fn try_run_fold(&mut self, entry: &Entry<O>) -> bool {
        let Some(key) = entry.run_lead() else { return false };
        if !entry.joins_run() || self.run_key.as_ref() != Some(&key) {
            return false;
        }
        let Some(top) = self.undo.back_mut() else { return false };
        if top.run_lead().as_ref() != Some(&key) {
            return false;
        }
        if top.changes.len() == 1 && entry.changes.len() == 1 {
            top.changes[0].forward = entry.changes[0].forward.clone();
        } else {
            top.changes.extend(entry.changes.iter().cloned());
        }
        self.invalidate_clean_on_merge();
        true
    }

    /// Fold an entry into the top one when the same gesture made both: a
    /// value it moved before keeps what it was and takes the new one, another
    /// value of the node joins the entry.
    fn try_gesture_fold(&mut self, entry: &Entry<O>) -> bool {
        let Some(key) = entry.gesture() else { return false };
        if self.gesture_key.as_ref() != Some(&key) {
            return false;
        }
        let Some(top) = self.undo.back_mut() else { return false };
        for change in &entry.changes {
            match top.changes.iter_mut().find(|c| c.value_key() == change.value_key()) {
                Some(held) => held.forward.clone_from(&change.forward),
                None => top.changes.push(change.clone()),
            }
        }
        self.invalidate_clean_on_merge();
        true
    }

    /// Take gesture *gesture*'s entry off the undo stack when it is the last
    /// thing that happened: its values are back where they started, so there
    /// is nothing to undo and the document is as it was before. Whether it
    /// was there.
    pub fn drop_gesture(&mut self, gesture: u64) -> bool {
        if self.gesture_key.as_ref().map(|k| k.0) != Some(gesture) || self.restoring() || self.in_macro {
            return false;
        }
        self.gesture_key = None;
        if self.undo.pop_back().is_none() {
            return false;
        }
        self.revision -= 1;
        self.changed();
        true
    }

    fn window_open(&self) -> bool {
        self.merge_deadline.is_some_and(|d| self.now <= d)
    }

    /// `mergeWith`: same node and value, inside the window: the top entry
    /// keeps its inverse and takes the new forward value.
    fn try_window_merge_change(&mut self, change: &Change<O>) -> bool {
        if !self.window_open() || self.in_macro {
            return false;
        }
        let Some(key) = change.value_key() else { return false };
        if !matches!(change.kind, Kind::Value { coalesce: Coalesce::Window, .. }) {
            return false;
        }
        let Some(top) = self.undo.back_mut() else { return false };
        let Some(top_key) = top.window_key() else { return false };
        if (top_key.0.as_str(), top_key.1.as_str()) != key {
            return false;
        }
        top.changes[0].forward = change.forward.clone();
        self.merge_deadline = Some(self.now + self.cfg.merge_window_ms);
        self.invalidate_clean_on_merge();
        true
    }

    fn try_window_merge_entry(&mut self, entry: &Entry<O>) -> bool {
        if entry.changes.len() != 1 {
            return false;
        }
        let change = entry.changes[0].clone();
        self.try_window_merge_change(&change)
    }

    /// End the merge window now: the next change starts a new entry.
    pub fn close_merge_window(&mut self) {
        self.merge_deadline = None;
    }

    /// Put an already-applied entry on top of the undo stack without
    /// recording it as a new revision (a host replaying a legacy stack, a
    /// test seeding one). Redo is left alone.
    pub fn inject(&mut self, entry: Entry<O>) {
        if self.undo.len() >= self.cfg.max_steps {
            self.undo.pop_front();
        }
        self.undo.push_back(entry);
    }

    // ── undo / redo ───────────────────────────────────────────────

    /// Take the top entry for undoing: returns the operations to apply.
    /// The history is restoring until the fence settles ([`History::tick`]).
    pub fn undo(&mut self, now: u64) -> Option<Vec<O>> {
        self.now = self.now.max(now);
        self.close_merge_window();
        self.run_key = None;
        self.force_close_macro();
        self.gesture_key = None;
        let entry = self.undo.pop_back()?;
        let ops = entry.undo_ops();
        self.restoring_ops = entry.all_ops();
        self.start_restore(entry.affects_dataflow());
        self.redo.push(entry);
        self.revision -= 1;
        self.changed();
        Some(ops)
    }

    pub fn redo(&mut self, now: u64) -> Option<Vec<O>> {
        self.now = self.now.max(now);
        self.close_merge_window();
        self.run_key = None;
        self.force_close_macro();
        self.gesture_key = None;
        let entry = self.redo.pop()?;
        let ops = entry.redo_ops();
        self.restoring_ops = entry.all_ops();
        self.start_restore(entry.affects_dataflow());
        self.undo.push_back(entry);
        self.revision += 1;
        self.changed();
        Some(ops)
    }

    /// The operations returned by the last [`History::undo`] failed:
    /// put the entry back on the undo stack.
    pub fn undo_failed(&mut self) {
        if let Some(entry) = self.redo.pop() {
            self.undo.push_back(entry);
            self.revision += 1;
            self.phase = Phase::Idle;
            self.restoring_ops.clear();
            self.changed();
        }
    }

    pub fn redo_failed(&mut self) {
        if let Some(entry) = self.undo.pop_back() {
            self.redo.push(entry);
            self.revision -= 1;
            self.phase = Phase::Idle;
            self.restoring_ops.clear();
            self.changed();
        }
    }

    fn start_restore(&mut self, wait_for_fence: bool) {
        self.restore_wait = FenceWait::default();
        self.phase = if wait_for_fence { Phase::Waiting } else { Phase::Quiescent { forced: false } };
    }

    // ── queries ───────────────────────────────────────────────────

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn next_undo_label(&self) -> Option<&str> {
        self.undo.back().map(|e| e.label.as_str())
    }

    pub fn next_redo_label(&self) -> Option<&str> {
        self.redo.last().map(|e| e.label.as_str())
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    pub fn top(&self) -> Option<&Entry<O>> {
        self.undo.back()
    }

    /// Undo entries, oldest first.
    pub fn undo_entries(&self) -> impl Iterator<Item = &Entry<O>> {
        self.undo.iter()
    }

    /// Redo entries, oldest first (the last one is redone next).
    pub fn redo_entries(&self) -> impl Iterator<Item = &Entry<O>> {
        self.redo.iter()
    }

    /// Changes collected by the open macro.
    pub fn macro_len(&self) -> usize {
        self.macro_changes.len()
    }

    /// Structural changes waiting for a restore to settle.
    pub fn deferred(&self) -> &[Change<O>] {
        &self.deferred
    }

    /// Every op (forward and inverse) of what is waiting on the fence: the
    /// open macro's changes and the entry being undone or redone. A host
    /// derives the nodes these touch and counts only the evaluations they
    /// set off (a *scoped* fence), so an unrelated compute does not hold
    /// the history.
    pub fn pending_ops(&self) -> impl Iterator<Item = &O> {
        self.macro_changes
            .iter()
            .flat_map(|c| c.forward.iter().chain(c.inverse.iter()))
            .chain(self.restoring_ops.iter())
    }

    /// A compound edit is still being collected: autosave should wait.
    pub fn in_macro(&self) -> bool {
        self.in_macro
    }

    /// An explicit macro is open and its body has not ended yet: nothing
    /// will close it until [`History::end_macro`], so a host need not tick.
    pub fn awaiting_end_macro(&self) -> bool {
        self.in_macro && self.explicit_macro && !self.explicit_ended
    }

    /// An undo/redo is settling: host value echoes are being dropped.
    pub fn restoring(&self) -> bool {
        self.phase != Phase::Idle
    }

    pub fn merge_window_open(&self) -> bool {
        self.window_open()
    }

    // ── revision and the clean mark ───────────────────────────────

    pub fn revision(&self) -> i64 {
        self.revision
    }

    /// Goes up on every change of content -- a commit, a merge, an undo, a
    /// redo -- and never comes back, not even across [`History::clear`].
    /// The revision is a depth (undo lowers it, a merge keeps it), so two
    /// different states can share one; a generation names one state. What
    /// autosave keys off (C1).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn is_dirty(&self) -> bool {
        self.clean_revision != Some(self.revision)
    }

    /// Saved or opened: the document matches the file.
    pub fn mark_clean(&mut self) {
        self.clean_revision = Some(self.revision);
        self.run_key = None;
        self.gesture_key = None;
        self.notify();
    }

    /// Different from the file whatever the history says (a recovered
    /// session).
    pub fn mark_dirty(&mut self) {
        self.clean_revision = None;
        self.notify();
    }

    fn commit_revision(&mut self, dropped_oldest: bool) {
        self.revision += 1;
        if let Some(clean) = self.clean_revision
            && dropped_oldest
            && clean < self.revision - self.undo.len() as i64
        {
            self.clean_revision = None;
        }
        self.changed();
    }

    fn invalidate_clean_on_merge(&mut self) {
        if self.clean_revision == Some(self.revision) {
            self.clean_revision = None;
        }
        self.changed();
    }

    /// The content changed (a commit, a merge, an undo or a redo).
    fn changed(&mut self) {
        self.generation += 1;
        self.notify();
    }

    fn notify(&mut self) {
        let dirty = self.is_dirty();
        self.events.push(HistoryEvent::Changed { revision: self.revision, dirty });
    }

    pub fn take_events(&mut self) -> Vec<HistoryEvent> {
        std::mem::take(&mut self.events)
    }

    /// Forget everything (new document). The generation keeps counting.
    pub fn clear(&mut self) {
        let cfg = self.cfg.clone();
        let generation = self.generation + 1;
        *self = History::new(cfg);
        self.generation = generation;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type H = History<i32>;

    fn value(node: &str, name: &str, from: i32, to: i32, coalesce: Coalesce) -> Change<i32> {
        Change {
            label: format!("Change '{name}'"),
            kind: Kind::Value { node: node.into(), name: name.into(), coalesce },
            forward: vec![to],
            inverse: vec![from],
        }
    }

    fn structure(label: &str, fwd: i32, inv: i32) -> Change<i32> {
        Change { label: label.into(), kind: Kind::Structure, forward: vec![fwd], inverse: vec![inv] }
    }

    fn ui(label: &str, fwd: i32, inv: i32) -> Change<i32> {
        Change { label: label.into(), kind: Kind::Ui, forward: vec![fwd], inverse: vec![inv] }
    }

    /// Tick until the macro closes or `n` ticks pass.
    fn settle(h: &mut H, now: &mut u64, fence: usize, n: usize) {
        for _ in 0..n {
            *now += 1;
            h.tick(*now, fence);
        }
    }

    #[test]
    fn a_macro_closes_after_two_idle_ticks_without_growth() {
        let mut h = H::default();
        let mut now = 0;
        assert_eq!(h.push(structure("Add node", 1, -1), now), Pushed::Collected);
        h.push(structure("Connect", 2, -2), now);
        assert!(h.in_macro());
        h.tick(1, 0);
        assert!(h.in_macro(), "one idle tick is not enough");
        settle(&mut h, &mut now, 0, 5);
        assert!(!h.in_macro());
        assert_eq!(h.undo_len(), 1);
        assert_eq!(h.top().unwrap().label, "Auto: Add node");
        assert_eq!(h.top().unwrap().changes.len(), 2);
    }

    #[test]
    fn a_busy_fence_holds_the_macro_open_and_collects_the_cascade() {
        let mut h = H::default();
        let mut now = 0;
        h.push(structure("Add node", 1, -1), now);
        settle(&mut h, &mut now, 1, 20); // a compute runs
        assert!(h.in_macro());
        h.push(value("n", "x", 0, 5, Coalesce::Window), now); // its cascade
        settle(&mut h, &mut now, 0, 5);
        assert_eq!(h.undo_len(), 1);
        assert_eq!(h.top().unwrap().changes.len(), 2, "one Ctrl+Z per user action");
    }

    #[test]
    fn the_fence_budget_closes_a_macro_forcibly() {
        let mut h = H::new(HistoryConfig { fence_budget_ms: 100, ..Default::default() });
        h.push(structure("Add", 1, -1), 0);
        h.tick(10, 1);
        h.tick(60, 1);
        h.tick(200, 1);
        assert!(!h.in_macro());
        assert!(h.take_events().iter().any(|e| matches!(e, HistoryEvent::MacroClosed { forced: true, .. })));
    }

    #[test]
    fn an_explicit_macro_waits_for_end_macro() {
        let mut h = H::default();
        let mut now = 0;
        h.begin_macro("Paste 3 nodes");
        h.push(structure("Add", 1, -1), now);
        settle(&mut h, &mut now, 0, 10);
        assert!(h.in_macro(), "body still running");
        h.push(structure("Add", 2, -2), now);
        assert!(h.awaiting_end_macro());
        h.end_macro();
        assert!(!h.awaiting_end_macro());
        settle(&mut h, &mut now, 0, 5);
        assert_eq!(h.top().unwrap().label, "Paste 3 nodes");
        assert_eq!(h.top().unwrap().undo_ops(), vec![-2, -1]);
    }

    #[test]
    fn a_different_edit_after_undoing_past_the_save_is_dirty() {
        let mut h = H::default();
        let mut now = 0;
        h.push(structure("a", 1, -1), now);
        settle(&mut h, &mut now, 0, 5);
        h.push(structure("b", 2, -2), now);
        settle(&mut h, &mut now, 0, 5);
        h.mark_clean();
        let saved = (h.revision(), h.generation());
        h.undo(now).unwrap();
        settle(&mut h, &mut now, 0, 5);
        h.push(structure("c", 3, -3), now);
        settle(&mut h, &mut now, 0, 5);
        assert_eq!(h.revision(), saved.0, "the same depth as the save...");
        assert!(h.is_dirty(), "...but not the saved state: the edit discarded it");
        assert_ne!(h.generation(), saved.1, "the generation names the state");
        let g = h.generation();
        h.mark_clean();
        assert_eq!(h.generation(), g, "marking clean changes no content");
        h.clear();
        assert!(h.generation() > g, "and it never comes back, even across a clear");
    }

    #[test]
    fn undo_and_redo_return_ops_in_the_right_order() {
        let mut h = H::default();
        let mut now = 0;
        h.push(structure("a", 1, -1), now);
        h.push(structure("b", 2, -2), now);
        settle(&mut h, &mut now, 0, 5);
        assert_eq!(h.undo(now), Some(vec![-2, -1]));
        settle(&mut h, &mut now, 0, 5);
        assert_eq!(h.redo(now), Some(vec![1, 2]));
        assert_eq!(h.revision(), 1);
    }

    #[test]
    fn window_merging_of_a_slider_drag() {
        let mut h = H::default();
        let mut now = 0;
        h.push(value("n", "gain", 0, 1, Coalesce::Window), now);
        settle(&mut h, &mut now, 0, 5);
        for v in 2..=5 {
            now += 100;
            assert_eq!(h.push(value("n", "gain", v - 1, v, Coalesce::Window), now), Pushed::Merged);
        }
        assert_eq!(h.undo_len(), 1);
        assert_eq!(h.top().unwrap().redo_ops(), vec![5]);
        assert_eq!(h.top().unwrap().undo_ops(), vec![0], "keeps the value before the drag");
        now += 700; // window expired
        h.tick(now, 0);
        assert_eq!(h.push(value("n", "gain", 5, 6, Coalesce::Window), now), Pushed::Collected);
        settle(&mut h, &mut now, 0, 5);
        assert_eq!(h.undo_len(), 2);
    }

    #[test]
    fn a_different_value_does_not_merge() {
        let mut h = H::default();
        let mut now = 0;
        h.push(value("n", "gain", 0, 1, Coalesce::Window), now);
        settle(&mut h, &mut now, 0, 5);
        assert_eq!(h.push(value("n", "bias", 0, 1, Coalesce::Window), now), Pushed::Collected);
        assert_eq!(h.push(value("m", "gain", 0, 1, Coalesce::Window), now), Pushed::Collected);
    }

    #[test]
    fn a_run_folds_however_slowly_until_broken() {
        let mut h = H::default();
        let mut now = 0;
        for v in 1..=3 {
            h.push(value("n", "item", v - 1, v, Coalesce::Run), now);
            settle(&mut h, &mut now, 0, 5);
            now += 10_000; // slow browsing
        }
        assert_eq!(h.undo_len(), 1);
        assert_eq!((h.top().unwrap().undo_ops(), h.top().unwrap().redo_ops()), (vec![0], vec![3]));
        h.push(structure("other", 9, -9), now);
        settle(&mut h, &mut now, 0, 5);
        h.push(value("n", "item", 3, 4, Coalesce::Run), now);
        settle(&mut h, &mut now, 0, 5);
        assert_eq!(h.undo_len(), 3, "the structural edit broke the run");
    }

    #[test]
    fn a_run_break_starts_an_entry_that_later_run_changes_join() {
        let mut h = H::default();
        let mut now = 0;
        for (v, c) in [(1, Coalesce::Run), (2, Coalesce::Run), (3, Coalesce::RunBreak), (4, Coalesce::Run)] {
            h.push(value("n", "item", v - 1, v, c), now);
            settle(&mut h, &mut now, 0, 5);
            now += 10_000;
        }
        assert_eq!(h.undo_len(), 2, "the rule broke the run once");
        assert_eq!((h.top().unwrap().undo_ops(), h.top().unwrap().redo_ops()), (vec![2], vec![4]));
    }

    #[test]
    fn a_gesture_is_one_entry_however_slow_and_over_two_values() {
        let mut h = H::default();
        let mut now = 0;
        let g = Coalesce::Gesture(7);
        for (name, from, to) in [("x", 0, 1), ("y", 10, 11), ("x", 1, 2), ("y", 11, 12)] {
            h.push(value("n", name, from, to, g), now);
            h.force_close_macro();
            now += 5_000; // a pause far past the merge window
            h.tick(now, 0);
        }
        assert_eq!(h.undo_len(), 1);
        assert_eq!(h.top().unwrap().redo_ops(), vec![2, 12]);
        assert_eq!(h.top().unwrap().undo_ops(), vec![10, 0], "what each was before the gesture");
        // The next gesture is a step of its own.
        h.push(value("n", "x", 2, 3, Coalesce::Gesture(8)), now);
        h.force_close_macro();
        assert_eq!(h.undo_len(), 2);
    }

    #[test]
    fn another_edit_in_the_middle_of_a_gesture_is_its_own_step() {
        let mut h = H::default();
        let g = Coalesce::Gesture(7);
        h.push(value("n", "x", 0, 1, g), 0);
        h.force_close_macro();
        h.push(value("n", "z", 0, 9, Coalesce::Window), 1); // an agent
        h.force_close_macro();
        h.push(value("n", "x", 1, 2, g), 2);
        h.force_close_macro();
        assert_eq!(h.undo_len(), 3);
        assert!(h.undo_entries().all(|e| e.changes.len() == 1));
    }

    #[test]
    fn a_dropped_gesture_leaves_no_step_and_a_clean_document() {
        let mut h = H::default();
        h.mark_clean();
        for (from, to) in [(0, 1), (1, 2), (2, 0)] {
            h.push(value("n", "x", from, to, Coalesce::Gesture(3)), 0);
            h.force_close_macro();
        }
        assert!(!h.drop_gesture(4), "not that one");
        assert!(h.drop_gesture(3));
        assert_eq!((h.undo_len(), h.is_dirty()), (0, false));
        assert!(!h.drop_gesture(3), "only once");
    }

    #[test]
    fn injected_entries_are_undoable_without_a_revision() {
        let mut h = H::default();
        h.inject(Entry { label: "seed".into(), changes: vec![structure("seed", 1, -1)] });
        assert_eq!((h.undo_len(), h.revision(), h.is_dirty()), (1, 0, false));
        assert_eq!(h.undo(0), Some(vec![-1]));
        assert_eq!(h.revision(), -1);
        assert!(h.undo_entries().next().is_none());
        assert_eq!(h.redo_entries().count(), 1);
    }

    #[test]
    fn closing_the_window_by_hand_and_shortening_the_budget() {
        let mut h = H::default();
        let mut now = 0;
        h.push(value("n", "gain", 0, 1, Coalesce::Window), now);
        settle(&mut h, &mut now, 0, 5);
        assert!(h.merge_window_open());
        h.close_merge_window();
        h.push(value("n", "gain", 1, 2, Coalesce::Window), now);
        settle(&mut h, &mut now, 0, 5);
        assert_eq!(h.undo_len(), 2);

        h.set_fence_budget_ms(1_000);
        h.push(structure("s", 1, -1), now);
        h.tick(now, 1);
        h.tick(now + 500, 1);
        assert!(h.in_macro());
        assert_eq!(h.macro_len(), 1);
        h.tick(now + 1_001, 1);
        assert!(!h.in_macro(), "the shortened budget force-closed the macro");
    }

    #[test]
    fn echoes_during_restore_are_dropped_and_structure_is_deferred() {
        let mut h = H::default();
        let mut now = 0;
        h.push(structure("a", 1, -1), now);
        settle(&mut h, &mut now, 0, 5);
        h.undo(now).unwrap();
        assert!(h.restoring());
        assert_eq!(h.push(value("n", "x", 1, 2, Coalesce::Window), now), Pushed::Dropped);
        assert_eq!(h.push(structure("user deletes", 7, -7), now), Pushed::Deferred);
        settle(&mut h, &mut now, 1, 10); // a compute triggered by the undo
        assert!(h.restoring());
        settle(&mut h, &mut now, 0, 5);
        assert!(!h.restoring());
        let ev = h.take_events();
        assert!(ev.contains(&HistoryEvent::RestoreSettled { replayed: 1, forced: false }));
        settle(&mut h, &mut now, 0, 5);
        assert_eq!(h.top().unwrap().label, "user deletes");
    }

    #[test]
    fn a_ui_only_undo_does_not_wait_for_an_unrelated_compute() {
        let mut h = H::default();
        let mut now = 0;
        h.push(ui("Move", 1, -1), now);
        settle(&mut h, &mut now, 0, 5);
        h.undo(now).unwrap();
        h.tick(now + 1, 5); // a long compute elsewhere
        assert!(!h.restoring());
    }

    #[test]
    fn restore_waits_on_the_fence_within_the_budget() {
        let mut h = H::new(HistoryConfig { fence_budget_ms: 1000, ..Default::default() });
        h.push(structure("a", 1, -1), 0);
        for t in 1..6 {
            h.tick(t, 0);
        }
        h.undo(10).unwrap();
        h.tick(500, 1);
        h.tick(900, 1);
        assert!(h.restoring());
        h.tick(1600, 1); // no progress for 1100 ms, three busy ticks
        h.tick(1601, 1); // quiescent -> settled, forced
        assert!(!h.restoring());
        assert!(h.take_events().contains(&HistoryEvent::RestoreSettled { replayed: 0, forced: true }));
    }

    #[test]
    fn progress_extends_the_wait_but_the_hard_limit_ends_it() {
        let cfg = HistoryConfig { fence_budget_ms: 100, fence_hard_limit_ms: 1_000, ..Default::default() };
        let mut h = H::new(cfg);
        h.push(structure("Run pipeline", 1, -1), 0);
        // A long cascade: every 80 ms one evaluation finishes and another starts.
        let mut fence = 5;
        for t in (10..=900).step_by(40) {
            if t % 80 == 10 {
                fence = if fence == 1 { 5 } else { fence - 1 };
            }
            h.tick(t, fence);
            assert!(h.in_macro(), "a progressing cascade is not cut at {t} ms");
        }
        // Still "progressing" past the hard limit: a node re-firing forever.
        for t in (940..=1_200).step_by(40) {
            fence = if fence == 1 { 4 } else { fence - 1 };
            h.tick(t, fence);
        }
        assert!(!h.in_macro(), "the hard limit closes it");
        assert!(h.take_events().iter().any(|e| matches!(e, HistoryEvent::MacroClosed { forced: true, .. })));
    }

    #[test]
    fn a_growing_macro_counts_as_progress() {
        let mut h = H::new(HistoryConfig { fence_budget_ms: 100, ..Default::default() });
        h.push(structure("a", 1, -1), 0);
        for t in (10..=400).step_by(30) {
            h.push(structure("cascade", t as i32, -(t as i32)), t);
            h.tick(t, 1);
        }
        assert!(h.in_macro(), "changes still arriving: the cascade is alive");
        for t in (430..=600).step_by(30) {
            h.tick(t, 1);
        }
        assert!(!h.in_macro(), "no growth and a stuck fence: closed");
    }

    #[test]
    fn one_late_tick_after_a_stall_does_not_force_a_close() {
        let mut h = H::new(HistoryConfig { fence_budget_ms: 1_000, ..Default::default() });
        h.push(structure("a", 1, -1), 0);
        h.tick(10, 1);
        // The event loop was blocked for 30 s (a modal dialog).
        h.tick(30_000, 1);
        assert!(h.in_macro(), "one tick after a stall is not evidence");
        h.tick(30_100, 0); // the worker had finished meanwhile
        for t in 30_101..30_106 {
            h.tick(t, 0);
        }
        assert!(!h.in_macro());
        assert!(h.take_events().iter().any(|e| matches!(e, HistoryEvent::MacroClosed { forced: false, .. })));

        h.undo(30_200).unwrap();
        h.tick(30_201, 1);
        h.tick(90_000, 1);
        assert!(h.restoring(), "the restore wait has the same guard");
        h.tick(90_500, 1);
        h.tick(90_501, 1);
        assert!(!h.restoring(), "three busy ticks without progress: forced");
    }

    #[test]
    fn pending_ops_cover_the_macro_and_the_restore() {
        let mut h = H::default();
        let mut now = 0;
        h.push(structure("a", 1, -1), now);
        assert_eq!(h.pending_ops().copied().collect::<Vec<_>>(), vec![1, -1]);
        settle(&mut h, &mut now, 0, 5);
        assert_eq!(h.pending_ops().count(), 0, "nothing waits once the macro closed");
        h.undo(now).unwrap();
        assert_eq!(h.pending_ops().copied().collect::<Vec<_>>(), vec![1, -1]);
        settle(&mut h, &mut now, 0, 5);
        assert_eq!(h.pending_ops().count(), 0, "nor once the restore settled");
    }

    #[test]
    fn oscillating_fence_restarts_confirmation() {
        let mut h = H::default();
        h.push(structure("a", 1, -1), 0);
        for t in 1..5 {
            h.tick(t, 0);
        }
        h.undo(5).unwrap();
        h.tick(6, 0); // confirming
        h.tick(7, 1); // back to waiting
        h.tick(8, 0); // confirming
        assert!(h.restoring());
        h.tick(9, 0); // quiescent
        h.tick(10, 0); // settled
        assert!(!h.restoring());
    }

    #[test]
    fn revision_and_clean_mark() {
        let mut h = H::default();
        let mut now = 0;
        assert!(!h.is_dirty());
        h.push(structure("a", 1, -1), now);
        settle(&mut h, &mut now, 0, 5);
        assert!(h.is_dirty());
        h.mark_clean();
        h.push(structure("b", 2, -2), now);
        settle(&mut h, &mut now, 0, 5);
        assert!(h.is_dirty());
        h.undo(now).unwrap();
        settle(&mut h, &mut now, 0, 5);
        assert!(!h.is_dirty(), "undoing back to the saved state is clean again");
        h.mark_dirty();
        assert!(h.is_dirty());
    }

    #[test]
    fn merging_into_the_saved_entry_dirties() {
        let mut h = H::default();
        let mut now = 0;
        h.push(value("n", "x", 0, 1, Coalesce::Window), now);
        settle(&mut h, &mut now, 0, 5);
        h.mark_clean();
        h.push(value("n", "x", 1, 2, Coalesce::Window), now + 10);
        assert!(h.is_dirty());
    }

    #[test]
    fn a_bounded_stack_forgets_the_clean_state() {
        let mut h = H::new(HistoryConfig { max_steps: 2, ..Default::default() });
        let mut now = 0;
        h.mark_clean();
        for i in 0..3 {
            h.push(structure("s", i, -i), now);
            settle(&mut h, &mut now, 0, 5);
        }
        assert_eq!(h.undo_len(), 2);
        while h.can_undo() {
            h.undo(now);
            settle(&mut h, &mut now, 0, 5);
        }
        assert!(h.is_dirty(), "the saved state fell off the stack");
    }

    #[test]
    fn a_new_change_clears_redo_and_failed_undo_restores() {
        let mut h = H::default();
        let mut now = 0;
        h.push(structure("a", 1, -1), now);
        settle(&mut h, &mut now, 0, 5);
        h.push(structure("b", 2, -2), now);
        settle(&mut h, &mut now, 0, 5);
        h.undo(now);
        h.undo_failed();
        assert_eq!((h.undo_len(), h.redo_len(), h.revision()), (2, 0, 2));
        assert!(!h.restoring());
        h.undo(now);
        settle(&mut h, &mut now, 0, 5);
        h.push(structure("c", 3, -3), now);
        settle(&mut h, &mut now, 0, 5);
        assert!(!h.can_redo());
    }
}

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! What the panes of one plugin know about its agents in one window: their
//! recent frames, states and questions, and which of them the Transcript and
//! the Prompt show (the *focus*).
//!
//! The focus is the agent picked in a pane's list or selected on the canvas.
//! Until a person chose one it is the agent at work, and it stays with that
//! one while its run goes on. A pin keeps it whatever is selected.

use std::collections::BTreeMap;

use serde_json::Value as J;
use weave_contracts::agent_ui;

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

/// One agent in a pane's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentRow {
    pub uid: String,
    title: String,
    /// Its title, numbered when several agents share it.
    pub name: String,
    /// Its name and what it is doing.
    pub label: String,
}

/// The node details `agent.options` needs before the agent has run.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct AgentSettings {
    pub kind: String,
    /// The node's parameter values by control name.
    pub settings: BTreeMap<String, String>,
}

/// The agents a pane can show, and how it settled on one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentChoice {
    pub rows: Vec<AgentRow>,
    pub pinned: bool,
    /// How often one was picked in a list: a pick moves every pane.
    pub picks: u64,
}

impl AgentChoice {
    /// Agent *uid*'s place in the list.
    pub fn index_of(&self, uid: &str) -> Option<usize> {
        self.rows.iter().position(|row| row.uid == uid)
    }
}

/// The live buffer of one namespace in one window.
#[derive(Clone, Debug, Default)]
pub struct Live {
    pub nodes: BTreeMap<String, LiveNode>,
    /// The nodes' titles, for the docks to call them by.
    pub titles: BTreeMap<String, String>,
    /// The agent the panes show: the one chosen, else the one at work.
    pub focus: Option<String>,
    /// The graph's agent nodes by title, once the window reported them.
    agents: Option<Vec<String>>,
    /// A person chose the focus, so work elsewhere does not move it.
    chosen: bool,
    /// Selecting another agent on the canvas does not move it either.
    pinned: bool,
    /// Bumped when an agent is picked in a pane's list.
    picks: u64,
    /// The agent the canvas's selection named last.
    selected: Option<String>,
    /// Bumped when a node's state changes (the shared run-list read follows).
    pub generation: u64,
    /// The newest `run.list` rows, by agent uid.
    pub runs: BTreeMap<String, agent_ui::RunRow>,
    /// The order the last `run.list` answer gave its rows.
    run_order: Vec<String>,
    /// The node details an agent that has not run needs for `agent.options`.
    pub agent_settings: BTreeMap<String, AgentSettings>,
    /// The last shared `run.list` error, if any.
    pub run_error: Option<String>,
    /// Bumped when a prompt is submitted, clearing conversation notices.
    pub prompt_generation: u64,
}

impl Live {
    /// What a dock calls the node *uid*: its title, or the uid until a body
    /// or an event told it.
    pub fn name_of(&self, uid: &str) -> String {
        self.titles.get(uid).filter(|t| !t.is_empty()).cloned().unwrap_or_else(|| uid.to_string())
    }

    /// Store the newest shared `run.list` answer without moving the graph's
    /// generation: storing rows must not itself ask for another list.
    pub fn observe_runs(&mut self, rows: Vec<agent_ui::RunRow>, error: Option<String>) {
        self.run_order = rows.iter().map(|row| row.uid.clone()).collect();
        self.runs = rows.into_iter().map(|row| (row.uid.clone(), row)).collect();
        self.run_error = error;
    }

    /// The newest rows in the order `run.list` returned them.
    pub fn run_rows(&self) -> impl Iterator<Item = &agent_ui::RunRow> {
        self.run_order.iter().filter_map(|uid| self.runs.get(uid))
    }

    /// Record a submitted prompt, so transcript notices from the last edit
    /// or reply do not outlive it.
    pub fn note_prompt(&mut self) {
        self.prompt_generation += 1;
    }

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
        let (mut changed, mut advanced) = (false, false);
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
            advanced = true;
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
        if advanced && !self.chosen && !self.focus_at_work() {
            self.focus = Some(uid.to_string());
        }
        if self.focus.is_none() {
            self.focus = Some(uid.to_string());
        }
        changed
    }

    /// Whether the focused agent has a run going: the panes stay with it.
    fn focus_at_work(&self) -> bool {
        self.focused().is_some_and(|(_, node)| crate::state::is_running(&node.state))
    }

    /// The graph's agent nodes are *agents* (uid and title), *all* its nodes
    /// those that are left, and the canvas has *selected* one agent, if any.
    pub fn observe_graph(
        &mut self,
        agents: &[(String, String)],
        all: impl Fn(&str) -> bool,
        selected: Option<&str>,
    ) {
        self.observe_graph_with_settings(agents, all, selected, &BTreeMap::new());
    }

    /// [`Self::observe_graph`], also keeping the settings an agent that has
    /// not run needs. The settings change only when a node's kind or parameter
    /// values change, not when the same graph is drawn again.
    pub fn observe_graph_with_settings(
        &mut self,
        agents: &[(String, String)],
        all: impl Fn(&str) -> bool,
        selected: Option<&str>,
        settings: &BTreeMap<String, AgentSettings>,
    ) -> bool {
        self.nodes.retain(|uid, _| all(uid));
        self.titles.retain(|uid, _| all(uid));
        self.runs.retain(|uid, _| all(uid));
        self.run_order.retain(|uid| self.runs.contains_key(uid));
        self.agent_settings.retain(|uid, _| agents.iter().any(|(agent, _)| agent == uid));
        let mut settings_changed = false;
        for (uid, current) in settings {
            if self.agent_settings.get(uid) != Some(current) {
                self.agent_settings.insert(uid.clone(), current.clone());
                settings_changed = true;
            }
        }
        for (uid, title) in agents {
            if self.titles.get(uid) != Some(title) {
                self.titles.insert(uid.clone(), title.clone());
            }
        }
        let mut order: Vec<&(String, String)> = agents.iter().collect();
        order.sort_by(|a, b| (a.1.to_lowercase(), &a.0).cmp(&(b.1.to_lowercase(), &b.0)));
        self.agents = Some(order.into_iter().map(|(uid, _)| uid.clone()).collect());
        if self.focus.as_ref().is_some_and(|uid| !agents.iter().any(|(a, _)| a == uid)) {
            (self.focus, self.chosen, self.pinned) = (None, false, false);
        }
        if self.selected.as_deref() != selected {
            self.selected = selected.map(str::to_string);
            if let Some(uid) = selected.filter(|_| !self.pinned) {
                (self.focus, self.chosen) = (Some(uid.to_string()), true);
            }
        }
        if self.focus.is_none() {
            self.focus = self.agents.as_ref().and_then(|a| a.first().cloned());
        }
        settings_changed
    }

    /// Show agent *uid*: it was picked in a pane's list.
    pub fn pick(&mut self, uid: &str) {
        (self.focus, self.chosen) = (Some(uid.to_string()), true);
        self.picks += 1;
    }

    /// Keep the focus whatever is selected on the canvas, or let it go.
    pub fn set_pinned(&mut self, pinned: bool) {
        self.pinned = pinned;
        self.chosen |= pinned;
    }

    /// What the panes' heads show.
    pub fn choice(&self) -> AgentChoice {
        let uids: Vec<&String> = match &self.agents {
            Some(agents) => agents.iter().collect(),
            None => self.focus.iter().collect(),
        };
        let mut rows: Vec<AgentRow> = Vec::new();
        for uid in uids {
            let name = self.name_of(uid);
            let same = rows.iter().filter(|row| row.title == name).count();
            let shown = if same > 0 { format!("{name} ({})", same + 1) } else { name.clone() };
            let node = self.nodes.get(uid);
            let waits = node.and_then(|n| n.decisions.as_ref()).is_some_and(|d| {
                d.get("pending").and_then(J::as_array).is_some_and(|pending| !pending.is_empty())
            });
            let doing = match node {
                _ if waits => Some("waiting for you"),
                Some(n) if crate::state::is_running(&n.state) => Some("running"),
                _ => None,
            };
            rows.push(AgentRow {
                uid: uid.clone(),
                title: name,
                label: doing.map_or_else(|| shown.clone(), |doing| format!("{shown}, {doing}")),
                name: shown,
            });
        }
        AgentChoice { rows, pinned: self.pinned, picks: self.picks }
    }

    /// The store without its frames: what the panes that list agents read.
    pub fn outline(&self) -> Live {
        let node = |n: &LiveNode| LiveNode {
            streams: Vec::new(),
            first_frame: None,
            last_frame: None,
            stream_base: n.stream_base,
            total_frames: n.total_frames,
            run_epoch: n.run_epoch,
            decisions: n.decisions.clone(),
            state: n.state.clone(),
        };
        Live {
            nodes: self.nodes.iter().map(|(uid, n)| (uid.clone(), node(n))).collect(),
            titles: self.titles.clone(),
            focus: self.focus.clone(),
            agents: self.agents.clone(),
            chosen: self.chosen,
            pinned: self.pinned,
            picks: self.picks,
            selected: self.selected.clone(),
            generation: self.generation,
            runs: self.runs.clone(),
            run_order: self.run_order.clone(),
            agent_settings: self.agent_settings.clone(),
            run_error: self.run_error.clone(),
            prompt_generation: self.prompt_generation,
        }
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

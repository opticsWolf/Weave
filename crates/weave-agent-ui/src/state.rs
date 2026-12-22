// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The `composer`, `decisions`, `run_queue` and `agent_body` surfaces as
//! plain data: what each one calls and what it shows, with no window. The
//! views in [`crate::views`] draw these with Lace's widgets.

use std::collections::BTreeMap;

use lace_widgets::agent::{self as lace, Decision, Submission};
use serde_json::Value as J;
use weave_contracts::agent_ui::{
    self, Attachment, Content, DecisionListParams, DecisionPreview, DecisionRequest, DecisionResolve,
    DecisionsEvent, GrantListParams, GrantRow, GrantSet, PromptCancel, PromptSubmit, RunAction,
    RunActionParams, RunListParams, RunOutcome, RunRow, RunState, SubmitMode, Submitted, TranscriptDelta,
    Verdict,
};

use crate::client::{AgentUi, AgentUiClient, ClientError};

// ---------------------------------------------------------------- composer

/// The composer's submit modes, in the order its mode picker lists them.
pub const SUBMIT_MODES: [SubmitMode; 4] =
    [SubmitMode::Send, SubmitMode::Queue, SubmitMode::Steer, SubmitMode::Interrupt];

/// The label the composer's mode picker shows for *mode*.
pub fn submit_mode_label(mode: SubmitMode) -> &'static str {
    match mode {
        SubmitMode::Send => "Send",
        SubmitMode::Queue => "Queue",
        SubmitMode::Steer => "Steer",
        SubmitMode::Interrupt => "Interrupt",
    }
}

/// A composer submission as the `prompt.submit` it becomes. Attachments
/// carry their label as the name and their detail (when the host put the
/// text there) as the content.
pub fn prompt_for(uid: &str, submission: &Submission) -> PromptSubmit {
    let mode = submission.mode.and_then(|ix| SUBMIT_MODES.get(ix).copied()).unwrap_or_default();
    PromptSubmit {
        uid: uid.to_string(),
        text: submission.text.clone(),
        mode,
        attachments: submission
            .attachments
            .iter()
            .map(|a| Attachment {
                name: a.label.to_string(),
                content: Content::inline(a.detail.as_ref().map(|d| d.to_string()).unwrap_or_default()),
            })
            .collect(),
    }
}

/// Submit *submission* for *uid*.
pub fn submit<C: AgentUiClient>(
    api: &AgentUi<C>,
    uid: &str,
    submission: &Submission,
) -> Result<Submitted, ClientError> {
    api.prompt_submit(&prompt_for(uid, submission))
}

/// Stop *uid*'s run; *force* is the escalation.
pub fn cancel<C: AgentUiClient>(api: &AgentUi<C>, uid: &str, force: bool) -> Result<(), ClientError> {
    api.prompt_cancel(&PromptCancel { uid: uid.to_string(), force }).map(|_| ())
}

// ---------------------------------------------------------------- decisions

/// The verdict a decision card's button gives.
///
/// Note: Lace's `DecisionCard` currently renders Allow / Deny / Always buttons
/// only, so `Verdict::AllowRun` (in `weave-agent-ui/1`) has no dedicated card
/// button yet and folds onto `Decision::Allow` in `views::decision_of`.
pub fn verdict(decision: Decision) -> Verdict {
    match decision {
        Decision::Allow => Verdict::Allow,
        Decision::Deny => Verdict::Deny,
        Decision::Always => Verdict::Always,
    }
}

/// A pending decision as Lace's card shows it: the tool as the title, the
/// agent, chain and reason as the summary, the diff or dry run as the
/// preview (the preview text of an offloaded diff).
pub fn card_request(request: &DecisionRequest) -> lace::DecisionRequest {
    let mut summary = Vec::new();
    if !request.chain.is_empty() {
        summary.push(request.chain.join(" › "));
    } else if !request.agent.is_empty() {
        summary.push(request.agent.clone());
    }
    if !request.reason.is_empty() {
        summary.push(request.reason.clone());
    }
    let preview = match &request.preview {
        Some(DecisionPreview::Diff { diff, .. }) => lace::DecisionPreview::Diff(diff.shown().to_string()),
        Some(DecisionPreview::DryRun { summary, detail }) => lace::DecisionPreview::DryRun(match detail {
            Some(detail) => format!("{summary}\n{}", detail.shown()),
            None => summary.clone(),
        }),
        None => lace::DecisionPreview::Text(request.args.shown().to_string()),
    };
    let mut card =
        lace::DecisionRequest::new(request.tool.clone()).preview(preview).kind(request.uid.clone());
    if !summary.is_empty() {
        card = card.summary(summary.join(" — "));
    }
    card
}

/// The `decisions` surface: every pending decision, by node.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DecisionsState {
    by_node: BTreeMap<String, Vec<DecisionRequest>>,
    /// The verdict given to a decision still listed (until the plugin's next
    /// event drops it), so its card shows as resolved.
    pub resolved: BTreeMap<String, Verdict>,
}

impl DecisionsState {
    /// Every pending decision, node by node.
    pub fn pending(&self) -> impl Iterator<Item = &DecisionRequest> {
        self.by_node.values().flatten()
    }

    pub fn len(&self) -> usize {
        self.by_node.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Replace every pending decision with *decisions* (from `decision.list`).
    pub fn replace_all(&mut self, decisions: Vec<DecisionRequest>) {
        self.by_node.clear();
        for decision in decisions {
            self.by_node.entry(decision.uid.clone()).or_default().push(decision);
        }
        self.prune();
    }

    /// Re-read every decision (`decision.list`), as a surface does when it
    /// binds.
    pub fn refresh<C: AgentUiClient>(&mut self, api: &AgentUi<C>) -> Result<(), ClientError> {
        let list = api.decision_list(&DecisionListParams::default())?;
        self.replace_all(list.decisions);
        Ok(())
    }

    /// A `decisions` event: *uid*'s pending decisions, in full.
    pub fn apply_event(&mut self, event: DecisionsEvent) {
        if event.pending.is_empty() {
            self.by_node.remove(&event.uid);
        } else {
            self.by_node.insert(event.uid, event.pending);
        }
        self.prune();
    }

    /// The `decisions` display of a node's live frames, if it has one.
    pub fn apply_displays(&mut self, displays: &BTreeMap<String, J>) -> bool {
        match displays.get(agent_ui::DECISIONS_DISPLAY).cloned().map(serde_json::from_value::<DecisionsEvent>)
        {
            Some(Ok(event)) => {
                self.apply_event(event);
                true
            }
            _ => false,
        }
    }

    fn prune(&mut self) {
        let live: Vec<String> = self.pending().map(|d| d.id.clone()).collect();
        self.resolved.retain(|id, _| live.contains(id));
    }

    /// Answer *id*; the card shows the verdict until the plugin drops it.
    pub fn resolve<C: AgentUiClient>(
        &mut self,
        api: &AgentUi<C>,
        id: &str,
        verdict: Verdict,
        note: Option<String>,
    ) -> Result<(), ClientError> {
        api.decision_resolve(&DecisionResolve { id: id.to_string(), verdict, note })?;
        self.resolved.insert(id.to_string(), verdict);
        Ok(())
    }
}

// ---------------------------------------------------------------- run queue

/// The `run_queue` surface: every agent node's run, and the access rows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunQueueState {
    pub runs: Vec<RunRow>,
    pub grants: Vec<GrantRow>,
    /// The node whose tools and grants the access list shows.
    pub focus: Option<String>,
}

/// A run's state as a word.
pub fn run_state_label(state: RunState) -> &'static str {
    match state {
        RunState::Idle => "idle",
        RunState::Running => "running",
        RunState::Waiting => "waiting",
        RunState::Stopping => "stopping",
    }
}

/// How the last run ended, as the queue's outcome column shows it.
pub fn outcome_label(outcome: Option<&RunOutcome>) -> String {
    match outcome {
        None => String::new(),
        Some(RunOutcome::Completed) => "completed".into(),
        Some(RunOutcome::Stopped) => "stopped".into(),
        Some(RunOutcome::Failed { message }) => format!("failed: {message}"),
        Some(RunOutcome::RoundsExhausted { rounds }) => format!("rounds exhausted ({rounds})"),
    }
}

impl RunQueueState {
    pub fn refresh<C: AgentUiClient>(&mut self, api: &AgentUi<C>) -> Result<(), ClientError> {
        self.runs = api.run_list(&RunListParams::default())?.runs;
        if self.focus.as_ref().is_none_or(|f| !self.runs.iter().any(|r| &r.uid == f)) {
            self.focus = self.runs.first().map(|r| r.uid.clone());
        }
        self.grants = api.grant_list(&GrantListParams { uid: self.focus.clone() })?.grants;
        Ok(())
    }

    pub fn run(&self, uid: &str) -> Option<&RunRow> {
        self.runs.iter().find(|r| r.uid == uid)
    }

    /// Send *action* to *uid* and re-read.
    pub fn act<C: AgentUiClient>(
        &mut self,
        api: &AgentUi<C>,
        uid: &str,
        action: RunAction,
    ) -> Result<(), ClientError> {
        api.run_action(&RunActionParams { uid: uid.to_string(), action })?;
        self.refresh(api)
    }

    /// The stop button: a soft stop, or the force stop once the run is
    /// already stopping (the escalation).
    pub fn stop<C: AgentUiClient>(&mut self, api: &AgentUi<C>, uid: &str) -> Result<(), ClientError> {
        let action = match self.run(uid).map(|r| r.state) {
            Some(RunState::Stopping) => RunAction::ForceStop,
            _ => RunAction::SoftStop,
        };
        self.act(api, uid, action)
    }

    /// Turn an access row on or off and re-read.
    pub fn set_grant<C: AgentUiClient>(
        &mut self,
        api: &AgentUi<C>,
        id: &str,
        enabled: bool,
    ) -> Result<(), ClientError> {
        let uid = self.grants.iter().find(|g| g.id == id).and_then(|g| g.uid.clone());
        api.grant_set(&GrantSet { id: id.to_string(), enabled, uid })?;
        self.refresh(api)
    }
}

// ---------------------------------------------------------------- agent body

/// What an agent node's canvas body shows: from the node's state and its
/// live frames, with no RPC (the quick actions call `run.action`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentBodyState {
    /// Running, from the node's state (or a live progress value).
    pub running: bool,
    pub progress: Option<i32>,
    /// The node's state word (`ok`, `error`, `computing`, …).
    pub state: String,
    /// The latest output: the tail of the text streamed in this run, or the
    /// last entry's preview.
    pub latest: String,
    /// Pending decisions for this node, from its `decisions` display.
    pub pending_decisions: usize,
    /// `transcript` frames seen in this run.
    pub frames: usize,
    /// Malformed `transcript` or `decisions` payloads skipped when reading
    /// the node's live frames and displays.
    pub skipped: usize,
}

/// The latest-output tail an agent body keeps, in bytes.
pub const LATEST_TAIL: usize = 240;

fn tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

impl AgentBodyState {
    /// The body of a node in *state* with these live frames and displays.
    pub fn from_node(
        state: &str,
        progress: Option<i32>,
        streams: &[(String, J)],
        displays: &BTreeMap<String, J>,
    ) -> Self {
        let mut latest = String::new();
        let mut frames = 0;
        let mut skipped = 0;
        for (port, value) in streams {
            if port != agent_ui::TRANSCRIPT_PORT {
                continue;
            }
            frames += 1;
            match serde_json::from_value::<TranscriptDelta>(value.clone()) {
                Ok(TranscriptDelta::Text(text)) => {
                    latest.push_str(&text);
                    if latest.len() > 4 * LATEST_TAIL {
                        latest = tail(&latest, LATEST_TAIL).to_string();
                    }
                }
                Ok(TranscriptDelta::Event(event)) => {
                    let entry = match event {
                        agent_ui::TranscriptEvent::Entry { entry }
                        | agent_ui::TranscriptEvent::Update { entry } => entry,
                    };
                    if let Some(content) = entry.body.content() {
                        latest = content.shown().to_string();
                    }
                }
                Err(_) => skipped += 1,
            }
        }
        let pending_decisions = match displays.get(agent_ui::DECISIONS_DISPLAY) {
            None => 0,
            Some(v) => match serde_json::from_value::<DecisionsEvent>(v.clone()) {
                Ok(event) => event.pending.len(),
                Err(_) => {
                    skipped += 1;
                    0
                }
            },
        };
        let running =
            matches!(state, "computing" | "running" | "queued") || progress.is_some_and(|p| p < 100);
        AgentBodyState {
            running,
            progress,
            state: state.to_string(),
            latest: tail(&latest, LATEST_TAIL).to_string(),
            pending_decisions,
            frames,
            skipped,
        }
    }

    /// The status line: state, progress and pending decisions.
    pub fn status_line(&self) -> String {
        let mut line = if self.running { "running".to_string() } else { self.state.clone() };
        if let Some(p) = self.progress {
            line.push_str(&format!(" · {p}%"));
        }
        if self.pending_decisions > 0 {
            line.push_str(&format!(" · {} waiting on you", self.pending_decisions));
        }
        if self.skipped > 0 {
            line.push_str(&format!(" · {} malformed", self.skipped));
        }
        line
    }

    /// The quick actions it offers, as the `run.action` each sends.
    pub fn quick_actions(&self) -> Vec<(&'static str, RunAction)> {
        if self.running {
            vec![("Stop", RunAction::SoftStop), ("Force stop", RunAction::ForceStop)]
        } else {
            vec![("Continue", RunAction::Continue), ("Clear queue", RunAction::Clear)]
        }
    }
}

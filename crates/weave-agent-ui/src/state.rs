// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The `composer`, `decisions`, `run_queue` and `agent_body` surfaces as
//! plain data: what each one calls and what it shows, with no window. The
//! views in [`crate::views`] draw these with Lace's widgets.

use std::collections::BTreeMap;

use lace_widgets::agent::{self as lace, Decision, Submission};
use serde_json::Value as J;
use weave_contracts::agent_ui::{
    self, AgentOption, Attachment, Content, ContextUse, DecisionAnswer, DecisionAnswerParams,
    DecisionListParams, DecisionPreview, DecisionRequest, DecisionResolve, DecisionsEvent, EntryBody,
    GrantListParams, GrantRow, GrantSet, PromptCancel, PromptSubmit, RunAction, RunActionParams,
    RunListParams, RunOutcome, RunRow, RunState, SubmitMode, Submitted, TranscriptDelta, Verdict,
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

/// A message as a Markdown quote for the composer: ten lines at most, then
/// an ellipsis and an empty line before whatever was already written.
pub fn reply_quote(text: &str) -> String {
    let mut lines = text.lines();
    let mut out = String::new();
    for line in lines.by_ref().take(10) {
        out.push_str("> ");
        out.push_str(line);
        out.push('\n');
    }
    if lines.next().is_some() {
        out.push_str("> …\n");
    }
    out.push('\n');
    out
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

/// Whether *request* is a question for the person, not an approval.
pub fn is_question(request: &DecisionRequest) -> bool {
    request.is_question()
}

/// The question's text for a surface that names what a node waits on. Never
/// an "allow ...?" sentence.
pub fn question_text(request: &DecisionRequest) -> Option<String> {
    let question = request.question.as_ref()?;
    Some(question.prompt.clone())
}

/// Validate an answer the person typed or picked before it is sent: blank
/// text is not an answer and long text is refused, never cut.
pub fn answer_text(text: &str) -> Result<DecisionAnswer, String> {
    let answer = DecisionAnswer::Text { text: text.to_string() };
    answer.check()?;
    Ok(answer)
}

/// A pending approval as Lace's card shows it: the tool as the title, who
/// asks as the badge (the node's id only when the plugin names no agent), the
/// chain and reason as the summary, the diff or dry run as the preview (the
/// preview text of an offloaded diff). A question is not an approval and has
/// no card here.
pub fn card_request(request: &DecisionRequest) -> lace::DecisionRequest {
    let mut summary = Vec::new();
    if !request.chain.is_empty() {
        summary.push(request.chain.join(" › "));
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
    let asks = if request.agent.is_empty() { &request.uid } else { &request.agent };
    let mut card = lace::DecisionRequest::new(request.tool.clone()).preview(preview).kind(asks.clone());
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
    /// The answer given to a question still listed, until the plugin drops it.
    pub answered: BTreeMap<String, DecisionAnswer>,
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
    /// binds. The panel can answer questions with typed text, so it tells the
    /// plugin so on every read.
    pub fn refresh<C: AgentUiClient>(&mut self, api: &AgentUi<C>) -> Result<(), ClientError> {
        let list = api.decision_list(&DecisionListParams { typed_answers: true, ..Default::default() })?;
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
        self.answered.retain(|id, _| live.contains(id));
    }

    /// Answer *id* as an approval; the card shows the verdict until the plugin
    /// drops it.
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

    /// Answer question *id* with *answer*; the question shows as answered
    /// until the plugin drops it.
    pub fn answer<C: AgentUiClient>(
        &mut self,
        api: &AgentUi<C>,
        id: &str,
        answer: DecisionAnswer,
    ) -> Result<(), ClientError> {
        answer.check().map_err(|message| ClientError::Rpc { code: -32602, message })?;
        api.decision_answer(&DecisionAnswerParams { id: id.to_string(), answer: answer.clone() })?;
        self.answered.insert(id.to_string(), answer);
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

fn tenths(value: u128, suffix: &str) -> String {
    if value % 10 == 0 {
        format!("{}{suffix}", value / 10)
    } else {
        format!("{}.{}{suffix}", value / 10, value % 10)
    }
}

/// A token count in the short form the panels share. Rounding can carry into
/// the next unit: 999,600 tokens are `1M`, not `1000k`.
pub fn format_tokens(tokens: u64) -> String {
    let n = tokens as u128;
    if n < 1_000 {
        return n.to_string();
    }
    if n < 1_000_000 {
        let thousands = (n + 500) / 1_000;
        return if thousands < 1_000 { format!("{thousands}k") } else { "1M".into() };
    }
    if n < 1_000_000_000 {
        let value = (n + 50_000) / 100_000;
        return if value < 10_000 { tenths(value, "M") } else { "1G".into() };
    }
    if n < 1_000_000_000_000 {
        let value = (n + 50_000_000) / 100_000_000;
        return if value < 10_000 { tenths(value, "G") } else { "1T".into() };
    }
    tenths((n + 50_000_000_000) / 100_000_000_000, "T")
}

/// The used share of a model's context, when its size is known and nonzero.
pub fn context_ratio(context: &ContextUse) -> Option<f64> {
    context.size.filter(|size| *size > 0).map(|size| context.used as f64 / size as f64)
}

/// The context text used by the Prompt, the run queue and the agent body.
pub fn context_text(context: &ContextUse) -> String {
    let used = format_tokens(context.used);
    let Some(size) = context.size.filter(|size| *size > 0) else {
        return used;
    };
    let ratio = context.used as f64 / size as f64;
    let rounded = (ratio * 100.0).round() as u64;
    let percent = if ratio > 0.0 && rounded == 0 { "<1 %".to_string() } else { format!("{rounded} %") };
    format!("{used} / {} · {percent}", format_tokens(size))
}

/// Row options with the answer to `agent.options` filling only what the row
/// leaves empty. Row order and explicit nonempty values win.
pub fn merged_options(row: Option<&RunRow>, asked: Option<&[AgentOption]>) -> Vec<AgentOption> {
    let mut options = row.map(|row| row.options.clone()).unwrap_or_default();
    for option in asked.unwrap_or_default() {
        match options.iter_mut().find(|current| current.id == option.id) {
            Some(current) => {
                if current.label.is_empty() {
                    current.label = option.label.clone();
                }
                if current.value.is_empty() {
                    current.value = option.value.clone();
                }
                if current.choices.is_empty() {
                    current.choices = option.choices.clone();
                }
            }
            None => options.push(option.clone()),
        }
    }
    options
}

fn option_value<'a>(row: &'a RunRow, id: &str) -> Option<&'a str> {
    row.options
        .iter()
        .find(|option| option.id == id)
        .map(|option| option.value.as_str())
        .filter(|value| !value.is_empty())
}

/// The model, effort and context line an agent body shows, with unknown parts
/// left out.
pub fn run_summary(row: Option<&RunRow>) -> String {
    let Some(row) = row else { return String::new() };
    let mut parts = Vec::new();
    if let Some(model) =
        row.model.as_deref().filter(|model| !model.is_empty()).or_else(|| option_value(row, "model"))
    {
        parts.push(model.to_string());
    }
    if let Some(effort) = option_value(row, "effort") {
        parts.push(effort.to_string());
    }
    if let Some(context) = &row.context {
        parts.push(context_text(context));
    }
    parts.join(" · ")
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
    /// The shared run row's model, effort and context summary.
    pub detail: String,
    pub progress: Option<i32>,
    /// The node's state word (`ok`, `error`, `computing`, …).
    pub state: String,
    /// What the agent last said or did in this run: the tail of its text, or
    /// one line on the tool it calls. Never the person's own prompt, and no
    /// raw arguments or results.
    pub latest: String,
    /// Pending decisions for this node, from its `decisions` display.
    pub pending_decisions: usize,
    /// The first pending decision, as the question it asks.
    pub question: Option<String>,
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

/// What *entry* leaves in an agent's body: an answer's text, one line on a tool
/// call or its failure, nothing of the person's prompt. `None` keeps the line
/// that is there.
fn entry_line(entry: &agent_ui::Entry) -> Option<String> {
    match &entry.body {
        EntryBody::Message { content, .. } => Some(match entry.role {
            agent_ui::Role::Assistant => content.shown().to_string(),
            _ => String::new(),
        }),
        EntryBody::ToolCall { tool, .. } => Some(format!("Calls {tool}")),
        EntryBody::ToolResult { tool, is_error: true, .. } => Some(format!("{tool} failed")),
        EntryBody::ToolResult { .. } => None,
        EntryBody::Notice { text } => Some(text.clone()),
    }
}

/// An answer in running words, for the few lines a node has: no code blocks,
/// no Markdown marks, no line breaks.
fn plain(text: &str) -> String {
    if !text.contains(['\n', '*', '`', '#', '|']) {
        return text.to_string();
    }
    let mut out = String::new();
    let mut code = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("```") {
            code = !code;
            continue;
        }
        // A table is no sentence, and neither is a rule.
        if code || line.starts_with('|') || line.is_empty() || line.chars().all(|c| "-*_= ".contains(c)) {
            continue;
        }
        let line = line.trim_start_matches('#').trim_start();
        let line = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).unwrap_or(line);
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&line.replace("**", "").replace('`', ""));
    }
    out
}

/// Whether a node in *state* is at work. Weave writes the states in
/// capitals (`COMPUTING`), a run's own are small (`running`, `queued`).
pub fn is_running(state: &str) -> bool {
    ["computing", "running", "queued"].iter().any(|s| state.eq_ignore_ascii_case(s))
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
        // Whether the next text continues what `latest` holds.
        let mut open = false;
        let mut frames = 0;
        let mut skipped = 0;
        for (port, value) in streams {
            if port != agent_ui::TRANSCRIPT_PORT {
                continue;
            }
            frames += 1;
            match serde_json::from_value::<TranscriptDelta>(value.clone()) {
                Ok(TranscriptDelta::Text(text)) => {
                    if !std::mem::replace(&mut open, true) {
                        latest.clear();
                    }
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
                    if let Some(line) = entry_line(&entry) {
                        latest = line;
                        // An agent's message may go on as text.
                        open = matches!(entry.body, EntryBody::Message { .. });
                    }
                }
                Err(_) => skipped += 1,
            }
        }
        let pending = match displays.get(agent_ui::DECISIONS_DISPLAY) {
            None => Vec::new(),
            Some(v) => match serde_json::from_value::<DecisionsEvent>(v.clone()) {
                Ok(event) => event.pending,
                Err(_) => {
                    skipped += 1;
                    Vec::new()
                }
            },
        };
        let question = pending.first().map(|ask| match &ask.question {
            Some(question) => question.prompt.clone(),
            None => match (ask.tool.is_empty(), ask.reason.is_empty()) {
                (false, _) => format!("allow {}?", ask.tool),
                (true, false) => ask.reason.clone(),
                (true, true) => "a decision".to_string(),
            },
        });
        // Not by the progress: a node that never ran is described with 0, and
        // a finished one keeps the last it reported.
        let running = is_running(state);
        AgentBodyState {
            running,
            detail: String::new(),
            progress,
            state: state.to_string(),
            latest: tail(&plain(&latest), LATEST_TAIL).to_string(),
            pending_decisions: pending.len(),
            question,
            frames,
            skipped,
        }
    }

    /// The status line: what it waits for, or that it works. `None` while
    /// there is nothing to say: the node shows its own state above.
    pub fn status_line(&self) -> Option<String> {
        let mut line = match &self.question {
            Some(question) => {
                let more = match self.pending_decisions {
                    0 | 1 => String::new(),
                    n => format!(" (and {} more)", n - 1),
                };
                format!("Waiting for you: {question}{more}")
            }
            None if self.running => match self.progress.filter(|p| *p > 0) {
                Some(p) => format!("Working · {p}%"),
                None => "Working…".to_string(),
            },
            None if self.state.eq_ignore_ascii_case("error") => "Stopped with an error".to_string(),
            None => String::new(),
        };
        if self.skipped > 0 {
            if !line.is_empty() {
                line.push_str(" · ");
            }
            line.push_str(&format!("{} unreadable", self.skipped));
        }
        (!line.is_empty()).then_some(line)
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

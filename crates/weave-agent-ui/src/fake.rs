// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! [`FakeAgentPlugin`]: an in-memory agent plugin that serves
//! `weave-agent-ui 1.0-draft` from fixtures, for the surfaces' tests (it
//! replaces `silk-gpui`'s `FakeBackend`) and for previews.
//!
//! It keeps the contract as a real plugin must: pages of at most 50 entries
//! and 256 KiB, bodies over 4 KiB offloaded as `{preview, size, mime, blob}`,
//! `blob.get` in chunks of at most 256 KiB, and the contract's error codes.
//! Every call is logged with the bytes its answer took, so a test can say
//! what moved over the RPC.
//!
//! The blob key is SHA-256 here, standing in for the BLAKE3 a real store
//! uses: the surfaces treat the hash as an opaque 64-hex-digit key.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value as J, json};
use sha2::{Digest, Sha256};
use weave_contracts::agent_ui::{
    Abilities, Ack, AgentChoice, AgentOption, AgentOptions, AgentOptionsParams, BlobChunk, BlobGet, BlobHash,
    BlobPut, BlobStored, Branch, Content, ContextUse, DecisionAnswer, DecisionAnswerParams, DecisionList,
    DecisionListParams, DecisionQuestion, DecisionRequest, DecisionResolve, DecisionsEvent, Entry, EntryBody,
    GrantList, GrantListParams, GrantRow, GrantSet, HistoryPage, HistoryPageParams, MAX_BLOB_CHUNK,
    MAX_PAGE_BYTES, MAX_PAGE_ENTRIES, Method, Picture, PromptCancel, PromptSubmit, QueueItem, Role,
    RunAction, RunActionParams, RunList, RunListParams, RunOutcome, RunRow, RunState, SessionEdit,
    SessionEdited, SessionOp, SessionTree, SessionTreeParams, SubmitMode, Submitted, TranscriptDelta,
    TranscriptEvent, Verdict, codes,
};

use crate::client::{AgentUiClient, ClientError};

/// One logged call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub method: String,
    pub params: J,
    /// Bytes of the answer's JSON (0 for an error).
    pub bytes: usize,
}

#[derive(Debug, Default)]
struct State {
    sessions: BTreeMap<String, (String, Vec<Entry>)>,
    /// Every conversation of a node that has been forked; the current one's
    /// entries are in `sessions`.
    branches: BTreeMap<String, Vec<(Branch, Vec<Entry>)>>,
    blobs: HashMap<BlobHash, Vec<u8>>,
    uploads: HashMap<String, Vec<u8>>,
    decisions: Vec<DecisionRequest>,
    resolved: Vec<(String, Verdict)>,
    answered: Vec<(String, DecisionAnswer)>,
    typed_answers_seen: bool,
    runs: Vec<RunRow>,
    /// Options for nodes that have not run and therefore have no run row.
    agent_options: BTreeMap<String, Vec<AgentOption>>,
    grants: Vec<GrantRow>,
    submitted: Vec<PromptSubmit>,
    cancelled: Vec<PromptCancel>,
    actions: Vec<RunActionParams>,
    edits: Vec<SessionEdit>,
    calls: Vec<Call>,
    next: u64,
}

/// An agent plugin serving the contract from memory. See the module docs.
#[derive(Debug, Default)]
pub struct FakeAgentPlugin {
    namespace: String,
    state: RefCell<State>,
}

/// The key the fake stores *bytes* under.
pub fn blob_key(bytes: &[u8]) -> BlobHash {
    BlobHash::from_bytes(Sha256::digest(bytes).into())
}

fn rpc(code: i64, message: impl Into<String>) -> ClientError {
    ClientError::Rpc { code, message: message.into() }
}

fn read<T: DeserializeOwned>(method: &str, params: J) -> Result<T, ClientError> {
    serde_json::from_value(params).map_err(|e| rpc(-32602, format!("{method}: invalid params: {e}")))
}

fn answer<T: Serialize>(value: &T) -> J {
    serde_json::to_value(value).unwrap_or(J::Null)
}

impl FakeAgentPlugin {
    /// An empty plugin serving *namespace*.
    pub fn new(namespace: impl Into<String>) -> Self {
        FakeAgentPlugin { namespace: namespace.into(), state: RefCell::default() }
    }

    /// The fixture every surface test starts from: an agent node `n-agent`
    /// with a short conversation, a running run with a queued prompt and a
    /// worker, an idle reviewer, one pending decision with a diff, and three
    /// access rows.
    pub fn fixture(namespace: impl Into<String>) -> Self {
        let plugin = FakeAgentPlugin::new(namespace);
        plugin.add_message("n-agent", Role::User, "Summarise the log.");
        plugin.add_tool_call("n-agent", "c1", "fs.read", "{\"path\": \"run.log\"}");
        plugin.add_tool_result("n-agent", "c1", "fs.read", "line 1\nline 2\n", false);
        plugin.add_message("n-agent", Role::Assistant, "The run failed at step 3.");
        plugin.set_runs(vec![
            RunRow {
                uid: "n-agent".into(),
                label: "Coder".into(),
                state: RunState::Running,
                run: Some("r-1".into()),
                queue: vec![QueueItem {
                    id: "q-1".into(),
                    text: "Then fix it.".into(),
                    mode: Default::default(),
                }],
                workers: vec![weave_contracts::agent_ui::WorkerItem {
                    id: "w-1".into(),
                    label: "tester".into(),
                    state: weave_contracts::agent_ui::WorkerState::Idle,
                }],
                outcome: None,
                context: Some(ContextUse { used: 30_802, size: Some(1_000_000) }),
                model: Some("Large".into()),
                options: vec![
                    option("model", "Model", &["Large", "Small"]),
                    option("effort", "Effort", &["Low", "High"]),
                ],
                abilities: Abilities { fork: true, rewind: true, as_text: false },
            },
            RunRow {
                uid: "n-review".into(),
                label: "Reviewer".into(),
                state: RunState::Idle,
                outcome: Some(RunOutcome::RoundsExhausted { rounds: 40 }),
                ..RunRow::default()
            },
        ]);
        plugin.add_decision(DecisionRequest {
            id: "d-1".into(),
            uid: "n-agent".into(),
            agent: "coder".into(),
            tool: "fs.write".into(),
            args: Content::inline("{\"path\": \"src/lib.rs\"}"),
            reason: "writes outside the scratch folder".into(),
            chain: vec!["planner".into(), "coder".into()],
            preview: Some(weave_contracts::agent_ui::DecisionPreview::Diff {
                path: Some("src/lib.rs".into()),
                diff: Content::inline("@@ -1 +1 @@\n-a\n+b\n"),
            }),
            question: None,
        });
        plugin.set_grants(vec![
            grant("g-1", weave_contracts::agent_ui::GrantKind::Grant, "fs.write", None, true),
            grant("t-fs.read", weave_contracts::agent_ui::GrantKind::Tool, "fs.read", Some("n-agent"), true),
            grant("p-1", weave_contracts::agent_ui::GrantKind::Pin, "tool.wasm", None, false),
        ]);
        plugin
    }

    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    fn next_id(&self, prefix: &str) -> String {
        let mut s = self.state.borrow_mut();
        s.next += 1;
        format!("{prefix}-{}", s.next)
    }

    /// Store *text* and give the content it travels as (offloaded over
    /// 4 KiB).
    pub fn content(&self, text: &str, mime: &str) -> Content {
        let mut stored = None;
        let content = Content::for_text(text, mime, |bytes| {
            let key = blob_key(bytes);
            stored = Some((key.clone(), bytes.to_vec()));
            key
        });
        if let Some((key, bytes)) = stored {
            self.state.borrow_mut().blobs.insert(key, bytes);
        }
        content
    }

    /// Append *body* to *uid*'s session; returns the entry.
    pub fn add_entry(&self, uid: &str, role: Role, body: EntryBody) -> Entry {
        self.add_shown(uid, role, body, vec![])
    }

    /// [`Self::add_entry`] with pictures.
    pub fn add_shown(&self, uid: &str, role: Role, body: EntryBody, pictures: Vec<Picture>) -> Entry {
        let entry = Entry { id: self.next_id("e"), role, at: None, body, pictures };
        self.add_stored(uid, entry.clone());
        entry
    }

    /// Append an entry with the exact wire id and time a test needs.
    pub fn add_stored(&self, uid: &str, entry: Entry) {
        let mut s = self.state.borrow_mut();
        let session =
            s.sessions.entry(uid.to_string()).or_insert_with(|| (format!("conv-{uid}"), Vec::new()));
        session.1.push(entry);
    }

    /// Hold *bytes* as a picture called *name*.
    pub fn picture(&self, name: &str, bytes: &[u8]) -> Picture {
        let info = lace_widgets::agent::read_picture(bytes);
        let blob = blob_key(bytes);
        self.state.borrow_mut().blobs.insert(blob.clone(), bytes.to_vec());
        Picture {
            name: name.into(),
            mime: info.map_or("application/octet-stream", |i| i.mime).into(),
            size: bytes.len() as u64,
            width: info.map_or(0, |i| i.width),
            height: info.map_or(0, |i| i.height),
            blob,
        }
    }

    pub fn add_message(&self, uid: &str, role: Role, text: &str) -> Entry {
        let content = self.content(text, "text/markdown");
        self.add_entry(uid, role, EntryBody::Message { content, citations: vec![] })
    }

    pub fn add_tool_call(&self, uid: &str, call: &str, tool: &str, args: &str) -> Entry {
        let args = self.content(args, "application/json");
        self.add_entry(
            uid,
            Role::Assistant,
            EntryBody::ToolCall { call: call.into(), tool: tool.into(), args },
        )
    }

    pub fn add_tool_result(&self, uid: &str, call: &str, tool: &str, text: &str, is_error: bool) -> Entry {
        let content = self.content(text, "text/plain");
        self.add_entry(
            uid,
            Role::Tool,
            EntryBody::ToolResult { call: call.into(), tool: tool.into(), is_error, content },
        )
    }

    pub fn add_decision(&self, decision: DecisionRequest) {
        self.state.borrow_mut().decisions.push(decision);
    }

    /// A pending question for *uid*, with optional choices.
    pub fn add_question(&self, id: &str, uid: &str, prompt: &str, choices: &[&str]) -> DecisionRequest {
        let request = DecisionRequest {
            id: id.into(),
            uid: uid.into(),
            agent: "coder".into(),
            tool: "ask_user".into(),
            args: Content::inline(prompt),
            reason: String::new(),
            chain: vec!["planner".into(), "coder".into()],
            preview: None,
            question: Some(DecisionQuestion {
                prompt: prompt.into(),
                reason: Some("needed to continue".into()),
                choices: (!choices.is_empty()).then(|| choices.iter().map(|c| (*c).to_string()).collect()),
            }),
        };
        self.add_decision(request.clone());
        request
    }

    pub fn set_runs(&self, runs: Vec<RunRow>) {
        self.state.borrow_mut().runs = runs;
    }

    /// Answer `agent.options` for a node that has no run row yet.
    pub fn set_agent_options(&self, uid: &str, options: Vec<AgentOption>) {
        self.state.borrow_mut().agent_options.insert(uid.to_string(), options);
    }

    pub fn set_grants(&self, grants: Vec<GrantRow>) {
        self.state.borrow_mut().grants = grants;
    }

    /// The bytes stored under *hash*.
    pub fn blob(&self, hash: &BlobHash) -> Option<Vec<u8>> {
        self.state.borrow().blobs.get(hash).cloned()
    }

    /// Every call so far.
    pub fn calls(&self) -> Vec<Call> {
        self.state.borrow().calls.clone()
    }

    /// The calls of one method (named without the namespace).
    pub fn calls_to(&self, method: Method) -> Vec<Call> {
        let name = method.qualified(&self.namespace);
        self.calls().into_iter().filter(|c| c.method == name).collect()
    }

    pub fn clear_calls(&self) {
        self.state.borrow_mut().calls.clear();
    }

    pub fn submitted(&self) -> Vec<PromptSubmit> {
        self.state.borrow().submitted.clone()
    }

    pub fn cancelled(&self) -> Vec<PromptCancel> {
        self.state.borrow().cancelled.clone()
    }

    pub fn actions(&self) -> Vec<RunActionParams> {
        self.state.borrow().actions.clone()
    }

    pub fn edits(&self) -> Vec<SessionEdit> {
        self.state.borrow().edits.clone()
    }

    pub fn resolved(&self) -> Vec<(String, Verdict)> {
        self.state.borrow().resolved.clone()
    }

    pub fn answered(&self) -> Vec<(String, DecisionAnswer)> {
        self.state.borrow().answered.clone()
    }

    pub fn typed_answers_seen(&self) -> bool {
        self.state.borrow().typed_answers_seen
    }

    pub fn grants(&self) -> Vec<GrantRow> {
        self.state.borrow().grants.clone()
    }

    /// The `decisions` event for *uid*, as its run's `display` frame carries
    /// it.
    pub fn decisions_event(&self, uid: &str) -> DecisionsEvent {
        let pending = self.state.borrow().decisions.iter().filter(|d| d.uid == uid).cloned().collect();
        DecisionsEvent { uid: uid.to_string(), pending }
    }

    /// *text* as the live `transcript` frames of a run, one delta per piece
    /// of at most *piece* bytes (cut on character boundaries).
    pub fn text_frames(text: &str, piece: usize) -> Vec<(String, J)> {
        let mut out = Vec::new();
        let mut start = 0;
        while start < text.len() {
            let mut end = (start + piece.max(1)).min(text.len());
            while !text.is_char_boundary(end) {
                end += 1;
            }
            out.push((
                "transcript".to_string(),
                answer(&TranscriptDelta::Text(text[start..end].to_string())),
            ));
            start = end;
        }
        out
    }

    /// A live `entry` event frame for *entry*.
    pub fn entry_frame(entry: Entry) -> (String, J) {
        ("transcript".to_string(), answer(&TranscriptDelta::Event(TranscriptEvent::Entry { entry })))
    }

    fn serve(&self, method: Method, params: J) -> Result<J, ClientError> {
        let name = method.as_str();
        match method {
            Method::HistoryPage => {
                let p: HistoryPageParams = read(name, params)?;
                let s = self.state.borrow();
                let Some((session, entries)) = s.sessions.get(&p.uid) else {
                    return Err(rpc(codes::NOT_FOUND, format!("no agent node {:?}", p.uid)));
                };
                if p.session.as_ref().is_some_and(|want| want != session) {
                    return Err(rpc(codes::NOT_FOUND, format!("no session {:?}", p.session)));
                }
                let end = match &p.before {
                    None => entries.len(),
                    Some(cursor) => cursor
                        .strip_prefix("c-")
                        .and_then(|n| n.parse::<usize>().ok())
                        .filter(|n| *n <= entries.len())
                        .ok_or_else(|| rpc(codes::NOT_FOUND, format!("no cursor {cursor:?}")))?,
                };
                let limit = p.limit.map_or(MAX_PAGE_ENTRIES, |l| (l as usize).min(MAX_PAGE_ENTRIES)).max(1);
                let mut start = end.saturating_sub(limit);
                // Keep the page under 256 KiB: drop its oldest entries.
                loop {
                    let page = HistoryPage {
                        session: session.clone(),
                        entries: entries[start..end].to_vec(),
                        before: (start > 0).then(|| format!("c-{start}")),
                    };
                    if serde_json::to_vec(&page).map_or(0, |v| v.len()) <= MAX_PAGE_BYTES || start + 1 >= end
                    {
                        return Ok(answer(&page));
                    }
                    start += 1;
                }
            }
            Method::BlobGet => {
                let p: BlobGet = read(name, params)?;
                if p.check().is_err() {
                    return Err(rpc(
                        codes::LIMIT,
                        format!("blob.get asks for {} bytes; 1 to {MAX_BLOB_CHUNK}", p.len),
                    ));
                }
                let s = self.state.borrow();
                let bytes = s
                    .blobs
                    .get(&p.hash)
                    .ok_or_else(|| rpc(codes::UNKNOWN_BLOB, format!("no blob {}", p.hash)))?;
                let size = bytes.len() as u64;
                let start = p.offset.min(size) as usize;
                let end = (p.offset + p.len).min(size) as usize;
                Ok(answer(&BlobChunk::new(p.hash.clone(), p.offset, size, &bytes[start..end])))
            }
            Method::BlobPut => {
                let p: BlobPut = read(name, params)?;
                let piece = p.bytes().map_err(|e| rpc(codes::LIMIT, e.to_string()))?;
                let mut s = self.state.borrow_mut();
                let held = s.uploads.entry(p.upload.clone()).or_default();
                if held.len() as u64 != p.offset {
                    return Err(rpc(codes::LIMIT, "a piece out of order"));
                }
                held.extend(piece);
                let received = held.len() as u64;
                if received < p.size {
                    return Ok(answer(&BlobStored { received, blob: None }));
                }
                let bytes = s.uploads.remove(&p.upload).unwrap_or_default();
                let key = blob_key(&bytes);
                s.blobs.insert(key.clone(), bytes);
                Ok(answer(&BlobStored { received, blob: Some(key) }))
            }
            Method::PromptSubmit => {
                let p: PromptSubmit = read(name, params)?;
                let running =
                    self.state.borrow().runs.iter().any(|r| r.uid == p.uid && r.state == RunState::Running);
                let queued = running && matches!(p.mode, SubmitMode::Send | SubmitMode::Queue);
                let id = self.next_id(if queued { "q" } else { "r" });
                let mut s = self.state.borrow_mut();
                s.submitted.push(p.clone());
                if queued {
                    if let Some(run) = s.runs.iter_mut().find(|r| r.uid == p.uid) {
                        run.queue.push(QueueItem {
                            id: id.clone(),
                            text: p.text.clone(),
                            mode: Default::default(),
                        });
                    }
                    Ok(answer(&Submitted { run: None, queued: Some(id) }))
                } else {
                    Ok(answer(&Submitted { run: Some(id), queued: None }))
                }
            }
            Method::PromptCancel => {
                let p: PromptCancel = read(name, params)?;
                let mut s = self.state.borrow_mut();
                let Some(run) = s.runs.iter_mut().find(|r| r.uid == p.uid) else {
                    return Err(rpc(codes::NOT_FOUND, format!("no agent node {:?}", p.uid)));
                };
                if run.state == RunState::Idle {
                    return Err(rpc(codes::REFUSED, "nothing to stop"));
                }
                run.state = if p.force { RunState::Idle } else { RunState::Stopping };
                if p.force {
                    run.outcome = Some(RunOutcome::Stopped);
                    run.run = None;
                }
                s.cancelled.push(p);
                Ok(answer(&Ack {}))
            }
            Method::DecisionList => {
                let p: DecisionListParams = read(name, params)?;
                let mut s = self.state.borrow_mut();
                if p.typed_answers {
                    s.typed_answers_seen = true;
                }
                let decisions = s
                    .decisions
                    .iter()
                    .filter(|d| p.uid.as_ref().is_none_or(|u| &d.uid == u))
                    .cloned()
                    .collect();
                Ok(answer(&DecisionList { decisions }))
            }
            Method::DecisionResolve => {
                let p: DecisionResolve = read(name, params)?;
                let mut s = self.state.borrow_mut();
                let Some(ix) = s.decisions.iter().position(|d| d.id == p.id) else {
                    return Err(rpc(codes::REFUSED, format!("decision {:?} is not pending", p.id)));
                };
                if s.decisions[ix].is_question() {
                    return Err(rpc(codes::REFUSED, format!("{} is a question, not an approval", p.id)));
                }
                let decision = s.decisions.remove(ix);
                if p.verdict == Verdict::Always {
                    let id = format!("g-{}", decision.tool);
                    s.grants.push(grant(
                        &id,
                        weave_contracts::agent_ui::GrantKind::Grant,
                        &decision.tool,
                        None,
                        true,
                    ));
                }
                s.resolved.push((p.id, p.verdict));
                Ok(answer(&Ack {}))
            }
            Method::DecisionAnswer => {
                let p: DecisionAnswerParams = read(name, params)?;
                if let Err(message) = p.answer.check() {
                    let code = match &p.answer {
                        DecisionAnswer::Text { text } if !text.trim().is_empty() => codes::LIMIT,
                        _ => codes::REFUSED,
                    };
                    return Err(rpc(code, message));
                }
                let mut s = self.state.borrow_mut();
                let Some(ix) = s.decisions.iter().position(|d| d.id == p.id) else {
                    return Err(rpc(codes::NOT_FOUND, format!("question {:?} is not pending", p.id)));
                };
                if !s.decisions[ix].is_question() {
                    return Err(rpc(codes::REFUSED, format!("{} is an approval, not a question", p.id)));
                }
                s.decisions.remove(ix);
                s.answered.push((p.id, p.answer));
                Ok(answer(&Ack {}))
            }
            Method::RunList => {
                let p: RunListParams = read(name, params)?;
                let s = self.state.borrow();
                let runs =
                    s.runs.iter().filter(|r| p.uid.as_ref().is_none_or(|u| &r.uid == u)).cloned().collect();
                Ok(answer(&RunList { runs }))
            }
            Method::RunAction => {
                let p: RunActionParams = read(name, params)?;
                let mut s = self.state.borrow_mut();
                let known = match &p.action {
                    RunAction::SetOption { .. } => s.agent_options.get(&p.uid).cloned(),
                    _ => None,
                };
                if let Some(options) = known.clone()
                    && !s.runs.iter().any(|run| run.uid == p.uid)
                {
                    s.runs.push(RunRow { uid: p.uid.clone(), options, ..RunRow::default() });
                }
                let Some(run) = s.runs.iter_mut().find(|r| r.uid == p.uid) else {
                    return Err(rpc(codes::NOT_FOUND, format!("no agent node {:?}", p.uid)));
                };
                match &p.action {
                    RunAction::SoftStop => run.state = RunState::Stopping,
                    RunAction::ForceStop => {
                        run.state = RunState::Idle;
                        run.run = None;
                        run.outcome = Some(RunOutcome::Stopped);
                    }
                    RunAction::Clear => run.queue.clear(),
                    RunAction::Continue => {
                        run.state = RunState::Running;
                        run.outcome = None;
                    }
                    RunAction::Remove { item } => {
                        let before = run.queue.len();
                        run.queue.retain(|q| &q.id != item);
                        if run.queue.len() == before {
                            return Err(rpc(codes::NOT_FOUND, format!("no queue item {item:?}")));
                        }
                    }
                    RunAction::SetMode { item, mode } => match run.queue.iter_mut().find(|q| &q.id == item) {
                        Some(q) => q.mode = *mode,
                        None => return Err(rpc(codes::NOT_FOUND, format!("no queue item {item:?}"))),
                    },
                    RunAction::SetOption { option, value } => {
                        match run.options.iter_mut().find(|o| &o.id == option) {
                            Some(o) => o.value = value.clone(),
                            None => {
                                let Some(mut options) = known else {
                                    return Err(rpc(codes::NOT_FOUND, format!("no option {option:?}")));
                                };
                                let Some(current) = options.iter_mut().find(|o| &o.id == option) else {
                                    return Err(rpc(codes::NOT_FOUND, format!("no option {option:?}")));
                                };
                                current.value = value.clone();
                                run.options = options;
                            }
                        }
                    }
                    _ => {}
                }
                s.actions.push(p);
                Ok(answer(&Ack {}))
            }
            Method::GrantList => {
                let p: GrantListParams = read(name, params)?;
                let s = self.state.borrow();
                let grants = s.grants.iter().filter(|g| g.uid.is_none() || g.uid == p.uid).cloned().collect();
                Ok(answer(&GrantList { grants }))
            }
            Method::GrantSet => {
                let p: GrantSet = read(name, params)?;
                let mut s = self.state.borrow_mut();
                match s.grants.iter_mut().find(|g| g.id == p.id) {
                    Some(g) => g.enabled = p.enabled,
                    None => return Err(rpc(codes::NOT_FOUND, format!("no grant {:?}", p.id))),
                }
                Ok(answer(&Ack {}))
            }
            Method::AgentOptions => {
                let p: AgentOptionsParams = read(name, params)?;
                let s = self.state.borrow();
                if let Some(options) = s.agent_options.get(&p.uid) {
                    return Ok(answer(&AgentOptions { options: options.clone() }));
                }
                let run = s
                    .runs
                    .iter()
                    .find(|r| r.uid == p.uid)
                    .ok_or_else(|| rpc(codes::NOT_FOUND, format!("no agent node {:?}", p.uid)))?;
                Ok(answer(&AgentOptions { options: run.options.clone() }))
            }
            Method::SessionTree => {
                let p: SessionTreeParams = read(name, params)?;
                self.state.borrow_mut().tree(&p.uid).map(|t| answer(&t))
            }
            Method::SessionEdit => {
                let p: SessionEdit = read(name, params)?;
                let id = self.next_id("fork");
                self.state.borrow_mut().edit(p, id).map(|e| answer(&e))
            }
        }
    }
}

impl State {
    /// *uid*'s conversations, the current one's stored entries brought up to
    /// date.
    fn all(&mut self, uid: &str) -> Result<&mut Vec<(Branch, Vec<Entry>)>, ClientError> {
        let (id, entries) = self
            .sessions
            .get(uid)
            .cloned()
            .ok_or_else(|| rpc(codes::NOT_FOUND, format!("no agent node {uid:?}")))?;
        let all = self.branches.entry(uid.to_string()).or_default();
        match all.iter_mut().find(|(b, _)| b.id == id) {
            Some((_, held)) => *held = entries,
            None => {
                all.push((Branch { id, label: "Main".into(), parent: None, shared: None, at: None }, entries))
            }
        }
        Ok(all)
    }

    fn tree(&mut self, uid: &str) -> Result<SessionTree, ClientError> {
        let (current, now) = self.sessions.get(uid).cloned().unwrap_or_default();
        let branches = self
            .all(uid)?
            .iter()
            .map(|(branch, entries)| {
                let shared = entries.iter().zip(&now).take_while(|(a, b)| a.id == b.id).last();
                let shared = shared.filter(|_| branch.id != current).map(|(e, _)| e.id.clone());
                Branch { shared, ..branch.clone() }
            })
            .collect();
        Ok(SessionTree { current, branches })
    }

    fn edit(&mut self, p: SessionEdit, id: String) -> Result<SessionEdited, ClientError> {
        if self.runs.iter().any(|run| run.uid == p.uid && run.state != RunState::Idle) {
            return Err(rpc(codes::REFUSED, "the agent is running"));
        }
        let missing = |what: &str| rpc(codes::NOT_FOUND, format!("no {what:?}"));
        self.all(&p.uid)?;
        let (current, entries) = self.sessions.get(&p.uid).cloned().unwrap_or_default();
        let mut draft = None;
        match &p.edit {
            SessionOp::Fork { entry } | SessionOp::Rewind { entry } => {
                let at = entries.iter().position(|e| &e.id == entry).ok_or_else(|| missing(entry))?;
                let cut = if entries[at].role == Role::User {
                    draft = entries[at].body.content().map(|c| c.shown().to_string());
                    at
                } else {
                    let next = entries[at..].iter().position(|e| e.role == Role::User);
                    next.map_or(entries.len(), |n| at + n)
                };
                let kept = entries[..cut].to_vec();
                if matches!(p.edit, SessionOp::Fork { .. }) {
                    let branch = Branch {
                        id: id.clone(),
                        label: id.clone(),
                        parent: Some(current),
                        shared: None,
                        at: None,
                    };
                    self.all(&p.uid)?.push((branch, kept.clone()));
                    self.sessions.insert(p.uid.clone(), (id, kept));
                } else {
                    self.sessions.insert(p.uid.clone(), (current, kept));
                }
            }
            SessionOp::Switch { session } => {
                let all = self.all(&p.uid)?;
                let to =
                    all.iter().find(|(b, _)| &b.id == session).ok_or_else(|| missing(session))?.1.clone();
                self.sessions.insert(p.uid.clone(), (session.clone(), to));
            }
            SessionOp::Remove { session } => {
                if *session == current {
                    return Err(rpc(codes::REFUSED, "this is the conversation in use"));
                }
                let all = self.all(&p.uid)?;
                let at = all.iter().position(|(b, _)| &b.id == session).ok_or_else(|| missing(session))?;
                all.remove(at);
            }
        }
        let tree = self.tree(&p.uid)?;
        self.edits.push(p);
        Ok(SessionEdited { tree, draft })
    }
}

/// A list with its first choice in force.
pub fn option(id: &str, label: &str, choices: &[&str]) -> AgentOption {
    AgentOption {
        id: id.into(),
        label: label.into(),
        value: choices[0].to_lowercase(),
        choices: choices
            .iter()
            .map(|c| AgentChoice { value: c.to_lowercase(), label: (*c).into(), note: None })
            .collect(),
    }
}

fn grant(
    id: &str,
    kind: weave_contracts::agent_ui::GrantKind,
    subject: &str,
    uid: Option<&str>,
    enabled: bool,
) -> GrantRow {
    GrantRow {
        id: id.into(),
        kind,
        subject: subject.into(),
        scope: String::new(),
        group: None,
        uid: uid.map(str::to_string),
        granted_by: None,
        expires: None,
        floor: None,
        enabled,
    }
}

impl AgentUiClient for FakeAgentPlugin {
    fn call(&self, method: &str, params: J) -> Result<J, ClientError> {
        let result = match Method::from_qualified(&self.namespace, method) {
            Some(m) => self.serve(m, params.clone()),
            None => Err(rpc(-32601, format!("method not found: {method}"))),
        };
        let bytes = result.as_ref().map_or(0, |v| serde_json::to_vec(v).map_or(0, |b| b.len()));
        self.state.borrow_mut().calls.push(Call { method: method.to_string(), params, bytes });
        result
    }
}

/// `plugins.list` as Weave reports a set declaring *surfaces* under
/// *namespace* (what [`crate::surfaces::SurfacePlan::from_plugins_list`]
/// reads).
pub fn plugins_list(set: &str, namespace: &str, surfaces: &[&str], controls: &[&str], kinds: &[&str]) -> J {
    json!({
        "sets": [{
            "id": set,
            "kinds": kinds,
            "ui": {
                "contract": weave_contracts::agent_ui::CONTRACT,
                "namespace": namespace,
                "surfaces": surfaces.iter().map(|k| json!({"kind": k, "fallback": "unknown_dock"})).collect::<Vec<_>>(),
                "controls": controls.iter().map(|k| json!({"kind": k, "fallback": "opaque_control"})).collect::<Vec<_>>(),
            }
        }]
    })
}

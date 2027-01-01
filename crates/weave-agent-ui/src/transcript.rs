// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The `transcript` surface: `history.page`, `blob.get` and the live
//! `transcript` stream onto Lace's transcript.
//!
//! [`TranscriptBinding`] is the whole binding, as plain data: it maps the
//! contract's entries onto Lace's [`EntryKind`]s, pages scrollback in (at most
//! 50 entries and 256 KiB a page, older first), applies live deltas (a string
//! appends byte for byte to the newest message, an object adds or replaces an
//! entry), and fetches an expanded tool result's blob chunk by chunk through
//! a per-hash cache that forgets what has scrolled far away.
//!
//! It drives a [`TranscriptSink`]: Lace's [`TranscriptModel`] directly (the
//! tests, which need no window) or a [`TranscriptView`] entity
//! ([`ViewSink`], what the dock draws).

use std::collections::{BTreeMap, HashMap, VecDeque};

use gpui_kit::{Context, SharedString};
use lace_widgets::agent::{
    ChunkRequest, Citation, Entry as LaceEntry, EntryId, EntryKind, Picture, Role, StatusKind, ToolOutput,
    ToolStatus, TranscriptError, TranscriptModel, TranscriptView,
};
use serde_json::Value as J;
use weave_contracts::agent_ui::{
    self, BlobGet, BlobHash, Content, Entry, EntryBody, HistoryPage, HistoryPageParams, TranscriptDelta,
    TranscriptEvent,
};

use crate::client::{AgentUi, AgentUiClient, ClientError};

/// What the binding writes to: Lace's model, or the view that owns one.
pub trait TranscriptSink {
    fn model(&self) -> &TranscriptModel;
    fn push(&mut self, kind: EntryKind, streaming: bool) -> EntryId;
    fn prepend(&mut self, kinds: Vec<EntryKind>) -> Vec<EntryId>;
    fn append_delta(&mut self, id: EntryId, delta: &str) -> Result<usize, TranscriptError>;
    fn finish(&mut self, id: EntryId) -> Result<(), TranscriptError>;
    /// Set when an entry happened, seconds since the Unix epoch.
    fn set_time(&mut self, id: EntryId, at: Option<i64>) -> Result<(), TranscriptError>;
    /// Set the pictures an entry shows.
    fn set_pictures(&mut self, id: EntryId, pictures: Vec<Picture>) -> Result<(), TranscriptError>;
    fn set_tool_output(
        &mut self,
        id: EntryId,
        output: ToolOutput,
        status: ToolStatus,
    ) -> Result<(), TranscriptError>;
    /// Fold or expand; expanding an offloaded output gives its first chunk.
    fn set_folded(&mut self, id: EntryId, folded: bool) -> Result<Option<ChunkRequest>, TranscriptError>;
    fn next_chunk(&mut self, id: EntryId) -> Result<Option<ChunkRequest>, TranscriptError>;
    fn supply_chunk(&mut self, id: EntryId, offset: u64, bytes: &[u8]) -> Result<bool, TranscriptError>;
    fn cancel_chunk(&mut self, id: EntryId) -> Result<(), TranscriptError>;
    fn release_chunks(&mut self, id: EntryId) -> Result<usize, TranscriptError>;
}

impl TranscriptSink for TranscriptModel {
    fn model(&self) -> &TranscriptModel {
        self
    }

    fn push(&mut self, kind: EntryKind, streaming: bool) -> EntryId {
        TranscriptModel::push(self, kind, streaming)
    }

    fn prepend(&mut self, kinds: Vec<EntryKind>) -> Vec<EntryId> {
        TranscriptModel::prepend(self, kinds)
    }

    fn append_delta(&mut self, id: EntryId, delta: &str) -> Result<usize, TranscriptError> {
        TranscriptModel::append_delta(self, id, delta)
    }

    fn finish(&mut self, id: EntryId) -> Result<(), TranscriptError> {
        TranscriptModel::finish(self, id)
    }

    fn set_time(&mut self, id: EntryId, at: Option<i64>) -> Result<(), TranscriptError> {
        TranscriptModel::set_time(self, id, at)
    }

    fn set_pictures(&mut self, id: EntryId, pictures: Vec<Picture>) -> Result<(), TranscriptError> {
        TranscriptModel::set_pictures(self, id, pictures)
    }

    fn set_tool_output(
        &mut self,
        id: EntryId,
        output: ToolOutput,
        status: ToolStatus,
    ) -> Result<(), TranscriptError> {
        TranscriptModel::set_tool_output(self, id, Some(output), status)
    }

    fn set_folded(&mut self, id: EntryId, folded: bool) -> Result<Option<ChunkRequest>, TranscriptError> {
        TranscriptModel::set_folded(self, id, folded)
    }

    fn next_chunk(&mut self, id: EntryId) -> Result<Option<ChunkRequest>, TranscriptError> {
        TranscriptModel::next_chunk(self, id)
    }

    fn supply_chunk(&mut self, id: EntryId, offset: u64, bytes: &[u8]) -> Result<bool, TranscriptError> {
        TranscriptModel::supply_chunk(self, id, offset, bytes)
    }

    fn cancel_chunk(&mut self, id: EntryId) -> Result<(), TranscriptError> {
        TranscriptModel::cancel_chunk(self, id)
    }

    fn release_chunks(&mut self, id: EntryId) -> Result<usize, TranscriptError> {
        TranscriptModel::release_chunks(self, id)
    }
}

/// [`TranscriptSink`] over a [`TranscriptView`] being updated.
pub struct ViewSink<'a, 'b> {
    pub view: &'a mut TranscriptView,
    pub cx: &'a mut Context<'b, TranscriptView>,
}

impl TranscriptSink for ViewSink<'_, '_> {
    fn model(&self) -> &TranscriptModel {
        self.view.model()
    }

    fn push(&mut self, kind: EntryKind, streaming: bool) -> EntryId {
        match kind {
            EntryKind::Message { role, text } => {
                let id = self.view.push_message(role, text, self.cx);
                if !streaming {
                    let _ = self.view.finish(id, self.cx);
                }
                id
            }
            EntryKind::ToolCall { name, args, output, status, .. } => {
                let id = self.view.push_tool_call(name, args, self.cx);
                match output {
                    Some(output) => {
                        let _ = self.view.set_tool_output(id, output, status, self.cx);
                    }
                    None => {
                        let _ = self.view.set_tool_status(id, status, self.cx);
                    }
                }
                id
            }
            EntryKind::Citations(citations) => self.view.push_citations(citations, self.cx),
            EntryKind::Status { kind, label } => self.view.push_status(kind, label, self.cx),
        }
    }

    fn prepend(&mut self, kinds: Vec<EntryKind>) -> Vec<EntryId> {
        self.view.prepend_history(kinds, self.cx)
    }

    fn append_delta(&mut self, id: EntryId, delta: &str) -> Result<usize, TranscriptError> {
        self.view.append_delta(id, delta, self.cx)
    }

    fn finish(&mut self, id: EntryId) -> Result<(), TranscriptError> {
        self.view.finish(id, self.cx)
    }

    fn set_time(&mut self, id: EntryId, at: Option<i64>) -> Result<(), TranscriptError> {
        self.view.set_time(id, at, self.cx)
    }

    fn set_pictures(&mut self, id: EntryId, pictures: Vec<Picture>) -> Result<(), TranscriptError> {
        self.view.set_pictures(id, pictures, self.cx)
    }

    fn set_tool_output(
        &mut self,
        id: EntryId,
        output: ToolOutput,
        status: ToolStatus,
    ) -> Result<(), TranscriptError> {
        self.view.set_tool_output(id, output, status, self.cx)
    }

    fn set_folded(&mut self, id: EntryId, folded: bool) -> Result<Option<ChunkRequest>, TranscriptError> {
        // The view emits `FetchChunk` for the host as well; the binding
        // answers it from the request the model gives back.
        let before = self.view.model().entry(id).cloned();
        self.view.set_folded(id, folded, self.cx)?;
        let pending = match self.view.model().entry(id).map(|e| &e.kind) {
            Some(EntryKind::ToolCall { output: Some(o), .. }) => o.pending().cloned(),
            _ => None,
        };
        let was_pending = match before.as_ref().map(|e| &e.kind) {
            Some(EntryKind::ToolCall { output: Some(o), .. }) => o.pending().cloned(),
            _ => None,
        };
        Ok(pending.filter(|p| Some(p) != was_pending.as_ref()))
    }

    fn next_chunk(&mut self, id: EntryId) -> Result<Option<ChunkRequest>, TranscriptError> {
        let Some(entry) = self.view.model().entry(id) else {
            return Err(TranscriptError::UnknownEntry(id));
        };
        let request = match &entry.kind {
            EntryKind::ToolCall { output: Some(o), .. } if o.is_offloaded() => {
                if o.pending().is_some() || o.is_complete() {
                    None
                } else if let Some(blob) = o.blob() {
                    let offset = o.loaded_bytes();
                    let len = o.size().saturating_sub(offset).min(agent_ui::MAX_BLOB_CHUNK);
                    (len > 0).then(|| ChunkRequest { entry: id, blob: blob.clone(), offset, len })
                } else {
                    None
                }
            }
            EntryKind::ToolCall { .. } => return Err(TranscriptError::NotOffloaded(id)),
            _ => return Err(TranscriptError::WrongKind(id)),
        };
        if request.is_some() {
            self.view.set_folded(id, false, self.cx)?;
        }
        Ok(request)
    }

    fn supply_chunk(&mut self, id: EntryId, offset: u64, bytes: &[u8]) -> Result<bool, TranscriptError> {
        self.view.supply_chunk(id, offset, bytes, self.cx)
    }

    fn cancel_chunk(&mut self, id: EntryId) -> Result<(), TranscriptError> {
        self.view.cancel_chunk(id, self.cx)
    }

    fn release_chunks(&mut self, id: EntryId) -> Result<usize, TranscriptError> {
        self.view.release_chunks(id, self.cx)
    }
}

/// Fetched blob chunks, by hash and offset, within a byte budget: least
/// recently used chunk goes first when a new one does not fit.
#[derive(Debug)]
pub struct BlobCache {
    chunks: HashMap<(BlobHash, u64), Vec<u8>>,
    order: VecDeque<(BlobHash, u64)>,
    bytes: usize,
    budget: usize,
    /// Chunks answered from the cache, and fetched over the RPC (a test asks).
    pub hits: usize,
    pub fetches: usize,
}

impl BlobCache {
    /// Eight 256 KiB chunks by default.
    pub const DEFAULT_BUDGET: usize = 8 * agent_ui::MAX_BLOB_CHUNK as usize;

    pub fn new(budget: usize) -> Self {
        BlobCache { chunks: HashMap::new(), order: VecDeque::new(), bytes: 0, budget, hits: 0, fetches: 0 }
    }

    pub fn get(&mut self, hash: &BlobHash, offset: u64) -> Option<&[u8]> {
        let key = (hash.clone(), offset);
        if !self.chunks.contains_key(&key) {
            return None;
        }
        self.order.retain(|k| k != &key);
        self.order.push_back(key.clone());
        self.chunks.get(&key).map(Vec::as_slice)
    }

    pub fn insert(&mut self, hash: BlobHash, offset: u64, bytes: Vec<u8>) {
        // Never drain cached entries for a chunk that cannot fit in the budget.
        if bytes.len() > self.budget {
            return;
        }
        let key = (hash, offset);
        if let Some(old) = self.chunks.remove(&key) {
            self.bytes -= old.len();
            self.order.retain(|k| k != &key);
        }
        while self.bytes + bytes.len() > self.budget {
            let Some(oldest) = self.order.pop_front() else { break };
            if let Some(old) = self.chunks.remove(&oldest) {
                self.bytes -= old.len();
            }
        }
        self.bytes += bytes.len();
        self.order.push_back(key.clone());
        self.chunks.insert(key, bytes);
    }

    /// Forget every chunk of *hash*; returns the bytes freed.
    pub fn forget(&mut self, hash: &BlobHash) -> usize {
        let keys: Vec<_> = self.chunks.keys().filter(|(h, _)| h == hash).cloned().collect();
        let mut freed = 0;
        for key in keys {
            if let Some(old) = self.chunks.remove(&key) {
                freed += old.len();
            }
            self.order.retain(|k| k != &key);
        }
        self.bytes -= freed;
        freed
    }

    /// Bytes held.
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

impl Default for BlobCache {
    fn default() -> Self {
        BlobCache::new(Self::DEFAULT_BUDGET)
    }
}

/// Where scrollback stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Scrollback {
    /// Nothing loaded yet.
    #[default]
    Unloaded,
    /// More is older than this cursor.
    More(String),
    /// The session's start is loaded.
    Start,
}

/// The `transcript` surface's state for one agent node.
#[derive(Debug, Default)]
pub struct TranscriptBinding {
    pub uid: String,
    pub session: Option<String>,
    scrollback: Scrollback,
    /// Wire entry id → Lace entry.
    by_wire: BTreeMap<String, EntryId>,
    /// Lace message row → the wire id of the message itself (not a tool
    /// result that shares its call's row, or a citation row beside it).
    message_wire: BTreeMap<EntryId, String>,
    /// Tool call id → its Lace entry, so a result folds under its call.
    calls: BTreeMap<String, EntryId>,
    /// The message live text appends to.
    open: Option<EntryId>,
    /// How many of the node's live `(port, value)` frames this binding has
    /// applied, for the current run.
    applied: usize,
    /// Run epoch last applied (from `LiveNode::run_epoch`).
    epoch: u64,
    first_frame: Option<(String, J)>,
    last_frame: Option<(String, J)>,
    pub cache: BlobCache,
    /// Deltas and events the binding could not apply (an update for an
    /// entry it never saw); the surface shows the count.
    pub skipped: usize,
}

fn role(role: agent_ui::Role) -> Role {
    match role {
        agent_ui::Role::User => Role::User,
        agent_ui::Role::Assistant => Role::Assistant,
        agent_ui::Role::System | agent_ui::Role::Tool => Role::System,
    }
}

/// When a wire entry was made, seconds since the Unix epoch.
fn made_at(entry: &Entry) -> Option<i64> {
    let at = entry.at.as_deref()?.parse::<jiff::Timestamp>().ok()?;
    Some(at.as_second())
}

/// A wire entry's pictures as Lace shows them, by the hash of their bytes.
fn pictures(entry: &Entry) -> Vec<Picture> {
    let picture = |p: &agent_ui::Picture| Picture {
        key: p.blob.as_str().to_string().into(),
        name: p.name.clone().into(),
        mime: p.mime.clone().into(),
        size: p.size,
        width: p.width,
        height: p.height,
    };
    entry.pictures.iter().map(picture).collect()
}

/// A message body as Lace shows it: the text, or the preview with a note of
/// what was left out (a message over 4 KiB is rare; tool results fold).
fn message_text(content: &Content) -> String {
    match content {
        Content::Inline { text, .. } => text.clone(),
        Content::Blob(blob) => format!(
            "{}\n\n… ({} in all; blob {})",
            blob.preview,
            lace_widgets::agent::format_bytes(blob.size),
            &blob.blob.as_str()[..12]
        ),
    }
}

/// A tool result's content as Lace's output: inline, or the preview of an
/// offloaded blob that loads in chunks when expanded.
pub fn tool_output(content: &Content) -> ToolOutput {
    match content {
        Content::Inline { text, .. } => ToolOutput::inline(text.clone()),
        Content::Blob(blob) => {
            ToolOutput::offloaded(&blob.preview, blob.size, blob.mime.clone(), blob.blob.as_str().to_string())
        }
    }
}

/// One wire entry, as the Lace entries it becomes (a message with citations
/// is two rows), and the tool call it answers if it is a result.
// Short-lived (one per wire entry, consumed at once): boxing the result's
// output would buy nothing.
#[allow(clippy::large_enum_variant)]
enum Mapped {
    Rows(Vec<EntryKind>),
    Result { call: String, tool: String, output: ToolOutput, status: ToolStatus },
}

struct Reconciled {
    wire: String,
    id: EntryId,
    at: Option<i64>,
    message: bool,
    set_time: bool,
}

fn same_text(a: &str, b: &str) -> bool {
    a.trim_end() == b.trim_end()
}

fn map_entry(entry: &Entry) -> Mapped {
    match &entry.body {
        EntryBody::Message { content, citations } => {
            let mut rows = vec![EntryKind::Message { role: role(entry.role), text: message_text(content) }];
            if !citations.is_empty() {
                rows.push(EntryKind::Citations(
                    citations.iter().map(|c| Citation::new(c.label.clone(), c.target.clone())).collect(),
                ));
            }
            Mapped::Rows(rows)
        }
        EntryBody::ToolCall { tool, args, .. } => Mapped::Rows(vec![EntryKind::ToolCall {
            name: SharedString::from(tool.clone()),
            args: args.shown().to_string(),
            output: None,
            folded: true,
            status: ToolStatus::Running,
        }]),
        EntryBody::ToolResult { call, tool, is_error, content } => Mapped::Result {
            call: call.clone(),
            tool: tool.clone(),
            output: tool_output(content),
            status: if *is_error { ToolStatus::Failed } else { ToolStatus::Ok },
        },
        EntryBody::Notice { text } => Mapped::Rows(vec![EntryKind::Status {
            kind: StatusKind::Info,
            label: SharedString::from(text.clone()),
        }]),
    }
}

fn call_id(entry: &Entry) -> Option<&str> {
    match &entry.body {
        EntryBody::ToolCall { call, .. } => Some(call),
        _ => None,
    }
}

impl TranscriptBinding {
    pub fn new(uid: impl Into<String>) -> Self {
        TranscriptBinding { uid: uid.into(), ..Default::default() }
    }

    pub fn scrollback(&self) -> &Scrollback {
        &self.scrollback
    }

    /// The live run epoch whose frames this binding has applied.
    pub fn stream_epoch(&self) -> u64 {
        self.epoch
    }

    /// The Lace entry a wire entry became.
    pub fn entry_for(&self, wire_id: &str) -> Option<EntryId> {
        self.by_wire.get(wire_id).copied()
    }

    /// The wire id of the message a Lace row shows, for reply/fork/rewind.
    pub fn wire_for_message(&self, id: EntryId) -> Option<&str> {
        self.message_wire.get(&id).map(String::as_str)
    }

    /// Forget the shown conversation before reading another one. The live
    /// stream position stays: frames already applied must not be applied to
    /// the new history a second time, and the next run keeps its own epoch.
    pub fn clear_history(&mut self) {
        self.session = None;
        self.scrollback = Scrollback::Unloaded;
        self.by_wire.clear();
        self.message_wire.clear();
        self.calls.clear();
        self.open = None;
    }

    /// Load the next older page above what is shown. Returns how many wire
    /// entries it brought; zero once the session's start is loaded.
    pub fn load_older<C: AgentUiClient>(
        &mut self,
        api: &AgentUi<C>,
        sink: &mut impl TranscriptSink,
    ) -> Result<usize, ClientError> {
        match self.fetch_older(api)? {
            Some(page) => Ok(self.apply_page(&page, sink)),
            None => Ok(0),
        }
    }

    /// The next older page parameters (`None` once the session's start is
    /// loaded), capped to [`agent_ui::MAX_PAGE_ENTRIES`].
    pub fn older_params(&self) -> Option<HistoryPageParams> {
        let before = match &self.scrollback {
            Scrollback::Start => return None,
            Scrollback::Unloaded => None,
            Scrollback::More(cursor) => Some(cursor.clone()),
        };
        Some(crate::client::cap_history_page(&HistoryPageParams {
            uid: self.uid.clone(),
            session: self.session.clone(),
            before,
            limit: None,
        }))
    }

    /// Check the cache for *request*, or return the bounded `blob.get` params
    /// to fetch it asynchronously.
    pub fn prepare_chunk(
        &mut self,
        namespace: &str,
        request: &ChunkRequest,
    ) -> Result<Result<Vec<u8>, BlobGet>, ClientError> {
        let hash = BlobHash::parse(&request.blob).map_err(|e| ClientError::Decode {
            method: agent_ui::Method::BlobGet.qualified(namespace),
            message: e.to_string(),
        })?;
        if let Some(bytes) = self.cache.get(&hash, request.offset).map(<[u8]>::to_vec) {
            self.cache.hits += 1;
            return Ok(Ok(bytes));
        }
        let wanted = BlobGet { hash, offset: request.offset, len: request.len };
        wanted.check().map_err(|limit| ClientError::Limit {
            method: agent_ui::Method::BlobGet.qualified(namespace),
            limit,
        })?;
        Ok(Err(wanted))
    }

    /// Record a freshly fetched chunk in the cache.
    pub fn record_chunk(&mut self, hash: BlobHash, offset: u64, bytes: Vec<u8>) {
        self.cache.fetches += 1;
        self.cache.insert(hash, offset, bytes);
    }

    /// The next older page, without showing it (`None` once the session's
    /// start is loaded). A view fetches with the `App` and then applies the
    /// page inside its own update ([`Self::apply_page`]).
    pub fn fetch_older<C: AgentUiClient>(
        &self,
        api: &AgentUi<C>,
    ) -> Result<Option<HistoryPage>, ClientError> {
        let before = match &self.scrollback {
            Scrollback::Start => return Ok(None),
            Scrollback::Unloaded => None,
            Scrollback::More(cursor) => Some(cursor.clone()),
        };
        api.history_page(&HistoryPageParams {
            uid: self.uid.clone(),
            session: self.session.clone(),
            before,
            limit: None,
        })
        .map(Some)
    }

    /// Show a page [`Self::fetch_older`] gave. Returns its entry count.
    pub fn apply_page(&mut self, page: &HistoryPage, sink: &mut impl TranscriptSink) -> usize {
        self.session = Some(page.session.clone());
        self.scrollback = match &page.before {
            Some(cursor) => Scrollback::More(cursor.clone()),
            None => Scrollback::Start,
        };
        self.prepend(&page.entries, sink);
        page.entries.len()
    }

    /// Whether a stored entry is the live row *row* shows. Tool calls and
    /// their results meet by call id; other entries meet by kind and text,
    /// ignoring trailing whitespace the live stream may not have flushed.
    fn entry_matches(&self, entry: &Entry, row: &LaceEntry) -> bool {
        match (&entry.body, &row.kind) {
            (EntryBody::Message { content, .. }, EntryKind::Message { role: shown_role, text }) => {
                *shown_role == role(entry.role) && same_text(text, &message_text(content))
            }
            (EntryBody::ToolCall { call, .. }, EntryKind::ToolCall { .. }) => {
                self.calls.get(call) == Some(&row.id)
            }
            (
                EntryBody::ToolResult { call, content, is_error, .. },
                EntryKind::ToolCall { output: Some(output), status, .. },
            ) => {
                self.calls.get(call) == Some(&row.id)
                    && same_text(output.preview(), content.shown())
                    && *status == if *is_error { ToolStatus::Failed } else { ToolStatus::Ok }
            }
            (EntryBody::Notice { text }, EntryKind::Status { label, .. }) => same_text(label, text),
            _ => false,
        }
    }

    /// Take final wire ids and times from the newest page after a run. True
    /// means every stored entry matched the suffix shown live, so the rows,
    /// their folded outputs and the scroll position can stay as they are.
    /// False asks the panel to clear and show the page instead.
    pub fn reconcile_finished(&mut self, page: &HistoryPage, sink: &mut impl TranscriptSink) -> bool {
        let mut matched = Vec::new();
        {
            let model = sink.model();
            let mut wire_at = page.entries.len();
            let mut row_at = model.len();
            if wire_at == 0 && row_at != 0 {
                return false;
            }
            while wire_at > 0 {
                while row_at > 0
                    && matches!(model.get(row_at - 1).map(|entry| &entry.kind), Some(EntryKind::Citations(_)))
                {
                    row_at -= 1;
                }
                wire_at -= 1;
                let entry = &page.entries[wire_at];
                let Some(row) = row_at.checked_sub(1).and_then(|ix| model.get(ix)) else {
                    return false;
                };
                if let EntryBody::ToolResult { call, .. } = &entry.body
                    && wire_at > 0
                    && let EntryBody::ToolCall { call: previous, .. } = &page.entries[wire_at - 1].body
                    && previous == call
                {
                    let call_entry = &page.entries[wire_at - 1];
                    if !self.entry_matches(entry, row) || !self.entry_matches(call_entry, row) {
                        return false;
                    }
                    matched.push(Reconciled {
                        wire: entry.id.clone(),
                        id: row.id,
                        at: None,
                        message: false,
                        set_time: false,
                    });
                    matched.push(Reconciled {
                        wire: call_entry.id.clone(),
                        id: row.id,
                        at: made_at(call_entry),
                        message: false,
                        set_time: true,
                    });
                    wire_at -= 1;
                    row_at -= 1;
                    continue;
                }
                if !self.entry_matches(entry, row) {
                    return false;
                }
                matched.push(Reconciled {
                    wire: entry.id.clone(),
                    id: row.id,
                    at: made_at(entry),
                    message: matches!(entry.body, EntryBody::Message { .. }),
                    set_time: true,
                });
                row_at -= 1;
            }
        }
        for found in matched {
            self.by_wire.insert(found.wire.clone(), found.id);
            if found.message {
                self.message_wire.insert(found.id, found.wire);
            }
            if found.set_time {
                let _ = sink.set_time(found.id, found.at);
            }
        }
        self.session = Some(page.session.clone());
        if matches!(self.scrollback, Scrollback::Unloaded) {
            self.scrollback = match &page.before {
                Some(cursor) => Scrollback::More(cursor.clone()),
                None => Scrollback::Start,
            };
        }
        true
    }

    /// Put *entries* (oldest first) above what is shown.
    fn prepend(&mut self, entries: &[Entry], sink: &mut impl TranscriptSink) {
        // Build the rows first: a result whose call is in this page folds
        // under it before the page is inserted.
        let mut rows: Vec<EntryKind> = Vec::new();
        let mut times: Vec<Option<i64>> = Vec::new();
        let mut wire_rows: Vec<(String, usize)> = Vec::new();
        let mut message_rows: Vec<(String, usize)> = Vec::new();
        let mut page_calls: BTreeMap<String, usize> = BTreeMap::new();
        let mut late_results: Vec<(EntryId, ToolOutput, ToolStatus)> = Vec::new();
        let mut late_pictures: Vec<(EntryId, Vec<Picture>)> = Vec::new();
        let mut shown: Vec<(usize, Vec<Picture>)> = Vec::new();
        for entry in entries {
            match map_entry(entry) {
                Mapped::Rows(kinds) => {
                    if let Some(call) = call_id(entry) {
                        page_calls.insert(call.to_string(), rows.len());
                    }
                    if matches!(entry.body, EntryBody::Message { .. }) {
                        message_rows.push((entry.id.clone(), rows.len()));
                    }
                    wire_rows.push((entry.id.clone(), rows.len()));
                    shown.push((rows.len(), pictures(entry)));
                    rows.extend(kinds);
                }
                Mapped::Result { call, tool, output, status } => {
                    if let Some(&ix) = page_calls.get(&call) {
                        if let EntryKind::ToolCall { output: o, status: s, .. } = &mut rows[ix] {
                            *o = Some(output);
                            *s = status;
                        }
                        shown.push((ix, pictures(entry)));
                        wire_rows.push((entry.id.clone(), ix));
                    } else if let Some(&id) = self.calls.get(&call) {
                        // Its call is already shown (a newer page cannot
                        // hold an older result's call, but a live run can).
                        late_results.push((id, output, status));
                        late_pictures.push((id, pictures(entry)));
                        self.by_wire.insert(entry.id.clone(), id);
                    } else {
                        // Its call is on an older page not loaded yet: show
                        // the result on its own row.
                        wire_rows.push((entry.id.clone(), rows.len()));
                        shown.push((rows.len(), pictures(entry)));
                        rows.push(EntryKind::ToolCall {
                            name: SharedString::from(tool),
                            args: String::new(),
                            output: Some(output),
                            folded: true,
                            status,
                        });
                    }
                }
            }
            // The rows it added are as old as it is.
            times.resize(rows.len(), made_at(entry));
        }
        let ids = sink.prepend(rows);
        for (id, at) in ids.iter().zip(times) {
            if at.is_some() {
                let _ = sink.set_time(*id, at);
            }
        }
        late_pictures.extend(shown.into_iter().map(|(ix, pictures)| (ids[ix], pictures)));
        for (id, pictures) in late_pictures {
            if !pictures.is_empty() {
                let _ = sink.set_pictures(id, pictures);
            }
        }
        for (wire, ix) in wire_rows {
            self.by_wire.insert(wire, ids[ix]);
        }
        for (wire, ix) in message_rows {
            self.message_wire.insert(ids[ix], wire);
        }
        for (call, ix) in page_calls {
            self.calls.entry(call).or_insert(ids[ix]);
        }
        for (id, output, status) in late_results {
            let _ = sink.set_tool_output(id, output, status);
        }
    }

    /// Append one wire entry at the end (live).
    fn push_entry(&mut self, entry: &Entry, sink: &mut impl TranscriptSink) {
        self.close(sink);
        let pictures = pictures(entry);
        match map_entry(entry) {
            Mapped::Rows(kinds) => {
                let streaming = pictures.is_empty()
                    && matches!(&entry.body, EntryBody::Message { content, .. } if content.shown().is_empty());
                let mut first = None;
                for kind in kinds {
                    let is_message = matches!(kind, EntryKind::Message { .. });
                    let id = sink.push(kind, streaming && is_message);
                    let _ = sink.set_time(id, made_at(entry));
                    first.get_or_insert(id);
                    if streaming && is_message {
                        self.open = Some(id);
                    }
                }
                if let Some(id) = first {
                    if !pictures.is_empty() {
                        let _ = sink.set_pictures(id, pictures);
                    }
                    self.by_wire.insert(entry.id.clone(), id);
                    if matches!(entry.body, EntryBody::Message { .. }) {
                        self.message_wire.insert(id, entry.id.clone());
                    }
                    if let Some(call) = call_id(entry) {
                        self.calls.insert(call.to_string(), id);
                    }
                }
            }
            Mapped::Result { call, tool, output, status } => {
                let id = match self.calls.get(&call) {
                    Some(&id) => id,
                    None => {
                        let id = sink.push(
                            EntryKind::ToolCall {
                                name: SharedString::from(tool),
                                args: String::new(),
                                output: None,
                                folded: true,
                                status: ToolStatus::Running,
                            },
                            false,
                        );
                        let _ = sink.set_time(id, made_at(entry));
                        self.calls.insert(call, id);
                        id
                    }
                };
                let _ = sink.set_tool_output(id, output, status);
                if !pictures.is_empty() {
                    let _ = sink.set_pictures(id, pictures);
                }
                self.by_wire.insert(entry.id.clone(), id);
            }
        }
    }

    /// Replace an entry by wire id (a tool result once stored as a blob).
    fn update_entry(&mut self, entry: &Entry, sink: &mut impl TranscriptSink) {
        let Some(id) = self.by_wire.get(&entry.id).copied().or_else(|| match &entry.body {
            EntryBody::ToolResult { call, .. } => self.calls.get(call).copied(),
            _ => None,
        }) else {
            // Never seen: show it as new rather than drop it.
            self.push_entry(entry, sink);
            return;
        };
        let pictures = pictures(entry);
        if !pictures.is_empty() {
            let _ = sink.set_pictures(id, pictures);
        }
        match &entry.body {
            EntryBody::ToolResult { content, is_error, .. } => {
                let status = if *is_error { ToolStatus::Failed } else { ToolStatus::Ok };
                if sink.set_tool_output(id, tool_output(content), status).is_err() {
                    self.skipped += 1;
                }
                self.by_wire.insert(entry.id.clone(), id);
            }
            EntryBody::Message { content, .. } => {
                // Lace's messages only grow: an update that extends the text
                // appends the rest; anything else cannot be shown in place.
                let shown = match sink.model().entry(id).map(|e| &e.kind) {
                    Some(EntryKind::Message { text, .. }) => text.clone(),
                    _ => {
                        self.skipped += 1;
                        return;
                    }
                };
                let wanted = message_text(content);
                match wanted.strip_prefix(shown.as_str()) {
                    Some(rest) if !rest.is_empty() => {
                        let _ = sink.append_delta(id, rest);
                    }
                    Some(_) => {}
                    None => self.skipped += 1,
                }
            }
            _ => self.skipped += 1,
        }
    }

    /// The open message is done.
    fn close(&mut self, sink: &mut impl TranscriptSink) {
        if let Some(id) = self.open.take() {
            let _ = sink.finish(id);
        }
    }

    /// Apply one `stream` value of the `transcript` port.
    pub fn apply_delta(&mut self, delta: &TranscriptDelta, sink: &mut impl TranscriptSink) {
        match delta {
            TranscriptDelta::Text(text) => {
                let id = match self.open {
                    Some(id) => id,
                    None => {
                        let id = sink
                            .push(EntryKind::Message { role: Role::Assistant, text: String::new() }, true);
                        // Text carries no time of its own: it is written now.
                        let _ = sink.set_time(id, Some(jiff::Timestamp::now().as_second()));
                        self.open = Some(id);
                        id
                    }
                };
                if sink.append_delta(id, text).is_err() {
                    self.skipped += 1;
                }
            }
            TranscriptDelta::Event(TranscriptEvent::Entry { entry }) => self.push_entry(entry, sink),
            TranscriptDelta::Event(TranscriptEvent::Update { entry }) => self.update_entry(entry, sink),
        }
    }

    /// Apply the node's live frames not yet applied: *streams* is the
    /// node's `(port, value)` list for its current run (`NodeView::streams`).
    /// Detects resets by length shrinkage or changed head/tail frame. Returns
    /// how many `transcript` values it applied.
    pub fn apply_streams(&mut self, streams: &[(String, J)], sink: &mut impl TranscriptSink) -> usize {
        let reset = streams.len() < self.applied
            || self.first_frame.as_ref().is_some_and(|first| streams.first().is_some_and(|cur| cur != first))
            || (streams.len() == self.applied
                && !streams.is_empty()
                && self.last_frame.as_ref() != streams.last());
        if reset {
            self.close(sink);
            self.applied = 0;
            self.first_frame = streams.first().cloned();
            self.last_frame = None;
        }
        if self.first_frame.is_none() {
            self.first_frame = streams.first().cloned();
        }
        let n = self.apply_slice(&streams[self.applied..], sink);
        self.applied = streams.len();
        self.last_frame = streams.last().cloned();
        n
    }

    /// Apply frames from a bounded [`crate::views::LiveNode`] window starting
    /// at offset `base` in run `epoch`.
    pub fn apply_stream_window(
        &mut self,
        epoch: u64,
        base: usize,
        streams: &[(String, J)],
        sink: &mut impl TranscriptSink,
    ) -> usize {
        let total = base + streams.len();
        if epoch != self.epoch || total < self.applied {
            self.close(sink);
            self.epoch = epoch;
            self.applied = 0;
            self.first_frame = None;
            self.last_frame = None;
        }
        let start = self.applied.saturating_sub(base).min(streams.len());
        let n = self.apply_slice(&streams[start..], sink);
        self.applied = total;
        n
    }

    fn apply_slice(&mut self, frames: &[(String, J)], sink: &mut impl TranscriptSink) -> usize {
        let mut n = 0;
        for (port, value) in frames {
            if port != agent_ui::TRANSCRIPT_PORT {
                continue;
            }
            match serde_json::from_value::<TranscriptDelta>(value.clone()) {
                Ok(delta) => {
                    self.apply_delta(&delta, sink);
                    n += 1;
                }
                Err(_) => self.skipped += 1,
            }
        }
        n
    }

    /// The run finished: the open message is complete. Text of the same run
    /// that is still on its way belongs to that message all the same.
    pub fn finish_run(&mut self, sink: &mut impl TranscriptSink) {
        if let Some(id) = self.open
            && sink.model().entry(id).is_some_and(|entry| entry.streaming)
        {
            let _ = sink.finish(id);
        }
    }

    /// Answer *request* from the cache, or with one `blob.get`. Returns
    /// whether the output is now complete.
    pub fn supply<C: AgentUiClient>(
        &mut self,
        api: &AgentUi<C>,
        request: &ChunkRequest,
        sink: &mut impl TranscriptSink,
    ) -> Result<bool, ClientError> {
        let bytes = match self.fetch_chunk(api, request) {
            Ok(bytes) => bytes,
            Err(e) => {
                let _ = sink.cancel_chunk(request.entry);
                return Err(e);
            }
        };
        sink.supply_chunk(request.entry, request.offset, &bytes).map_err(|e| ClientError::Decode {
            method: agent_ui::Method::BlobGet.qualified(api.namespace()),
            message: e.to_string(),
        })
    }

    /// The bytes *request* asks for: from the cache, or one `blob.get`
    /// (cached by hash and offset).
    pub fn fetch_chunk<C: AgentUiClient>(
        &mut self,
        api: &AgentUi<C>,
        request: &ChunkRequest,
    ) -> Result<Vec<u8>, ClientError> {
        let hash = BlobHash::parse(&request.blob).map_err(|e| ClientError::Decode {
            method: agent_ui::Method::BlobGet.qualified(api.namespace()),
            message: e.to_string(),
        })?;
        if let Some(bytes) = self.cache.get(&hash, request.offset).map(<[u8]>::to_vec) {
            self.cache.hits += 1;
            return Ok(bytes);
        }
        let wanted = BlobGet { hash: hash.clone(), offset: request.offset, len: request.len };
        let bytes = api.blob_get(&wanted)?;
        self.cache.fetches += 1;
        self.cache.insert(hash, request.offset, bytes.clone());
        Ok(bytes)
    }

    /// Expand a tool call and fetch its first chunk, if it is offloaded.
    pub fn expand<C: AgentUiClient>(
        &mut self,
        api: &AgentUi<C>,
        id: EntryId,
        sink: &mut impl TranscriptSink,
    ) -> Result<(), ClientError> {
        let request = sink
            .set_folded(id, false)
            .map_err(|e| ClientError::Decode { method: "transcript".into(), message: e.to_string() })?;
        if let Some(request) = request {
            self.supply(api, &request, sink)?;
        }
        Ok(())
    }

    /// Fetch the next chunk of an expanded output ("load more" as the user
    /// scrolls). Returns whether it is complete.
    pub fn load_more<C: AgentUiClient>(
        &mut self,
        api: &AgentUi<C>,
        id: EntryId,
        sink: &mut impl TranscriptSink,
    ) -> Result<bool, ClientError> {
        match sink.next_chunk(id) {
            Ok(Some(request)) => self.supply(api, &request, sink),
            Ok(None) => Ok(true),
            Err(e) => Err(ClientError::Decode { method: "transcript".into(), message: e.to_string() }),
        }
    }

    /// Drop the fetched bytes of every expanded output more than *distance*
    /// rows from *visible* (display indices), and their cached chunks.
    /// Returns the bytes freed.
    pub fn release_far(
        &mut self,
        visible: std::ops::Range<usize>,
        distance: usize,
        sink: &mut impl TranscriptSink,
    ) -> usize {
        let far: Vec<(EntryId, Option<BlobHash>)> = sink
            .model()
            .iter()
            .enumerate()
            .filter(|(ix, _)| *ix + distance < visible.start || *ix >= visible.end + distance)
            .filter_map(|(_, e)| match &e.kind {
                EntryKind::ToolCall { output: Some(o), .. } if o.is_offloaded() && o.loaded_bytes() > 0 => {
                    Some((e.id, o.blob().and_then(|b| BlobHash::parse(b).ok())))
                }
                _ => None,
            })
            .collect();
        let mut freed = 0;
        for (id, hash) in far {
            freed += sink.release_chunks(id).unwrap_or(0);
            if let Some(hash) = hash {
                self.cache.forget(&hash);
            }
        }
        freed
    }
}

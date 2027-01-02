// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! # `weave-agent-ui/1`: the native agent surfaces' wire types
//!
//! The contract text is `contracts/weave-agent-ui/1.0-draft/contract.md`,
//! and `methods.json` holds every method's parameter and result schema with
//! an example of each. These types are that contract in Rust, with nothing
//! but `serde` behind them, so both ends speak it from the same source:
//! Weave's `weave-agent-ui` crate (the native surfaces) and an agent plugin
//! (Silk's `silk-weave`, which maps its own `silk-wire` values onto them).
//! Weave never depends on a plugin's crates, and a plugin never depends on
//! Weave's UI.
//!
//! Every method lives in the declaring set's RPC namespace: the set that
//! claims `rpc = "silk"` serves `silk.history.page`, and [`Method::qualified`]
//! builds that name. A second agent plugin serves the same contract under its
//! own namespace.
//!
//! Large content never rides an RPC by default: a body over
//! [`INLINE_LIMIT`] bytes travels as a [`BlobRef`] (`{preview, size, mime,
//! blob}`, `blob` being the BLAKE3 hash of the bytes), and the full bytes come
//! back through `blob.get` in chunks of at most [`MAX_BLOB_CHUNK`] bytes.
//! [`HistoryPage::check`], [`BlobGet::check`] and [`BlobChunk::check`] hold
//! a page or a chunk to those bounds.
//!
//! Readers ignore fields they do not know: a minor revision only adds
//! optional fields, methods, surfaces and enum values a reader may meet as
//! unknown.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// The contract as a manifest's `[ui] contract` names it.
pub const CONTRACT: &str = "weave-agent-ui/1";
/// The contract's name in the revision table ([`crate::TABLE`]).
pub const CONTRACT_NAME: &str = "weave-agent-ui";
/// The contract major this module speaks.
pub const MAJOR: u32 = 1;

/// At most this many entries in one `history.page` result.
pub const MAX_PAGE_ENTRIES: usize = 50;
/// At most this many bytes of JSON in one `history.page` result.
pub const MAX_PAGE_BYTES: usize = 256 * 1024;
/// A message, tool call or tool result body over this many bytes is offloaded
/// as a [`BlobRef`] instead of travelling inline.
pub const INLINE_LIMIT: usize = 4 * 1024;
/// A [`BlobRef::preview`] holds at most this many bytes of text.
pub const PREVIEW_BYTES: usize = 4 * 1024;
/// At most this many bytes in one `blob.get` chunk.
pub const MAX_BLOB_CHUNK: u64 = 256 * 1024;
/// Bytes in one picture, at most (5 MiB).
pub const MAX_PICTURE_BYTES: u64 = 5 * 1024 * 1024;
/// The host coalesces a detached run's text deltas to at most this many
/// flushes per second per node (weave-node 1.4).
pub const MAX_DELTA_HZ: u32 = 30;
/// The `stream` port a transcript's live deltas ride on.
pub const TRANSCRIPT_PORT: &str = "transcript";
/// The `display` name a run's pending decisions ride on.
pub const DECISIONS_DISPLAY: &str = "decisions";
/// At most this many characters in a question's prompt.
pub const MAX_QUESTION_PROMPT: usize = 2000;
/// At most this many characters in a question's reason.
pub const MAX_QUESTION_REASON: usize = 1000;
/// At most this many choices a question offers.
pub const MAX_QUESTION_CHOICES: usize = 5;
/// At most this many characters in one choice.
pub const MAX_QUESTION_CHOICE: usize = 200;
/// At most this many characters in a typed answer.
pub const MAX_ANSWER_TEXT: usize = 4000;

macro_rules! kinds {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            $($(#[$vmeta])* $variant),+
        }

        impl $name {
            /// Every value, in contract order.
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            /// The wire name.
            pub fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $text),+
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = UnknownKind;

            fn from_str(text: &str) -> Result<Self, UnknownKind> {
                match text {
                    $($text => Ok($name::$variant),)+
                    _ => Err(UnknownKind { what: stringify!($name), text: text.to_string() }),
                }
            }
        }
    };
}

/// A name this revision does not define.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownKind {
    pub what: &'static str,
    pub text: String,
}

impl fmt::Display for UnknownKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{CONTRACT} defines no {} {:?}", self.what, self.text)
    }
}

impl std::error::Error for UnknownKind {}

kinds! {
    /// A surface a set may list in `[ui] surfaces`.
    Surface {
        /// Append-only, virtualized transcript with tool-call folding.
        Transcript = "transcript",
        /// Multi-line prompt input with submit modes and attachments.
        Composer = "composer",
        /// Pending approvals and questions: allow, deny, always, diff and
        /// dry-run preview, or a typed answer to a question.
        Decisions = "decisions",
        /// Active and queued runs, stop and escalate, access toggles.
        RunQueue = "run_queue",
        /// Compact live status inside a canvas node.
        AgentBody = "agent_body",
        /// Generic form controls declared in manifests.
        Controls = "controls",
    }
}

impl Surface {
    /// The methods this surface calls (empty for surfaces bound only to
    /// node state and form bindings).
    pub fn methods(self) -> &'static [Method] {
        match self {
            Surface::Transcript => {
                &[Method::HistoryPage, Method::BlobGet, Method::SessionTree, Method::SessionEdit]
            }
            Surface::Composer => &[
                Method::BlobPut,
                Method::PromptSubmit,
                Method::PromptCancel,
                Method::AgentOptions,
                Method::RunList,
                Method::RunAction,
            ],
            Surface::Decisions => &[Method::DecisionList, Method::DecisionResolve, Method::DecisionAnswer],
            Surface::RunQueue => &[Method::RunList, Method::RunAction, Method::GrantList, Method::GrantSet],
            Surface::AgentBody => &[Method::RunList, Method::RunAction],
            Surface::Controls => &[],
        }
    }
}

kinds! {
    /// A method, named without its namespace.
    Method {
        HistoryPage = "history.page",
        BlobGet = "blob.get",
        BlobPut = "blob.put",
        PromptSubmit = "prompt.submit",
        PromptCancel = "prompt.cancel",
        DecisionList = "decision.list",
        DecisionResolve = "decision.resolve",
        DecisionAnswer = "decision.answer",
        RunList = "run.list",
        RunAction = "run.action",
        GrantList = "grant.list",
        GrantSet = "grant.set",
        AgentOptions = "agent.options",
        SessionTree = "session.tree",
        SessionEdit = "session.edit",
    }
}

impl Method {
    /// The name in *namespace*: `silk.history.page`.
    pub fn qualified(self, namespace: &str) -> String {
        format!("{namespace}.{}", self.as_str())
    }

    /// The method *full* names in *namespace*, if it is one of this
    /// contract's.
    pub fn from_qualified(namespace: &str, full: &str) -> Option<Method> {
        full.strip_prefix(namespace)?.strip_prefix('.')?.parse().ok()
    }

    /// Whether the method only reads.
    pub fn read_only(self) -> bool {
        matches!(
            self,
            Method::HistoryPage
                | Method::BlobGet
                | Method::DecisionList
                | Method::RunList
                | Method::GrantList
                | Method::AgentOptions
                | Method::SessionTree
        )
    }
}

kinds! {
    /// An event the host relays to the bound surfaces.
    Event {
        /// A node's pending decisions changed ([`DecisionsEvent`]).
        Decisions = "decisions",
    }
}

impl Event {
    /// The notification's method in *namespace*: `silk.decisions`.
    pub fn qualified(self, namespace: &str) -> String {
        format!("{namespace}.{}", self.as_str())
    }
}

// ---------------------------------------------------------------- content

/// A BLAKE3 hash, as 64 lowercase hex digits.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BlobHash(String);

impl BlobHash {
    /// *text* as a hash, if it is 64 lowercase hex digits.
    pub fn parse(text: &str) -> Result<BlobHash, BadHash> {
        if text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            Ok(BlobHash(text.to_string()))
        } else {
            Err(BadHash(text.to_string()))
        }
    }

    /// The 32 bytes of a hash computed by the caller.
    pub fn from_bytes(bytes: [u8; 32]) -> BlobHash {
        BlobHash(bytes.iter().map(|b| format!("{b:02x}")).collect())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BlobHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for BlobHash {
    type Error = BadHash;

    fn try_from(text: String) -> Result<Self, BadHash> {
        BlobHash::parse(&text)
    }
}

impl From<BlobHash> for String {
    fn from(hash: BlobHash) -> String {
        hash.0
    }
}

/// Text that is not a BLAKE3 hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadHash(pub String);

impl fmt::Display for BadHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} is not a BLAKE3 hash (64 lowercase hex digits)", self.0)
    }
}

impl std::error::Error for BadHash {}

/// An offloaded body: its first [`PREVIEW_BYTES`] as text, and the hash to
/// fetch the rest with `blob.get`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobRef {
    /// The first bytes of the body as text, cut back to the last whole UTF-8
    /// character ([`preview`]).
    pub preview: String,
    /// The body's full size in bytes.
    pub size: u64,
    pub mime: String,
    /// The BLAKE3 hash of the body.
    pub blob: BlobHash,
}

/// A message, tool-call argument or tool-result body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Content {
    /// At most [`INLINE_LIMIT`] bytes, carried as they are.
    Inline {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
    },
    /// Over [`INLINE_LIMIT`] bytes: a preview and a hash.
    Blob(BlobRef),
}

impl Content {
    pub fn inline(text: impl Into<String>) -> Content {
        Content::Inline { text: text.into(), mime: None }
    }

    /// *text* as it should travel: inline when it is at most
    /// [`INLINE_LIMIT`] bytes, else offloaded under the hash *store* gives
    /// after storing the bytes.
    pub fn for_text(text: &str, mime: &str, store: impl FnOnce(&[u8]) -> BlobHash) -> Content {
        if text.len() <= INLINE_LIMIT {
            let mime = (mime != "text/plain").then(|| mime.to_string());
            Content::Inline { text: text.to_string(), mime }
        } else {
            Content::Blob(BlobRef {
                preview: preview(text).to_string(),
                size: text.len() as u64,
                mime: mime.to_string(),
                blob: store(text.as_bytes()),
            })
        }
    }

    /// The text to show folded: the whole text, or the preview.
    pub fn shown(&self) -> &str {
        match self {
            Content::Inline { text, .. } => text,
            Content::Blob(blob) => &blob.preview,
        }
    }

    /// The body's full size in bytes.
    pub fn size(&self) -> u64 {
        match self {
            Content::Inline { text, .. } => text.len() as u64,
            Content::Blob(blob) => blob.size,
        }
    }

    /// Whether the content keeps the inline and preview bounds.
    pub fn check(&self) -> Result<(), Limit> {
        match self {
            Content::Inline { text, .. } if text.len() > INLINE_LIMIT => {
                Err(Limit::InlineTooLarge { bytes: text.len() })
            }
            Content::Blob(blob) if blob.preview.len() > PREVIEW_BYTES => {
                Err(Limit::PreviewTooLarge { bytes: blob.preview.len() })
            }
            _ => Ok(()),
        }
    }
}

/// The first [`PREVIEW_BYTES`] of *text*, cut back to the last whole UTF-8
/// character.
pub fn preview(text: &str) -> &str {
    preview_bytes(text.as_bytes())
}

/// The longest valid UTF-8 prefix of the first [`PREVIEW_BYTES`] of *bytes*:
/// what a producer that fetched `blob.get {offset: 0, len: 4096}` shows.
pub fn preview_bytes(bytes: &[u8]) -> &str {
    let head = &bytes[..bytes.len().min(PREVIEW_BYTES)];
    match std::str::from_utf8(head) {
        Ok(text) => text,
        // The prefix up to the error is valid by construction.
        Err(e) => std::str::from_utf8(&head[..e.valid_up_to()]).unwrap_or_default(),
    }
}

/// A bound a page, chunk or body broke.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Limit {
    TooManyEntries { entries: usize },
    PageTooLarge { bytes: usize },
    InlineTooLarge { bytes: usize },
    PreviewTooLarge { bytes: usize },
    ChunkTooLarge { bytes: u64 },
    EmptyChunk,
    BadChunkData,
    PictureTooLarge { bytes: u64 },
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Limit::TooManyEntries { entries } => {
                write!(f, "a history page holds {entries} entries; at most {MAX_PAGE_ENTRIES}")
            }
            Limit::PageTooLarge { bytes } => {
                write!(f, "a history page is {bytes} bytes; at most {MAX_PAGE_BYTES}")
            }
            Limit::InlineTooLarge { bytes } => write!(
                f,
                "an inline body is {bytes} bytes; over {INLINE_LIMIT} it must be offloaded as a blob"
            ),
            Limit::PreviewTooLarge { bytes } => {
                write!(f, "a preview is {bytes} bytes; at most {PREVIEW_BYTES}")
            }
            Limit::ChunkTooLarge { bytes } => {
                write!(f, "a blob chunk is {bytes} bytes; at most {MAX_BLOB_CHUNK}")
            }
            Limit::EmptyChunk => f.write_str("a blob.get asks for zero bytes"),
            Limit::BadChunkData => f.write_str("a blob chunk's data is not base64 of its len bytes"),
            Limit::PictureTooLarge { bytes } => {
                write!(f, "a picture is {bytes} bytes; at most {MAX_PICTURE_BYTES}")
            }
        }
    }
}

impl std::error::Error for Limit {}

fn is_false(value: &bool) -> bool {
    !*value
}

// ---------------------------------------------------------------- transcript

/// Who an entry is from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
    System,
    Tool,
}

/// A source a message cites.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Citation {
    pub label: String,
    /// What the citation opens: a URL, `file://` path, or a plugin's own URI.
    pub target: String,
}

/// What a transcript entry holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EntryBody {
    /// Markdown text, with what it cites.
    Message {
        content: Content,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        citations: Vec<Citation>,
    },
    /// A tool call; folded under its result in the view.
    ToolCall { call: String, tool: String, args: Content },
    /// What a tool call returned.
    ToolResult {
        call: String,
        tool: String,
        #[serde(default, skip_serializing_if = "is_false")]
        is_error: bool,
        content: Content,
    },
    /// A one-line status note (run started, stopped, compacted).
    Notice { text: String },
}

impl EntryBody {
    /// The body's content, if it has one.
    pub fn content(&self) -> Option<&Content> {
        match self {
            EntryBody::Message { content, .. } | EntryBody::ToolResult { content, .. } => Some(content),
            EntryBody::ToolCall { args, .. } => Some(args),
            EntryBody::Notice { .. } => None,
        }
    }
}

/// A picture an entry shows. Its bytes are read with `blob.get`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    pub name: String,
    /// `image/png`, `image/jpeg`, `image/gif`, `image/webp` or `image/svg+xml`.
    pub mime: String,
    /// Its size in bytes.
    pub size: u64,
    /// Its own width and height in pixels, 0 when not known.
    pub width: u32,
    pub height: u32,
    pub blob: BlobHash,
}

/// One transcript entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Stable within its session.
    pub id: String,
    pub role: Role,
    /// When it was made, RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    pub body: EntryBody,
    /// The pictures shown with it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<Picture>,
}

/// `history.page` parameters: entries older than *before*, newest last.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryPageParams {
    /// The agent node.
    pub uid: String,
    /// The session (conversation id); the node's current session when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The cursor a previous page returned; the newest entries when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// At most this many entries (capped at [`MAX_PAGE_ENTRIES`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// `history.page` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryPage {
    /// The session the page is from.
    pub session: String,
    /// Oldest first.
    pub entries: Vec<Entry>,
    /// The cursor for the next older page; absent at the session's start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
}

impl HistoryPage {
    /// Whether the page keeps the entry, byte and inline bounds.
    pub fn check(&self) -> Result<(), Limit> {
        if self.entries.len() > MAX_PAGE_ENTRIES {
            return Err(Limit::TooManyEntries { entries: self.entries.len() });
        }
        for entry in &self.entries {
            if let Some(content) = entry.body.content() {
                content.check()?;
            }
        }
        let bytes = serde_json::to_vec(self).map(|v| v.len()).unwrap_or(usize::MAX);
        if bytes > MAX_PAGE_BYTES {
            return Err(Limit::PageTooLarge { bytes });
        }
        Ok(())
    }
}

/// `blob.get` parameters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobGet {
    pub hash: BlobHash,
    pub offset: u64,
    /// At most [`MAX_BLOB_CHUNK`].
    pub len: u64,
}

impl BlobGet {
    pub fn check(&self) -> Result<(), Limit> {
        match self.len {
            0 => Err(Limit::EmptyChunk),
            len if len > MAX_BLOB_CHUNK => Err(Limit::ChunkTooLarge { bytes: len }),
            _ => Ok(()),
        }
    }

    /// The requests that fetch `size` bytes from *offset* on, in order.
    pub fn chunks(hash: &BlobHash, offset: u64, size: u64) -> impl Iterator<Item = BlobGet> + '_ {
        (offset..size).step_by(MAX_BLOB_CHUNK as usize).map(move |at| BlobGet {
            hash: hash.clone(),
            offset: at,
            len: MAX_BLOB_CHUNK.min(size - at),
        })
    }
}

/// `blob.get` result: bytes `offset .. offset + len` of the blob, base64.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobChunk {
    pub hash: BlobHash,
    pub offset: u64,
    /// The bytes returned: fewer than asked at the blob's end.
    pub len: u64,
    /// The blob's full size.
    pub size: u64,
    /// The bytes, standard base64 with padding.
    pub data: String,
}

impl BlobChunk {
    /// The chunk for *bytes* read at *offset* of a blob of *size* bytes.
    pub fn new(hash: BlobHash, offset: u64, size: u64, bytes: &[u8]) -> BlobChunk {
        BlobChunk { hash, offset, len: bytes.len() as u64, size, data: base64::encode(bytes) }
    }

    /// The chunk's bytes.
    pub fn bytes(&self) -> Result<Vec<u8>, Limit> {
        let bytes = base64::decode(&self.data).ok_or(Limit::BadChunkData)?;
        if bytes.len() as u64 != self.len {
            return Err(Limit::BadChunkData);
        }
        Ok(bytes)
    }

    pub fn check(&self) -> Result<(), Limit> {
        if self.len > MAX_BLOB_CHUNK {
            return Err(Limit::ChunkTooLarge { bytes: self.len });
        }
        if !self.offset.checked_add(self.len).is_some_and(|end| end <= self.size) {
            return Err(Limit::BadChunkData);
        }
        self.bytes().map(|_| ())
    }

    /// Whether this chunk reaches the blob's end.
    pub fn last(&self) -> bool {
        self.offset.checked_add(self.len).is_none_or(|end| end >= self.size)
    }
}

/// `blob.put` parameters: one piece of an upload, in order from offset 0.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobPut {
    /// The upload its pieces belong to; the caller's choice.
    pub upload: String,
    pub mime: String,
    pub offset: u64,
    /// The whole upload's size, at most [`MAX_PICTURE_BYTES`].
    pub size: u64,
    /// The piece, standard base64 with padding, at most [`MAX_BLOB_CHUNK`] bytes.
    pub data: String,
}

impl BlobPut {
    /// The piece of *bytes* at *offset*.
    pub fn piece(upload: &str, mime: &str, bytes: &[u8], offset: u64) -> BlobPut {
        let from = (offset as usize).min(bytes.len());
        let to = bytes.len().min(from + MAX_BLOB_CHUNK as usize);
        BlobPut {
            upload: upload.to_string(),
            mime: mime.to_string(),
            offset,
            size: bytes.len() as u64,
            data: base64::encode(&bytes[from..to]),
        }
    }

    /// The piece's bytes, if it keeps the bounds.
    pub fn bytes(&self) -> Result<Vec<u8>, Limit> {
        if self.size > MAX_PICTURE_BYTES {
            return Err(Limit::PictureTooLarge { bytes: self.size });
        }
        let bytes = base64::decode(&self.data).ok_or(Limit::BadChunkData)?;
        match bytes.len() as u64 {
            0 => Err(Limit::EmptyChunk),
            len if len > MAX_BLOB_CHUNK => Err(Limit::ChunkTooLarge { bytes: len }),
            len if self.offset.checked_add(len).is_none_or(|end| end > self.size) => Err(Limit::BadChunkData),
            _ => Ok(bytes),
        }
    }
}

/// `blob.put` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobStored {
    /// The bytes held so far.
    pub received: u64,
    /// The blob's hash, once the last piece is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<BlobHash>,
}

/// A live transcript delta that is not plain text: the value of a detached
/// run's `stream` frame on [`TRANSCRIPT_PORT`] when it is an object. A string
/// value there is text appended to the newest entry, and those concatenate
/// byte for byte to what the run produced.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TranscriptEvent {
    /// A new entry; text deltas after it append to it.
    Entry { entry: Entry },
    /// An entry replaced by id (a tool result once stored as a blob).
    Update { entry: Entry },
}

/// A `stream` frame's value on [`TRANSCRIPT_PORT`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TranscriptDelta {
    Text(String),
    Event(TranscriptEvent),
}

// ---------------------------------------------------------------- composer

/// How a submitted prompt joins the node's run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubmitMode {
    /// Start a run, or queue behind the active one.
    #[default]
    Send,
    /// Queue behind the active run.
    Queue,
    /// Inject into the active run at its next turn.
    Steer,
    /// Stop the active run's turn and start with this.
    Interrupt,
}

/// A file or snippet attached to a prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub name: String,
    pub content: Content,
}

/// `prompt.submit` parameters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptSubmit {
    pub uid: String,
    pub text: String,
    #[serde(default)]
    pub mode: SubmitMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
}

/// `prompt.submit` result: the run it started, or the queue item it made.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Submitted {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued: Option<String>,
}

/// `prompt.cancel` parameters: stop the node's active run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptCancel {
    pub uid: String,
    /// Stop without waiting for the current turn (the escalation).
    #[serde(default, skip_serializing_if = "is_false")]
    pub force: bool,
}

/// The result of a method that only acknowledges: `{}`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ack {}

// ---------------------------------------------------------------- decisions

/// What a diff or dry run would do, shown before allowing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DecisionPreview {
    /// A unified diff of a file edit.
    Diff {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        diff: Content,
    },
    /// What a dry run reported.
    DryRun {
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<Content>,
    },
}

/// A question an agent asks a person, inside a [`DecisionRequest`].
///
/// A request carrying this is a question and never an approval: it is
/// answered with `decision.answer`, not `decision.resolve`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionQuestion {
    /// What the agent asks; never blank, at most
    /// [`MAX_QUESTION_PROMPT`] characters.
    pub prompt: String,
    /// Why it asks, at most [`MAX_QUESTION_REASON`] characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Suggested answers, at most [`MAX_QUESTION_CHOICES`] of
    /// [`MAX_QUESTION_CHOICE`] characters each.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<String>>,
}

/// A pending approval, or a question when [`DecisionQuestion`] is present.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionRequest {
    pub id: String,
    /// The node whose run waits on it.
    pub uid: String,
    /// The agent asking, as its label.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    pub tool: String,
    pub args: Content,
    /// Why the policy asks.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// The delegation chain, outermost agent first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chain: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<DecisionPreview>,
    /// Present when this request is a question for the person, not an
    /// approval. Answer it with `decision.answer`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<DecisionQuestion>,
}

impl DecisionRequest {
    /// Whether this request is a question rather than an approval.
    pub fn is_question(&self) -> bool {
        self.question.is_some()
    }
}

impl DecisionQuestion {
    /// Refuse a blank prompt, an over-long field or too many choices. The
    /// message is for the person/plugin that built it.
    pub fn check(&self) -> Result<(), String> {
        if self.prompt.trim().is_empty() {
            return Err("a question needs a prompt".into());
        }
        if self.prompt.chars().count() > MAX_QUESTION_PROMPT {
            return Err(format!("a question prompt is at most {MAX_QUESTION_PROMPT} characters"));
        }
        if let Some(reason) = &self.reason
            && reason.chars().count() > MAX_QUESTION_REASON
        {
            return Err(format!("a question reason is at most {MAX_QUESTION_REASON} characters"));
        }
        if let Some(choices) = &self.choices {
            if choices.len() > MAX_QUESTION_CHOICES {
                return Err(format!("a question has at most {MAX_QUESTION_CHOICES} choices"));
            }
            if choices.iter().any(|choice| choice.chars().count() > MAX_QUESTION_CHOICE) {
                return Err(format!("a choice is at most {MAX_QUESTION_CHOICE} characters"));
            }
        }
        Ok(())
    }
}

/// `decision.list` parameters.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionListParams {
    /// Only this node's; every node's when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
    /// The host's decisions surface can show a typed answer. Sending `true`
    /// tells a plugin that asks questions that this host can display one; it
    /// grants nothing else.
    #[serde(default, skip_serializing_if = "is_false")]
    pub typed_answers: bool,
}

/// `decision.list` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionList {
    pub decisions: Vec<DecisionRequest>,
}

/// The answer to a decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Allow this call once.
    Allow,
    /// Allow this tool for the rest of the run.
    AllowRun,
    /// Refuse the call.
    Deny,
    /// Allow it from now on (a standing grant).
    Always,
}

/// `decision.resolve` parameters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionResolve {
    pub id: String,
    pub verdict: Verdict,
    /// Said back to the agent with a denial.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The answer to a question in [`DecisionRequest::question`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DecisionAnswer {
    /// Text the person wrote or picked; never blank and at most
    /// [`MAX_ANSWER_TEXT`] characters.
    Text { text: String },
    /// The person declined to answer.
    Declined,
}

impl DecisionAnswer {
    /// Refuse blank text and text over [`MAX_ANSWER_TEXT`]; it is never cut.
    pub fn check(&self) -> Result<(), String> {
        match self {
            DecisionAnswer::Text { text } => {
                if text.trim().is_empty() {
                    return Err("an empty or blank answer is not an answer".into());
                }
                if text.chars().count() > MAX_ANSWER_TEXT {
                    return Err(format!("an answer is at most {MAX_ANSWER_TEXT} characters"));
                }
                Ok(())
            }
            DecisionAnswer::Declined => Ok(()),
        }
    }
}

/// `decision.answer` parameters: answer the question with `id`. An approval
/// is refused here, as a question is refused by `decision.resolve`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionAnswerParams {
    pub id: String,
    pub answer: DecisionAnswer,
}

/// The `decisions` event: a node's pending decisions, in full. The value of
/// a detached run's `display` frame named [`DECISIONS_DISPLAY`], relayed as
/// the notification `<namespace>.decisions`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionsEvent {
    pub uid: String,
    pub pending: Vec<DecisionRequest>,
}

// ---------------------------------------------------------------- run queue

/// How a queued item joins the run when its turn comes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueMode {
    #[default]
    Queue,
    Steer,
    Interrupt,
}

/// A prompt waiting in a node's queue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueItem {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub mode: QueueMode,
}

/// A sub-agent's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerState {
    Running,
    Idle,
    Stopped,
}

/// A sub-agent of a node's run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerItem {
    pub id: String,
    pub label: String,
    pub state: WorkerState,
}

/// How a run ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunOutcome {
    Completed,
    Stopped,
    Failed {
        message: String,
    },
    /// It used its whole round budget, and may be continued.
    RoundsExhausted {
        rounds: u32,
    },
}

/// A node's run state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    #[default]
    Idle,
    Running,
    /// Waiting on a decision.
    Waiting,
    Stopping,
}

/// `run.list` parameters.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunListParams {
    /// Only this node; every agent node of the set when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
}

/// How much of the model's context a conversation fills.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextUse {
    /// Tokens in the conversation as the model last read it.
    pub used: u64,
    /// Tokens the model takes at most; absent when nobody said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

/// One value of an [`AgentOption`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentChoice {
    pub value: String,
    /// What a person reads.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Something a person picks for an agent from a list: its model, how long it
/// thinks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOption {
    /// What [`RunAction::SetOption`] names: `model`, `effort`.
    pub id: String,
    pub label: String,
    /// The value in force; empty when the agent has not said.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub value: String,
    pub choices: Vec<AgentChoice>,
}

/// What a node's conversation can do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Abilities {
    /// `session.edit` takes `fork`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub fork: bool,
    /// `session.edit` takes `rewind`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub rewind: bool,
    /// The agent cannot cut its own session: after a fork or a rewind it
    /// starts a new one and gets the kept conversation as text.
    #[serde(default, skip_serializing_if = "is_false")]
    pub as_text: bool,
}

impl Abilities {
    fn none(&self) -> bool {
        *self == Abilities::default()
    }
}

/// One agent node's run, queue and workers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRow {
    pub uid: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    pub state: RunState,
    /// The active run's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queue: Vec<QueueItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workers: Vec<WorkerItem>,
    /// How the last run ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<RunOutcome>,
    /// How full the current conversation is; absent until the agent said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUse>,
    /// The model in use, as a person reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// What a person can pick for this agent, as far as it is known without
    /// asking the agent (`agent.options` asks it).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<AgentOption>,
    #[serde(default, skip_serializing_if = "Abilities::none")]
    pub abilities: Abilities,
}

/// `run.list` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunList {
    pub runs: Vec<RunRow>,
}

/// What to do to a sub-agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WorkerOp {
    Steer { text: String },
    Stop,
}

/// A run command: the run queue's and the agent body's buttons.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum RunAction {
    Send {
        text: String,
    },
    Queue {
        text: String,
    },
    Steer {
        text: String,
    },
    Interrupt {
        text: String,
    },
    /// Stop after the current turn.
    SoftStop,
    /// Stop now (the escalation of a soft stop).
    ForceStop,
    /// Clear the queue.
    Clear,
    /// Continue a run that used its round budget.
    Continue,
    SetMode {
        item: String,
        mode: QueueMode,
    },
    Remove {
        item: String,
    },
    Worker {
        worker: String,
        op: WorkerOp,
    },
    /// Pick *value* for [`AgentOption`] *option*, from the next turn on. An
    /// empty value goes back to what the node's own settings say.
    SetOption {
        option: String,
        value: String,
    },
}

/// `run.action` parameters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunActionParams {
    pub uid: String,
    pub action: RunAction,
}

// -------------------------------------------------------------- sessions

/// `agent.options` parameters.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOptionsParams {
    pub uid: String,
    /// The node's kind, for a node that has not run yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The node's choices by control name, for a node that has not run yet.
    /// A plugin never starts a program one of these names.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, String>,
}

/// `agent.options` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOptions {
    pub options: Vec<AgentOption>,
}

/// `session.tree` parameters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTreeParams {
    pub uid: String,
}

/// One conversation of a node: the first one, or a fork.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch {
    /// The session id `history.page` takes.
    pub id: String,
    /// What a person reads: how the branch's own part begins.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// The branch this one was forked from; absent for the first one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// The last entry this branch has in common with the current one; absent
    /// on the current branch, and when they have none in common.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<String>,
    /// When it last changed (RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

/// `session.tree` result: every conversation of a node, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTree {
    /// The branch the node's next prompt continues.
    pub current: String,
    pub branches: Vec<Branch>,
}

/// A change to a node's conversations. An `entry` names where to cut: a
/// user's entry cuts just before it, any other entry after the turn it
/// belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SessionOp {
    /// Begin a new branch with what comes before the cut, and go to it.
    Fork { entry: String },
    /// Drop what comes after the cut from the current branch.
    Rewind { entry: String },
    /// Go to another branch.
    Switch { session: String },
    /// Delete a branch that is not the current one.
    Remove { session: String },
}

/// `session.edit` parameters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionEdit {
    pub uid: String,
    pub edit: SessionOp,
}

/// `session.edit` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionEdited {
    pub tree: SessionTree,
    /// The text of the user's entry a fork or a rewind cut before, for the
    /// composer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
}

// ---------------------------------------------------------------- grants

/// What a grant row stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantKind {
    /// A standing permission (an `always` verdict, or one set by hand).
    Grant,
    /// A pinned artifact on the whitelist (a build, a tool by hash).
    Pin,
    /// A tool an agent may use.
    Tool,
}

/// One access or whitelist toggle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantRow {
    pub id: String,
    pub kind: GrantKind,
    /// What is granted: a tool name, a path, a host.
    pub subject: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scope: String,
    /// The group the view files it under (a toolbox, an MCP server).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// The node it is limited to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granted_by: Option<String>,
    /// RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<String>,
    /// The policy floor it needs (`read`, `write`, `exec`, `net`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floor: Option<String>,
    pub enabled: bool,
}

/// `grant.list` parameters.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantListParams {
    /// Rows for this node (its tools, and grants limited to it) plus the
    /// set-wide ones; set-wide only when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
}

/// `grant.list` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantList {
    pub grants: Vec<GrantRow>,
}

/// `grant.set` parameters: turn a row on or off. Turning a grant or pin off
/// revokes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantSet {
    pub id: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
}

// ---------------------------------------------------------------- errors

/// The JSON-RPC error codes this contract's methods answer with (in the
/// weave-control server-error range, past its own codes).
pub mod codes {
    /// No such node, session, run, decision, grant or queue item.
    pub const NOT_FOUND: i64 = -32020;
    /// A blob this plugin does not hold.
    pub const UNKNOWN_BLOB: i64 = -32021;
    /// A request over a bound (a `blob.get` over 256 KiB, a limit over 50).
    pub const LIMIT: i64 = -32022;
    /// The plugin refused (a decision already resolved, a run not running).
    pub const REFUSED: i64 = -32023;
}

// ---------------------------------------------------------------- base64

mod base64 {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub fn encode(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let n = (u32::from(chunk[0]) << 16)
                | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
                | u32::from(*chunk.get(2).unwrap_or(&0));
            for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
                if i <= chunk.len() {
                    out.push(ALPHABET[((n >> shift) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    pub fn decode(text: &str) -> Option<Vec<u8>> {
        let text = text.as_bytes();
        if !text.len().is_multiple_of(4) {
            return None;
        }
        let value = |c: u8| ALPHABET.iter().position(|&a| a == c).map(|p| p as u32);
        let mut out = Vec::with_capacity(text.len() / 4 * 3);
        let quads = text.len() / 4;
        for (q, quad) in text.chunks(4).enumerate() {
            let pad = quad.iter().rev().take_while(|&&c| c == b'=').count();
            if pad > 2 || (pad > 0 && q + 1 != quads) {
                return None;
            }
            let mut n = 0u32;
            for &c in &quad[..4 - pad] {
                n = (n << 6) | value(c)?;
            }
            n <<= 6 * pad as u32;
            let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
            out.extend_from_slice(&bytes[..3 - pad]);
        }
        Some(out)
    }
}

/// The revision of this contract the table holds.
pub fn revision() -> &'static crate::Revision {
    crate::revisions(CONTRACT_NAME)
        .find(|r| r.major == MAJOR)
        .expect("the revision table holds weave-agent-ui 1")
}

/// Bind *contract*, as a manifest's `[ui] contract` names it
/// (`"weave-agent-ui/1"`), against *policy* (draft revisions require
/// `policy.drafts`, refused with `WL402` via [`crate::bind_str`]).
pub fn bind_contract(
    contract: &str,
    policy: crate::Policy,
) -> Result<&'static crate::Revision, crate::Refused> {
    let major: u32 = contract
        .strip_prefix(CONTRACT_NAME)
        .and_then(|rest| rest.strip_prefix('/'))
        .and_then(|major| major.parse().ok())
        .ok_or_else(|| {
            crate::Refused::new(
                "WL329",
                format!("UI contract {contract:?} is unsupported; this Weave binds {CONTRACT}"),
            )
        })?;
    let mut last_draft = None;
    for rev in crate::revisions(CONTRACT_NAME).filter(|r| r.major == major) {
        match crate::bind_str(&rev.name(), policy) {
            Ok(bound) => return Ok(bound.revision),
            Err(refused) if refused.rule == "WL402" => last_draft = Some(refused),
            Err(_) => {}
        }
    }
    Err(last_draft.unwrap_or_else(|| {
        crate::Refused::new(
            "WL329",
            format!("UI contract {contract:?} is unsupported; this Weave binds {CONTRACT}"),
        )
    }))
}

/// Whether *contract*, as a manifest's `[ui] contract` names it
/// (`"weave-agent-ui/1"`), binds under *policy*.
pub fn known_contract_with(contract: &str, policy: crate::Policy) -> bool {
    bind_contract(contract, policy).is_ok()
}

/// Whether *contract*, as a manifest's `[ui] contract` names it
/// (`"weave-agent-ui/1"`), binds under [`crate::Policy::default`] (stable
/// revisions only; drafts require [`known_contract_with`] with `drafts: true`).
pub fn known_contract(contract: &str) -> bool {
    known_contract_with(contract, crate::Policy::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips() {
        for len in 0..40usize {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            let text = base64::encode(&bytes);
            assert_eq!(base64::decode(&text).unwrap(), bytes, "{len}");
        }
        assert_eq!(base64::encode(b"Man"), "TWFu");
        assert_eq!(base64::encode(b"Ma"), "TWE=");
        assert_eq!(base64::encode(b"M"), "TQ==");
        assert!(base64::decode("TQ=").is_none());
        assert!(base64::decode("T===").is_none());
        assert!(base64::decode("TQ==TWFu").is_none());
        assert!(base64::decode("T!==").is_none());
    }

    #[test]
    fn blob_chunk_bounds_and_overflow() {
        let hash = BlobHash::from_bytes([0xab; 32]);
        let ok = BlobChunk::new(hash.clone(), 4, 10, b"hello");
        assert!(ok.check().is_ok());
        assert!(!ok.last());

        let exact_end = BlobChunk::new(hash.clone(), 5, 10, b"hello");
        assert!(exact_end.check().is_ok());
        assert!(exact_end.last());

        let past_end = BlobChunk::new(hash.clone(), 6, 10, b"hello");
        assert_eq!(past_end.check(), Err(Limit::BadChunkData));

        let overflow = BlobChunk::new(hash, u64::MAX - 2, u64::MAX, b"hello");
        assert_eq!(overflow.check(), Err(Limit::BadChunkData));
        assert!(overflow.last());
    }
}

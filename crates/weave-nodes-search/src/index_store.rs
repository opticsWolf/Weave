// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Persistent and in-memory tantivy index management for `DocumentSearch`.
//!
//! Disk indexes live under `<home>/.weave/search-index/<sha256>/`, where
//! `<home>` comes from `HOME` or `USERPROFILE` (matching `weave-provider`).
//! A sibling lock file `<home>/.weave/search-index/<sha256>.lock` lives
//! **outside** the index directory so deleting, rebuilding, or evicting an
//! index directory never races with a live process holding the lock.
//!
//! Each directory holds:
//! - `tantivy/` — the tantivy `MmapDirectory` index
//! - `meta.json` — format version and file entry manifest (`size`, `mtime_ns`, `status`)
//! - `last_used` — Unix epoch millis, touched gently for LRU eviction
//!
//! Never touches or deletes a lock file held by a live process: OS advisory
//! locks (`std::fs::File::try_lock` on `<sha256>.lock` and tantivy's
//! `.tantivy-writer.lock`) release automatically if a process exits.

use std::cmp::Ordering as CmpOrdering;
use std::collections::{BTreeMap, BinaryHeap, HashSet};
use std::fs::{self, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tantivy::collector::{Collector, SegmentCollector};
use tantivy::directory::MmapDirectory;
use tantivy::indexer::IndexWriter;
use tantivy::query::Query;
use tantivy::schema::{
    FAST, Field, IndexRecordOption, STORED, STRING, Schema, TextFieldIndexing, TextOptions, Value as TValue,
};
use tantivy::{
    DocId, Index, ReloadPolicy, Score, SegmentOrdinal, SegmentReader, TantivyDocument, TantivyError, Term,
};
use weave_core::budget;
use weave_core::node::KernelError;

use crate::chunker::Passage;
use crate::tokenizer::{StemLanguage, TokenMode, build_analyzer};

/// On-disk index format version. Bump when the schema, tokenizer, chunking
/// contract, or manifest format changes so old indexes rebuild cleanly.
pub const INDEX_FORMAT_VERSION: u32 = 2;

/// Total size limit across all saved search indexes under
/// `<home>/.weave/search-index/` (512 MiB). Oldest unused indexes are removed
/// first when this limit is exceeded.
pub const MAX_TOTAL_INDEX_BYTES: u64 = 512 * 1024 * 1024;

/// How long to wait for another process/window holding the tantivy writer lock
/// before falling back to searching the existing committed index (or failing
/// if none exists yet).
pub const LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(2);

/// Sleep step while retrying a contended writer lock.
const LOCK_RETRY_STEP: Duration = Duration::from_millis(50);

/// Do not evict sibling indexes touched within this window.
const EVICT_GRACE_MS: u64 = 60_000;

/// Minimum age before rewriting `last_used` on a search-only hit.
const TOUCH_INTERVAL_MS: u64 = 60_000;

/// Threshold above which disk indexing uses multiple writer threads.
const MULTI_THREAD_FILE_THRESHOLD: usize = 64;

/// Maximum tantivy writer threads reserved from `weave_core::budget`.
const MAX_WRITER_THREADS: usize = 4;

/// Per-thread memory arena for tantivy's writer (must be >= `MEMORY_BUDGET_NUM_BYTES_MIN`).
const WRITER_BYTES_PER_THREAD: usize = 16 * 1024 * 1024;

const TANTIVY_DIR: &str = "tantivy";
const META_FILE: &str = "meta.json";
const LAST_USED_FILE: &str = "last_used";

/// Schema field handles shared by disk and in-memory indexes.
#[derive(Clone, Copy, Debug)]
pub struct Fields {
    pub title: Field,
    pub body: Field,
    pub path: Field,
    pub path_key: Field,
    pub line: Field,
}

/// One scored passage returned by a search.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchHit {
    pub score: f64,
    pub title: String,
    pub path: String,
    pub line: u64,
    pub passage: String,
}

/// Outcome recorded in `meta.json` for a file so unchanged skipped files
/// (`Binary` and `TooLarge`) are not re-read on every search. Unreadable files
/// are never cached and are retried on each search.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Indexed,
    Binary,
    TooLarge,
}

fn default_file_status() -> FileStatus {
    FileStatus::Indexed
}

/// File modification stamp and outcome used for incremental index updates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub size: u64,
    pub mtime_ns: i128,
    #[serde(default = "default_file_status")]
    pub status: FileStatus,
}

/// Persisted metadata alongside each disk index.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IndexMeta {
    pub format_version: u32,
    pub files: BTreeMap<String, FileEntry>,
}

/// Parameters that define the identity of a saved disk index.
#[derive(Clone, Debug)]
pub struct IndexKeyParts<'a> {
    pub roots: &'a [String],
    pub include_raw: &'a str,
    pub exclude_raw: &'a str,
    pub subfolders: bool,
    pub respect_gitignore: bool,
    pub language: StemLanguage,
    pub max_file_size_bytes: Option<u64>,
}

/// Reason an index was rebuilt before updating.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebuildReason {
    None,
    Requested,
    FormatChanged,
    Damaged,
}

/// Resolves Weave's search index root directory under `HOME` or `USERPROFILE`.
pub fn index_root() -> Result<PathBuf, KernelError> {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .ok_or_else(|| {
            KernelError::new("Could not determine Weave's data folder (neither HOME nor USERPROFILE is set).")
        })?;
    Ok(index_root_under(Path::new(&home)))
}

/// Returns `<home>/.weave/search-index`.
pub fn index_root_under(home: &Path) -> PathBuf {
    home.join(".weave").join("search-index")
}

/// Computes the deterministic SHA-256 directory key for a combination of
/// folders/files and content-affecting settings.
pub fn compute_index_key(parts: &IndexKeyParts<'_>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(INDEX_FORMAT_VERSION.to_le_bytes());
    let mut roots = parts.roots.to_vec();
    roots.sort();
    roots.dedup();
    hasher.update((roots.len() as u64).to_le_bytes());
    for r in &roots {
        hasher.update((r.len() as u64).to_le_bytes());
        hasher.update(r.as_bytes());
    }
    for s in [parts.include_raw.trim(), parts.exclude_raw.trim()] {
        hasher.update((s.len() as u64).to_le_bytes());
        hasher.update(s.as_bytes());
    }
    hasher.update([u8::from(parts.subfolders), u8::from(parts.respect_gitignore)]);
    let lang = parts.language.as_str();
    hasher.update((lang.len() as u64).to_le_bytes());
    hasher.update(lang.as_bytes());
    match parts.max_file_size_bytes {
        Some(n) => {
            hasher.update([1u8]);
            hasher.update(n.to_le_bytes());
        }
        None => hasher.update([0u8]),
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Builds the tantivy schema and registers the language analyzer on `index`.
pub fn build_schema(lang: StemLanguage) -> (Schema, Fields) {
    let mut sb = Schema::builder();
    let analyzer_name = lang.analyzer_name();
    let text_opts = TextOptions::default()
        .set_indexing_options(
            TextFieldIndexing::default()
                .set_tokenizer(&analyzer_name)
                .set_index_option(IndexRecordOption::WithFreqsAndPositions),
        )
        .set_stored();
    let title = sb.add_text_field("title", text_opts.clone());
    let body = sb.add_text_field("body", text_opts);
    let path = sb.add_text_field("path", STRING | STORED | FAST);
    let path_key = sb.add_text_field("path_key", STRING);
    let line = sb.add_u64_field("line", STORED | FAST);
    let schema = sb.build();
    (schema, Fields { title, body, path, path_key, line })
}

pub fn register_analyzer(index: &Index, lang: StemLanguage) {
    let analyzer = build_analyzer(lang, TokenMode::Index);
    index.tokenizers().register(&lang.analyzer_name(), analyzer);
}

fn fields_from_schema(schema: &Schema) -> Option<Fields> {
    Some(Fields {
        title: schema.get_field("title").ok()?,
        body: schema.get_field("body").ok()?,
        path: schema.get_field("path").ok()?,
        path_key: schema.get_field("path_key").ok()?,
        line: schema.get_field("line").ok()?,
    })
}

/// Exclusive OS advisory lock on `<root>/<key>.lock` (outside `<root>/<key>/`).
/// Released automatically when dropped or if the holding process exits.
pub struct DirLock {
    _file: fs::File,
}

fn lock_file_path(root: &Path, key: &str) -> PathBuf {
    root.join(format!("{key}.lock"))
}

/// Attempts once to take the exclusive lock for index `key` without blocking.
/// Returns `Ok(None)` if another window or process already holds it.
pub fn try_lock_dir(root: &Path, key: &str) -> Result<Option<DirLock>, KernelError> {
    fs::create_dir_all(root)
        .map_err(|e| KernelError::new(format!("Could not create search index folder: {e}")))?;
    let path = lock_file_path(root, key);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| KernelError::new(format!("Could not open search index lock: {e}")))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(DirLock { _file: file })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(KernelError::new(format!("Could not lock search index: {e}"))),
    }
}

/// Acquires the exclusive lock for index `key`, retrying until
/// [`LOCK_WAIT_TIMEOUT`] while checking `cancel`. Never removes the lock file.
pub fn acquire_dir_lock(
    root: &Path,
    key: &str,
    cancel: &Arc<AtomicBool>,
) -> Result<DirLock, WriterLockError> {
    let deadline = Instant::now() + LOCK_WAIT_TIMEOUT;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(WriterLockError::Cancelled);
        }
        match try_lock_dir(root, key) {
            Ok(Some(lock)) => return Ok(lock),
            Ok(None) => {
                if Instant::now() >= deadline {
                    return Err(WriterLockError::Busy);
                }
                std::thread::sleep(LOCK_RETRY_STEP);
            }
            Err(e) => return Err(WriterLockError::Other(e.to_string())),
        }
    }
}

pub fn file_stamp(path: &Path, display: &str) -> Result<FileEntry, String> {
    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(0);
    Ok(FileEntry { path: display.to_string(), size: meta.len(), mtime_ns, status: FileStatus::Indexed })
}

fn now_epoch_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn touch_last_used(dir: &Path, force: bool) -> std::io::Result<()> {
    let path = dir.join(LAST_USED_FILE);
    let now = now_epoch_ms();
    if !force
        && let Ok(text) = fs::read_to_string(&path)
        && let Ok(prev) = text.trim().parse::<u64>()
        && now.saturating_sub(prev) < TOUCH_INTERVAL_MS
    {
        return Ok(());
    }
    let tmp = dir.join(format!("last_used.{}.tmp", std::process::id()));
    fs::write(&tmp, now.to_string())?;
    if let Err(err) = fs::rename(&tmp, &path) {
        // Best-effort cleanup of our temp file before returning the rename error.
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn read_last_used(dir: &Path) -> u64 {
    if let Ok(text) = fs::read_to_string(dir.join(LAST_USED_FILE))
        && let Ok(ms) = text.trim().parse::<u64>()
    {
        return ms;
    }
    fs::metadata(dir)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn read_meta(dir: &Path) -> Option<IndexMeta> {
    let text = fs::read_to_string(dir.join(META_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_meta_atomic(dir: &Path, meta: &IndexMeta) -> Result<(), KernelError> {
    let json = serde_json::to_string(meta)
        .map_err(|e| KernelError::new(format!("Could not save search index metadata: {e}")))?;
    let tmp = dir.join("meta.json.tmp");
    let dst = dir.join(META_FILE);
    fs::write(&tmp, json)
        .map_err(|e| KernelError::new(format!("Could not write search index metadata: {e}")))?;
    fs::rename(&tmp, &dst)
        .map_err(|e| KernelError::new(format!("Could not save search index metadata: {e}")))?;
    Ok(())
}

/// Opens an existing disk index if valid, otherwise returns `None` along with
/// the reason it needs rebuilding.
pub fn try_open_disk_index(
    dir: &Path,
    lang: StemLanguage,
) -> (Option<(Index, Fields, IndexMeta)>, RebuildReason) {
    if !dir.exists() {
        return (None, RebuildReason::None);
    }
    let Some(meta) = read_meta(dir) else {
        return (None, RebuildReason::Damaged);
    };
    if meta.format_version != INDEX_FORMAT_VERSION {
        return (None, RebuildReason::FormatChanged);
    }
    let tantivy_dir = dir.join(TANTIVY_DIR);
    let Ok(mmap) = MmapDirectory::open(&tantivy_dir) else {
        return (None, RebuildReason::Damaged);
    };
    let Ok(index) = Index::open(mmap) else {
        return (None, RebuildReason::Damaged);
    };
    let Some(fields) = fields_from_schema(&index.schema()) else {
        return (None, RebuildReason::Damaged);
    };
    // Probe reader creation so corrupt segment metadata triggers a clean rebuild.
    let Ok(reader) = index.reader_builder().reload_policy(ReloadPolicy::Manual).try_into() else {
        return (None, RebuildReason::Damaged);
    };
    let _ = reader.searcher().num_docs();
    register_analyzer(&index, lang);
    (Some((index, fields, meta)), RebuildReason::None)
}

/// Creates a fresh empty index directory on disk, replacing any previous copy.
/// Returns `Ok(Some((index, fields)))`, or `Err` if the directory cannot be
/// cleared/created (for example, while another process holds open files on Windows).
pub fn create_fresh_disk_index(dir: &Path, lang: StemLanguage) -> Result<(Index, Fields), KernelError> {
    if dir.exists() {
        // Attempt to clear existing files; on Windows this fails safely if a
        // live process holds the lock or mmap handle.
        fs::remove_dir_all(dir).map_err(|e| {
            KernelError::new(format!(
                "Could not rebuild the search index (it may be open in another window): {e}"
            ))
        })?;
    }
    let tantivy_dir = dir.join(TANTIVY_DIR);
    fs::create_dir_all(&tantivy_dir)
        .map_err(|e| KernelError::new(format!("Could not create search index folder: {e}")))?;
    let (schema, fields) = build_schema(lang);
    let mmap = MmapDirectory::open(&tantivy_dir)
        .map_err(|e| KernelError::new(format!("Could not open search index folder: {e}")))?;
    let index = Index::create(mmap, schema, tantivy::IndexSettings::default())
        .map_err(|e| KernelError::new(format!("Could not create search index: {e}")))?;
    register_analyzer(&index, lang);
    Ok((index, fields))
}

/// Creates an in-memory index for wire-supplied `documents`.
pub fn create_ram_index(lang: StemLanguage) -> (Index, Fields) {
    let (schema, fields) = build_schema(lang);
    let index = Index::create_in_ram(schema);
    register_analyzer(&index, lang);
    (index, fields)
}

/// Acquires a tantivy `IndexWriter` sized to `weave_core::budget`. Retries
/// briefly on `LockFailure` while checking `cancel`. Never removes another
/// process's lock file.
pub fn acquire_writer(
    index: &Index,
    estimated_files: usize,
    cancel: &Arc<AtomicBool>,
) -> Result<(IndexWriter, Option<budget::Reservation>), WriterLockError> {
    let want_threads = if estimated_files > MULTI_THREAD_FILE_THRESHOLD {
        budget::total().clamp(1, MAX_WRITER_THREADS)
    } else {
        1
    };
    let reservation = budget::reserve(want_threads);
    let threads = reservation.threads().clamp(1, MAX_WRITER_THREADS);
    let heap = threads * WRITER_BYTES_PER_THREAD;
    let deadline = Instant::now() + LOCK_WAIT_TIMEOUT;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(WriterLockError::Cancelled);
        }
        match index.writer_with_num_threads(threads, heap) {
            Ok(writer) => return Ok((writer, Some(reservation))),
            Err(TantivyError::LockFailure(_, _)) => {
                if Instant::now() >= deadline {
                    return Err(WriterLockError::Busy);
                }
                std::thread::sleep(LOCK_RETRY_STEP);
            }
            Err(e) => return Err(WriterLockError::Other(e.to_string())),
        }
    }
}

pub enum WriterLockError {
    Busy,
    Cancelled,
    Other(String),
}

/// Adds all passages of one document to `writer`.
pub fn add_passages(
    writer: &IndexWriter,
    fields: Fields,
    path_key: &str,
    path_display: &str,
    passages: &[Passage],
) -> Result<(), KernelError> {
    for p in passages {
        let mut doc = TantivyDocument::new();
        doc.add_text(fields.title, &p.title);
        doc.add_text(fields.body, &p.text);
        doc.add_text(fields.path, path_display);
        doc.add_text(fields.path_key, path_key);
        doc.add_u64(fields.line, p.line);
        writer
            .add_document(doc)
            .map_err(|e| KernelError::new(format!("Could not add passage to search index: {e}")))?;
    }
    Ok(())
}

/// Deletes all passages belonging to `path_key` from `writer`.
pub fn delete_by_path_key(writer: &IndexWriter, fields: Fields, path_key: &str) {
    writer.delete_term(Term::from_field_text(fields.path_key, path_key));
}

/// Saves `meta.json` and updates `last_used` after a successful commit.
pub fn save_meta_and_touch(dir: &Path, meta: &IndexMeta) -> Result<(), KernelError> {
    write_meta_atomic(dir, meta)?;
    touch_last_used(dir, true)
        .map_err(|e| KernelError::new(format!("Could not update search index timestamp: {e}")))?;
    Ok(())
}

/// Marks an existing disk index as recently used without rewriting `meta.json`.
pub fn touch_on_search(dir: &Path) {
    // weave-lint: allow(WL519) best-effort LRU timestamp; a concurrent reader race must not fail a search
    let _ = touch_last_used(dir, false);
}

/// Refreshes `last_used` while a long build is actively indexing so eviction
/// never considers an in-progress index stale.
pub fn touch_during_build(dir: &Path) {
    // weave-lint: allow(WL519) best-effort LRU heartbeat during build; real write errors surface on commit/meta save
    let _ = touch_last_used(dir, true);
}

/// Computes the total size in bytes of files under `dir`.
pub fn dir_size(dir: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = fs::read_dir(dir) else { return 0 };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            total = total.saturating_add(dir_size(&path));
        } else if meta.is_file() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

fn is_hex_key(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Enforces `MAX_TOTAL_INDEX_BYTES` across saved index directories by removing
/// the least recently used sibling indexes first. Skips `keep_dir`, any index
/// touched within the grace window, and any index whose sibling `.lock` file
/// is held by another window or process.
pub fn evict_old_indexes(root: &Path, keep_dir: &Path, max_bytes: u64) {
    let Ok(entries) = fs::read_dir(root) else { return };
    let now = now_epoch_ms();
    let keep_name = keep_dir.file_name().and_then(|n| n.to_str());
    let mut total = 0u64;
    let mut candidates: Vec<(u64, u64, String, PathBuf)> = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_hex_key(name) {
            continue;
        }
        let size = dir_size(&path);
        total = total.saturating_add(size);
        if Some(name) == keep_name {
            continue;
        }
        let last_used = read_last_used(&path);
        if now.saturating_sub(last_used) < EVICT_GRACE_MS {
            continue;
        }
        candidates.push((last_used, size, name.to_string(), path));
    }

    if total <= max_bytes {
        return;
    }
    candidates.sort_by_key(|(last_used, _, _, path)| (*last_used, path.clone()));
    for (_, size, key, path) in candidates {
        if total <= max_bytes {
            break;
        }
        // Take the external lock before deleting; skip if another window/process holds it.
        let Ok(Some(_lock)) = try_lock_dir(root, &key) else {
            continue;
        };
        // Re-check last_used under the lock in case it was refreshed while waiting.
        if now_epoch_ms().saturating_sub(read_last_used(&path)) < EVICT_GRACE_MS {
            continue;
        }
        if fs::remove_dir_all(&path).is_ok() {
            total = total.saturating_sub(size);
        }
    }
}

// --- deterministic top-K collector with (score desc, path asc, line asc) ----

#[derive(Clone, Debug)]
struct RankedDoc {
    score: Score,
    path: String,
    line: u64,
    doc: DocId,
    segment_ord: SegmentOrdinal,
}

impl PartialEq for RankedDoc {
    fn eq(&self, other: &Self) -> bool {
        self.score.to_bits() == other.score.to_bits()
            && self.path == other.path
            && self.line == other.line
            && self.segment_ord == other.segment_ord
            && self.doc == other.doc
    }
}

impl Eq for RankedDoc {}

/// Ordering for a min-heap where the *worst* kept hit sits at the top so it
/// is popped first: lower score is worse; on equal score, larger path or
/// larger line is worse.
impl Ord for RankedDoc {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| self.path.cmp(&other.path))
            .then_with(|| self.line.cmp(&other.line))
            .then_with(|| self.segment_ord.cmp(&other.segment_ord))
            .then_with(|| self.doc.cmp(&other.doc))
    }
}

impl PartialOrd for RankedDoc {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

struct DeterministicTopK {
    limit: usize,
}

impl Collector for DeterministicTopK {
    type Fruit = Vec<RankedDoc>;
    type Child = DeterministicSegmentCollector;

    fn for_segment(
        &self,
        segment_local_id: SegmentOrdinal,
        segment: &SegmentReader,
    ) -> tantivy::Result<Self::Child> {
        let paths = segment.fast_fields().str("path")?;
        let lines = segment.fast_fields().u64("line")?;
        Ok(DeterministicSegmentCollector {
            limit: self.limit,
            segment_ord: segment_local_id,
            paths,
            lines,
            heap: BinaryHeap::with_capacity(self.limit.saturating_add(1)),
            buf: String::new(),
        })
    }

    fn requires_scoring(&self) -> bool {
        true
    }

    fn merge_fruits(&self, segment_fruits: Vec<Vec<RankedDoc>>) -> tantivy::Result<Vec<RankedDoc>> {
        let mut heap: BinaryHeap<RankedDoc> = BinaryHeap::with_capacity(self.limit.saturating_add(1));
        for list in segment_fruits {
            for item in list {
                if heap.len() < self.limit {
                    heap.push(item);
                } else if let Some(worst) = heap.peek()
                    && item < *worst
                {
                    heap.pop();
                    heap.push(item);
                }
            }
        }
        let mut out: Vec<RankedDoc> = heap.into_vec();
        out.sort_by(|a, b| {
            b.score.total_cmp(&a.score).then_with(|| a.path.cmp(&b.path)).then_with(|| a.line.cmp(&b.line))
        });
        Ok(out)
    }
}

struct DeterministicSegmentCollector {
    limit: usize,
    segment_ord: SegmentOrdinal,
    paths: Option<tantivy::columnar::StrColumn>,
    lines: tantivy::columnar::Column<u64>,
    heap: BinaryHeap<RankedDoc>,
    buf: String,
}

impl DeterministicSegmentCollector {
    fn read_path(&mut self, doc: DocId) -> String {
        let Some(col) = &self.paths else { return String::new() };
        let Some(ord) = col.term_ords(doc).next() else { return String::new() };
        self.buf.clear();
        if col.ord_to_str(ord, &mut self.buf).is_ok() { self.buf.clone() } else { String::new() }
    }
}

impl SegmentCollector for DeterministicSegmentCollector {
    type Fruit = Vec<RankedDoc>;

    fn collect(&mut self, doc: DocId, score: Score) {
        if self.limit == 0 {
            return;
        }
        if self.heap.len() == self.limit
            && let Some(worst) = self.heap.peek()
            && score.total_cmp(&worst.score) == CmpOrdering::Less
        {
            return;
        }
        let line = self.lines.first(doc).unwrap_or(0);
        let path = self.read_path(doc);
        let candidate = RankedDoc { score, path, line, doc, segment_ord: self.segment_ord };
        if self.heap.len() < self.limit {
            self.heap.push(candidate);
        } else if let Some(worst) = self.heap.peek()
            && candidate < *worst
        {
            self.heap.pop();
            self.heap.push(candidate);
        }
    }

    fn harvest(self) -> Vec<RankedDoc> {
        self.heap.into_vec()
    }
}

/// Runs `query` against `index` and returns the top `limit` passages ordered
/// deterministically by `(score desc, path asc, line asc)`.
pub fn execute_search(
    index: &Index,
    fields: Fields,
    query: &dyn Query,
    limit: usize,
) -> Result<Vec<SearchHit>, KernelError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let reader = index
        .reader_builder()
        .reload_policy(ReloadPolicy::Manual)
        .try_into()
        .map_err(|e| KernelError::new(format!("Could not open search index reader: {e}")))?;
    let searcher = reader.searcher();
    let ranked = searcher
        .search(query, &DeterministicTopK { limit })
        .map_err(|e| KernelError::new(format!("Search failed: {e}")))?;

    let mut hits = Vec::with_capacity(ranked.len());
    for item in ranked {
        let addr = tantivy::DocAddress::new(item.segment_ord, item.doc);
        let doc: TantivyDocument = searcher
            .doc(addr)
            .map_err(|e| KernelError::new(format!("Could not read passage from search index: {e}")))?;
        let text_of = |f: Field| doc.get_first(f).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let line = doc.get_first(fields.line).and_then(|v| v.as_u64()).unwrap_or(item.line);
        hits.push(SearchHit {
            score: f64::from(item.score),
            title: text_of(fields.title),
            path: text_of(fields.path),
            line,
            passage: text_of(fields.body),
        });
    }
    sort_hits(&mut hits);
    Ok(hits)
}

/// Normalizes hit scores relative to the best hit in `hits` so the top hit
/// has score `1.0`. Leaves hits untouched when `max_score <= 0.0`.
pub fn normalize_scores(hits: &mut [SearchHit]) {
    let max_score = hits.iter().map(|h| h.score).fold(0.0_f64, f64::max);
    if max_score > 0.0 && max_score.is_finite() {
        for h in hits {
            h.score /= max_score;
        }
    }
}

/// Formats a normalized score with clean readability: `1.00` for `1.0`,
/// otherwise 4 significant digits (so small relative scores never collapse to `0.0000`).
pub fn format_score(score: f64) -> String {
    if !score.is_finite() || score == 0.0 {
        return "0.00".to_string();
    }
    let abs = score.abs();
    if (score - 1.0).abs() < 1e-12 {
        return "1.00".to_string();
    }
    if (0.001..10.0).contains(&abs) {
        let decimals = (3 - abs.log10().floor() as i32).clamp(0, 6) as usize;
        format!("{score:.decimals$}")
    } else {
        format!("{score:.3e}")
    }
}

/// Deterministically sorts hits by score descending, then path ascending, then
/// line ascending.
pub fn sort_hits(hits: &mut [SearchHit]) {
    hits.sort_by(|a, b| {
        b.score.total_cmp(&a.score).then_with(|| a.path.cmp(&b.path)).then_with(|| a.line.cmp(&b.line))
    });
}

/// Computes which keys are deleted from `prev` (no longer in `current_keys`).
pub fn diff_manifest(prev: &BTreeMap<String, FileEntry>, current_keys: &HashSet<String>) -> Vec<String> {
    prev.keys().filter(|k| !current_keys.contains(*k)).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_key_changes_with_content_settings_and_ignores_root_order() {
        let base = IndexKeyParts {
            roots: &["a".into(), "b".into()],
            include_raw: "*.md",
            exclude_raw: "",
            subfolders: true,
            respect_gitignore: true,
            language: StemLanguage::English,
            max_file_size_bytes: Some(16 * 1024 * 1024),
        };
        let reordered = IndexKeyParts { roots: &["b".into(), "a".into()], ..base.clone() };
        assert_eq!(compute_index_key(&base), compute_index_key(&reordered));

        let german = IndexKeyParts { language: StemLanguage::German, ..base.clone() };
        assert_ne!(compute_index_key(&base), compute_index_key(&german));

        let no_sub = IndexKeyParts { subfolders: false, ..base.clone() };
        assert_ne!(compute_index_key(&base), compute_index_key(&no_sub));
    }

    #[test]
    fn tie_break_ordering_is_score_desc_path_asc_line_asc() {
        let mut hits = vec![
            SearchHit { score: 1.0, title: "".into(), path: "b.md".into(), line: 1, passage: "".into() },
            SearchHit { score: 1.0, title: "".into(), path: "a.md".into(), line: 10, passage: "".into() },
            SearchHit { score: 1.0, title: "".into(), path: "a.md".into(), line: 2, passage: "".into() },
            SearchHit { score: 2.0, title: "".into(), path: "z.md".into(), line: 99, passage: "".into() },
        ];
        sort_hits(&mut hits);
        let order: Vec<(&str, u64)> = hits.iter().map(|h| (h.path.as_str(), h.line)).collect();
        assert_eq!(order, vec![("z.md", 99), ("a.md", 2), ("a.md", 10), ("b.md", 1)]);
    }
}

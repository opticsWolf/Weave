// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Execution pipeline for `DocumentSearch`: input parsing, text-format
//! filtering, incremental disk indexing, in-memory indexing of wire-supplied
//! `documents`, deterministic merging, and plain-English status/error text.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use rayon::prelude::*;
use weave_core::budget;
use weave_core::node::{Context, KernelError, KernelOutput};
use weave_core::value::{Opaque, Table, Value, ValueMap};
use weave_stdlib::file_scan::{
    Candidate, PatternSet, ReadTextOutcome, ScanOptions, clean_path, coerce_paths, collect_candidates,
    parse_glob_list, read_text_file,
};
use weave_stdlib::py;

use crate::chunker::{Passage, chunk_document, html_to_text, is_html_extension, is_markdown_extension};
use crate::index_store::{
    FileEntry, FileStatus, INDEX_FORMAT_VERSION, IndexKeyParts, IndexMeta, MAX_TOTAL_INDEX_BYTES,
    RebuildReason, SearchHit, WriterLockError, acquire_dir_lock, acquire_writer, add_passages,
    compute_index_key, create_fresh_disk_index, create_ram_index, delete_by_path_key, diff_manifest,
    evict_old_indexes, execute_search, file_stamp, format_score, index_root, normalize_scores,
    save_meta_and_touch, sort_hits, touch_during_build, touch_on_search, try_open_disk_index,
};
use crate::query::{MatchMode, build_query};
use crate::tokenizer::StemLanguage;

const UPDATE_INTERVAL: Duration = Duration::from_millis(50);
const DEFAULT_MAX_RESULTS: i64 = 10;
const MIN_MAX_RESULTS: i64 = 1;
const MAX_MAX_RESULTS: i64 = 200;
const DEFAULT_MAX_FILE_SIZE_MB: f64 = 16.0;
const INDEX_BATCH_SIZE: usize = 64;

/// Supported text file extensions (lowercase). PDF, Word, images, archives,
/// audio, video, and executables are skipped as unsupported formats.
const TEXT_EXTENSIONS: &[&str] = &[
    "txt",
    "md",
    "markdown",
    "mdx",
    "rst",
    "adoc",
    "org",
    "tex",
    "csv",
    "tsv",
    "json",
    "jsonl",
    "ndjson",
    "yaml",
    "yml",
    "toml",
    "ini",
    "cfg",
    "conf",
    "env",
    "properties",
    "xml",
    "html",
    "htm",
    "xhtml",
    "css",
    "scss",
    "sass",
    "less",
    "sql",
    "log",
    "sh",
    "bash",
    "zsh",
    "fish",
    "ps1",
    "bat",
    "cmd",
    "py",
    "pyi",
    "rs",
    "js",
    "mjs",
    "cjs",
    "ts",
    "mts",
    "cts",
    "jsx",
    "tsx",
    "c",
    "h",
    "cpp",
    "cc",
    "cxx",
    "hpp",
    "hh",
    "cs",
    "java",
    "kt",
    "kts",
    "scala",
    "go",
    "rb",
    "php",
    "pl",
    "pm",
    "lua",
    "r",
    "jl",
    "swift",
    "m",
    "mm",
    "zig",
    "nim",
    "ex",
    "exs",
    "erl",
    "hrl",
    "hs",
    "ml",
    "mli",
    "clj",
    "cljs",
    "el",
    "vim",
    "dockerfile",
    "makefile",
    "cmake",
    "proto",
    "graphql",
    "gql",
    "wgsl",
    "glsl",
    "hlsl",
    "vue",
    "svelte",
    "astro",
    "tf",
    "hcl",
    "nix",
    "diff",
    "patch",
    "gitignore",
    "gitattributes",
    "editorconfig",
];

const TEXT_FILENAMES: &[&str] = &[
    "readme",
    "license",
    "licence",
    "changelog",
    "contributing",
    "authors",
    "makefile",
    "dockerfile",
    "vagrantfile",
    "justfile",
    "procfile",
    "gemfile",
    "rakefile",
];

/// Returns `true` when `path` is a supported plain-text, markup, data, or
/// source-code file.
pub fn is_supported_text_file(path: &Path) -> bool {
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        return TEXT_EXTENSIONS.contains(&lower.as_str());
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let lower = name.to_ascii_lowercase();
        return TEXT_FILENAMES.contains(&lower.as_str());
    }
    false
}

/// Table output for `DocumentSearch`: columns `rank`, `score`, `title`,
/// `path`, `line`, `passage`.
#[derive(Clone, Debug)]
pub struct SearchTable {
    hits: Vec<SearchHit>,
}

impl SearchTable {
    pub fn empty() -> Self {
        Self { hits: Vec::new() }
    }

    pub fn from_hits(hits: Vec<SearchHit>) -> Self {
        Self { hits }
    }

    pub fn into_value(self) -> Value {
        Value::Opaque(Arc::new(self))
    }

    pub fn of(v: &Value) -> Option<&Self> {
        match v {
            Value::Opaque(o) => o.as_any().downcast_ref::<Self>(),
            _ => None,
        }
    }
}

impl Opaque for SearchTable {
    fn type_name(&self) -> String {
        "DataFrame".into()
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn to_native(&self) -> Option<Value> {
        let rows = self
            .hits
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let mut m = IndexMap::with_capacity(6);
                m.insert("rank".into(), Value::Int(i as i64 + 1));
                m.insert("score".into(), Value::Float(h.score));
                m.insert("title".into(), Value::str(&h.title));
                m.insert("path".into(), Value::str(&h.path));
                m.insert("line".into(), Value::Int(h.line as i64));
                m.insert("passage".into(), Value::str(&h.passage));
                Value::map(m)
            })
            .collect();
        Some(Value::list(rows))
    }

    fn as_table(&self) -> Option<&dyn Table> {
        Some(self)
    }
}

impl Table for SearchTable {
    fn rows(&self) -> usize {
        self.hits.len()
    }

    fn columns(&self) -> Vec<String> {
        vec!["rank".into(), "score".into(), "title".into(), "path".into(), "line".into(), "passage".into()]
    }

    fn dtypes(&self) -> Vec<String> {
        vec![
            "Int64".into(),
            "Float64".into(),
            "String".into(),
            "String".into(),
            "Int64".into(),
            "String".into(),
        ]
    }

    fn cell_text(&self, row: usize, col: usize) -> String {
        let Some(h) = self.hits.get(row) else { return String::new() };
        match col {
            0 => (row + 1).to_string(),
            1 => format_score(h.score),
            2 => h.title.clone(),
            3 => h.path.clone(),
            4 => h.line.to_string(),
            5 => h.passage.clone(),
            _ => String::new(),
        }
    }

    fn is_null(&self, _row: usize, _col: usize) -> bool {
        false
    }
}

struct InlineDoc {
    title: Option<String>,
    path: String,
    text: String,
}

struct SearchConfig {
    query: String,
    direct_files: Vec<PathBuf>,
    folders: Vec<PathBuf>,
    input_unreadable: Vec<(String, String)>,
    documents: Vec<InlineDoc>,
    has_folder_input: bool,
    has_docs_input: bool,
    include_raw: String,
    exclude_raw: String,
    include: Option<PatternSet>,
    exclude: Option<PatternSet>,
    subfolders: bool,
    respect_gitignore: bool,
    max_results: usize,
    language: StemLanguage,
    match_mode: MatchMode,
    max_file_size_bytes: Option<u64>,
}

enum Parsed {
    EmptyQuery,
    NoSources,
    Ready(Box<SearchConfig>),
}

fn get<'a>(inputs: &'a ValueMap, name: &str) -> &'a Value {
    static NONE: Value = Value::None;
    inputs.get(name).unwrap_or(&NONE)
}

fn bool_param(inputs: &ValueMap, name: &str, default: bool) -> bool {
    match get(inputs, name) {
        Value::None => default,
        v => py::truthy(v),
    }
}

fn int_param(inputs: &ValueMap, name: &str, label: &str, default: i64) -> Result<i64, KernelError> {
    match get(inputs, name) {
        Value::None => Ok(default),
        v => py::int_for(label, v).map_err(KernelError::new),
    }
}

fn float_param(inputs: &ValueMap, name: &str, label: &str, default: f64) -> Result<f64, KernelError> {
    match get(inputs, name) {
        Value::None => Ok(default),
        v => py::float_for(label, v).map_err(KernelError::new),
    }
}

fn parse_documents(v: &Value) -> Result<(Vec<InlineDoc>, bool), KernelError> {
    match v {
        Value::None => Ok((Vec::new(), false)),
        Value::List(items) => {
            let mut docs = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                match item {
                    Value::Str(s) => docs.push(InlineDoc {
                        title: None,
                        path: format!("document:{}", i + 1),
                        text: s.to_string(),
                    }),
                    Value::Bytes(b) => docs.push(InlineDoc {
                        title: None,
                        path: format!("document:{}", i + 1),
                        text: String::from_utf8_lossy(b).into_owned(),
                    }),
                    Value::Map(map) => {
                        let Some(raw_text) = map.get("text") else {
                            return Err(KernelError::new(format!(
                                "Documents item {} is a dictionary without a \"text\" entry.",
                                i + 1
                            )));
                        };
                        let text = match raw_text {
                            Value::Str(s) => s.to_string(),
                            Value::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
                            other => {
                                return Err(KernelError::new(format!(
                                    "Documents item {} has a \"text\" entry that must be text, got {}.",
                                    i + 1,
                                    py::type_with_article(other)
                                )));
                            }
                        };
                        let title = match map.get("title") {
                            None | Some(Value::None) => None,
                            Some(Value::Str(s)) => {
                                let t = s.trim();
                                if t.is_empty() { None } else { Some(t.to_string()) }
                            }
                            Some(other) => Some(py::str(other)),
                        };
                        let path = match map.get("path") {
                            None | Some(Value::None) => format!("document:{}", i + 1),
                            Some(Value::Str(s)) => {
                                let t = s.trim();
                                if t.is_empty() { format!("document:{}", i + 1) } else { t.to_string() }
                            }
                            Some(other) => py::str(other),
                        };
                        docs.push(InlineDoc { title, path, text });
                    }
                    other => {
                        return Err(KernelError::new(format!(
                            "Documents item {} must be text or a dictionary with \"text\", got {}.",
                            i + 1,
                            py::type_with_article(other)
                        )));
                    }
                }
            }
            Ok((docs, true))
        }
        other => Err(KernelError::new(format!(
            "Documents must be a list of texts or dictionaries, got {}.",
            py::type_with_article(other)
        ))),
    }
}

fn parse_inputs(inputs: &ValueMap) -> Result<Parsed, KernelError> {
    let raw_query = get(inputs, "query");
    let query = match raw_query {
        Value::None => String::new(),
        Value::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
        other => py::str(other),
    };
    if query.trim().is_empty() {
        return Ok(Parsed::EmptyQuery);
    }

    let (documents, has_docs_input) = parse_documents(get(inputs, "documents"))?;
    let raw_paths = coerce_paths(get(inputs, "folder"));
    let has_folder_input = !raw_paths.is_empty();

    if !has_folder_input && !has_docs_input {
        return Ok(Parsed::NoSources);
    }

    let include_raw = match get(inputs, "include_patterns") {
        Value::None => String::new(),
        v => py::str(v),
    };
    let exclude_raw = match get(inputs, "exclude_patterns") {
        Value::None => String::new(),
        v => py::str(v),
    };
    let include = parse_glob_list(&include_raw, "Include")?;
    let exclude = parse_glob_list(&exclude_raw, "Exclude")?;

    let subfolders = bool_param(inputs, "subfolders", true);
    let respect_gitignore = bool_param(inputs, "respect_gitignore", true);

    let max_results_i = int_param(inputs, "max_results", "Results", DEFAULT_MAX_RESULTS)?;
    if !(MIN_MAX_RESULTS..=MAX_MAX_RESULTS).contains(&max_results_i) {
        return Err(KernelError::new(format!(
            "Results must be between {MIN_MAX_RESULTS} and {MAX_MAX_RESULTS}, got {max_results_i}."
        )));
    }

    let lang_raw = match get(inputs, "language") {
        Value::None => "english".to_string(),
        v => py::str(v),
    };
    let language = lang_raw.parse::<StemLanguage>().map_err(|_| {
        KernelError::new(format!(
            "Unknown Word endings language '{}'.",
            py::shorten_text(&lang_raw, py::MAX_QUOTED_CHARS)
        ))
    })?;

    let mode_raw = match get(inputs, "match_mode") {
        Value::None => "all".to_string(),
        v => py::str(v).trim().to_ascii_lowercase(),
    };
    let match_mode = match mode_raw.as_str() {
        "all" | "" => MatchMode::All,
        "any" => MatchMode::Any,
        other => {
            return Err(KernelError::new(format!(
                "Unknown Match mode '{}'. Expected 'all' or 'any'.",
                py::shorten_text(other, py::MAX_QUOTED_CHARS)
            )));
        }
    };

    let max_file_size_mb =
        float_param(inputs, "max_file_size_mb", "Max file size", DEFAULT_MAX_FILE_SIZE_MB)?;
    if !max_file_size_mb.is_finite() || max_file_size_mb < 0.0 {
        return Err(KernelError::new(format!(
            "Max file size must be a finite number of 0 or greater, got {max_file_size_mb}."
        )));
    }
    let max_file_size_bytes = if max_file_size_mb == 0.0 {
        None
    } else {
        let scaled = max_file_size_mb * 1_048_576.0;
        Some(if scaled >= u64::MAX as f64 { u64::MAX } else { scaled.round() as u64 })
    };

    let mut direct_files = Vec::new();
    let mut folders = Vec::new();
    let mut input_unreadable = Vec::new();
    for raw in raw_paths {
        let cleaned = clean_path(Path::new(&raw));
        let display = cleaned.to_string_lossy().into_owned();
        match std::fs::metadata(&cleaned) {
            Ok(meta) if meta.is_dir() => folders.push(cleaned),
            Ok(_) => direct_files.push(cleaned),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(KernelError::new(format!(
                    "Folder or file does not exist: {}",
                    py::shorten_text(&display, 240)
                )));
            }
            Err(e) => {
                input_unreadable.push((display, e.to_string()));
            }
        }
    }

    Ok(Parsed::Ready(Box::new(SearchConfig {
        query,
        direct_files,
        folders,
        input_unreadable,
        documents,
        has_folder_input,
        has_docs_input,
        include_raw,
        exclude_raw,
        include,
        exclude,
        subfolders,
        respect_gitignore,
        max_results: max_results_i as usize,
        language,
        match_mode,
        max_file_size_bytes,
    })))
}

#[derive(Default)]
struct SkipCounts {
    unsupported: usize,
    binary: usize,
    too_large: usize,
    unreadable: usize,
    first_unreadable: Option<(String, String)>,
}

impl SkipCounts {
    fn record_unreadable(&mut self, path: String, detail: String) {
        self.unreadable += 1;
        if self.first_unreadable.is_none() {
            self.first_unreadable = Some((path, detail));
        }
    }

    fn total_skipped(&self) -> usize {
        self.unsupported + self.binary + self.too_large + self.unreadable
    }

    fn format_suffix(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.unsupported > 0 {
            parts.push(format!("{} unsupported", self.unsupported));
        }
        if self.binary > 0 {
            parts.push(format!("{} binary", self.binary));
        }
        if self.too_large > 0 {
            parts.push(format!("{} too large", self.too_large));
        }
        if self.unreadable > 0 {
            parts.push(format!("{} unreadable", self.unreadable));
        }
        if parts.is_empty() {
            None
        } else {
            Some(format!("Skipped {} ({}).", self.total_skipped(), parts.join(", ")))
        }
    }
}

enum IndexedFileOutcome {
    Cancelled,
    SkippedBinary(FileEntry),
    SkippedTooLarge(FileEntry),
    SkippedUnreadable(String),
    Indexed { passages: Vec<Passage>, entry: FileEntry },
}

fn read_and_chunk_file(
    candidate: &Candidate,
    max_file_size_bytes: Option<u64>,
    cancel: &Arc<AtomicBool>,
) -> IndexedFileOutcome {
    if cancel.load(Ordering::Relaxed) {
        return IndexedFileOutcome::Cancelled;
    }
    let stamp = match file_stamp(&candidate.path, &candidate.display) {
        Ok(s) => s,
        Err(e) => return IndexedFileOutcome::SkippedUnreadable(e),
    };
    let text = match read_text_file(&candidate.path, max_file_size_bytes, cancel) {
        ReadTextOutcome::Cancelled => return IndexedFileOutcome::Cancelled,
        ReadTextOutcome::Binary => {
            return IndexedFileOutcome::SkippedBinary(FileEntry { status: FileStatus::Binary, ..stamp });
        }
        ReadTextOutcome::TooLarge => {
            return IndexedFileOutcome::SkippedTooLarge(FileEntry { status: FileStatus::TooLarge, ..stamp });
        }
        ReadTextOutcome::NotReadable(e) => return IndexedFileOutcome::SkippedUnreadable(e),
        ReadTextOutcome::Text(s) => s,
    };
    let ext = candidate
        .path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let fallback_title = candidate.path.file_name().and_then(|n| n.to_str()).unwrap_or(&candidate.display);

    let (title, body, parse_md) = if is_html_extension(&ext) {
        let (html_title, plain) = html_to_text(&text);
        (html_title.unwrap_or_else(|| fallback_title.to_string()), plain, false)
    } else {
        (fallback_title.to_string(), text, is_markdown_extension(&ext))
    };

    let Some(passages) = chunk_document(&body, &title, parse_md, cancel) else {
        return IndexedFileOutcome::Cancelled;
    };
    IndexedFileOutcome::Indexed { passages, entry: FileEntry { status: FileStatus::Indexed, ..stamp } }
}

fn report(ctx: &mut Context, msg: String, fraction: f64) {
    ctx.display("status", Value::str(msg));
    ctx.display("progress", Value::Float(fraction.clamp(0.0, 1.0)));
}

fn empty_output() -> Result<KernelOutput, KernelError> {
    let mut map = ValueMap::new();
    map.insert("results".into(), SearchTable::empty().into_value());
    map.insert("passages".into(), Value::list(Vec::new()));
    map.insert("count".into(), Value::Int(0));
    Ok(KernelOutput::Map(map))
}

fn build_output(hits: Vec<SearchHit>) -> Result<KernelOutput, KernelError> {
    let count = hits.len() as i64;
    let passages: Vec<Value> = hits.iter().map(|h| Value::str(&h.passage)).collect();
    let mut map = ValueMap::new();
    map.insert("results".into(), SearchTable::from_hits(hits).into_value());
    map.insert("passages".into(), Value::list(passages));
    map.insert("count".into(), Value::Int(count));
    Ok(KernelOutput::Map(map))
}

fn search_documents_in_ram(
    docs: &[InlineDoc],
    cfg: &SearchConfig,
    cancel: &Arc<AtomicBool>,
) -> Result<Option<Vec<SearchHit>>, KernelError> {
    if docs.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let (index, fields) = create_ram_index(cfg.language);
    let Some(q) = build_query(&cfg.query, fields.title, fields.body, cfg.language, cfg.match_mode) else {
        return Ok(Some(Vec::new()));
    };
    let (mut writer, _res) = acquire_writer(&index, docs.len(), cancel).map_err(|e| match e {
        WriterLockError::Cancelled => KernelError::new("Search cancelled."),
        WriterLockError::Busy => KernelError::new("In-memory search index is busy."),
        WriterLockError::Other(msg) => KernelError::new(format!("Could not prepare search index: {msg}")),
    })?;
    for (i, doc) in docs.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let default_title = doc.title.clone().unwrap_or_else(|| format!("Document {}", i + 1));
        let Some(passages) = chunk_document(&doc.text, &default_title, true, cancel) else {
            return Ok(None);
        };
        add_passages(&writer, fields, &doc.path, &doc.path, &passages)?;
    }
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    writer
        .commit()
        .map_err(|e| KernelError::new(format!("Could not finalize in-memory search index: {e}")))?;
    drop(writer);
    let mut hits = execute_search(&index, fields, q.as_ref(), cfg.max_results)?;
    normalize_scores(&mut hits);
    Ok(Some(hits))
}

struct DiskSearchResult {
    hits: Vec<SearchHit>,
    skips: SkipCounts,
    indexed_files: usize,
    updated_files: usize,
    removed_files: usize,
    notes: Vec<String>,
    cancelled: bool,
    no_searchable_terms: bool,
}

/// Computes what changed between `prev_files` and `candidates` without
/// opening file contents. Unchanged `Binary`/`TooLarge` files are counted from
/// the manifest and never re-read. Files whose metadata cannot be read are
/// recorded as unreadable immediately (and flagged if previously indexed).
fn diff_candidates<'a>(
    candidates: &'a [Candidate],
    prev_files: &BTreeMap<String, FileEntry>,
    need_fresh: bool,
    skips: &mut SkipCounts,
    unreadable_kept_old: &mut usize,
    cancel: &AtomicBool,
) -> (Vec<&'a Candidate>, bool) {
    let mut to_index = Vec::new();
    for c in candidates {
        if cancel.load(Ordering::Relaxed) {
            return (to_index, true);
        }
        if need_fresh {
            to_index.push(c);
            continue;
        }
        match prev_files.get(&c.dedup_key) {
            None => to_index.push(c),
            Some(old) => match file_stamp(&c.path, &c.display) {
                Ok(cur) if cur.size == old.size && cur.mtime_ns == old.mtime_ns => match old.status {
                    FileStatus::Indexed => {}
                    FileStatus::Binary => skips.binary += 1,
                    FileStatus::TooLarge => skips.too_large += 1,
                },
                Ok(_) => to_index.push(c),
                Err(detail) => {
                    skips.record_unreadable(c.display.clone(), detail);
                    if old.status == FileStatus::Indexed {
                        *unreadable_kept_old += 1;
                    }
                }
            },
        }
    }
    (to_index, false)
}

fn count_indexed(files: &BTreeMap<String, FileEntry>) -> usize {
    files.values().filter(|e| e.status == FileStatus::Indexed).count()
}

fn search_folder_on_disk(
    cfg: &SearchConfig,
    force_rebuild: bool,
    cancel: &Arc<AtomicBool>,
    ctx: &mut Context,
) -> Result<DiskSearchResult, KernelError> {
    let root = index_root()?;
    let mut root_keys: Vec<String> = cfg
        .folders
        .iter()
        .chain(cfg.direct_files.iter())
        .map(|p| weave_stdlib::file_scan::path_dedup_key(p))
        .collect();
    root_keys.sort();
    root_keys.dedup();
    let key = compute_index_key(&IndexKeyParts {
        roots: &root_keys,
        include_raw: &cfg.include_raw,
        exclude_raw: &cfg.exclude_raw,
        subfolders: cfg.subfolders,
        respect_gitignore: cfg.respect_gitignore,
        language: cfg.language,
        max_file_size_bytes: cfg.max_file_size_bytes,
    });
    let index_dir = root.join(&key);

    report(ctx, "Scanning files...".into(), 0.0);
    let (all_candidates, walk_unreadable, cancelled) = collect_candidates(
        &ScanOptions {
            direct_files: &cfg.direct_files,
            folders: &cfg.folders,
            include: cfg.include.as_ref(),
            exclude: cfg.exclude.as_ref(),
            subfolders: cfg.subfolders,
            respect_gitignore: cfg.respect_gitignore,
            input_unreadable: &cfg.input_unreadable,
        },
        cancel,
    );
    let mut base_skips = SkipCounts::default();
    for (p, detail) in walk_unreadable {
        base_skips.record_unreadable(p, detail);
    }
    if cancelled {
        return Ok(DiskSearchResult {
            hits: Vec::new(),
            skips: base_skips,
            indexed_files: 0,
            updated_files: 0,
            removed_files: 0,
            notes: Vec::new(),
            cancelled: true,
            no_searchable_terms: false,
        });
    }

    let mut candidates = Vec::with_capacity(all_candidates.len());
    for c in all_candidates {
        if is_supported_text_file(&c.path) {
            candidates.push(c);
        } else {
            base_skips.unsupported += 1;
        }
    }
    let current_keys: HashSet<String> = candidates.iter().map(|c| c.dedup_key.clone()).collect();

    // Fast read path: if no rebuild is requested and nothing changed relative to
    // the current manifest, search immediately without taking any lock or writer.
    let fast_open = if force_rebuild { None } else { try_open_disk_index(&index_dir, cfg.language).0 };
    if let Some((idx, flds, meta)) = fast_open {
        let mut fast_skips = SkipCounts {
            unsupported: base_skips.unsupported,
            binary: 0,
            too_large: 0,
            unreadable: base_skips.unreadable,
            first_unreadable: base_skips.first_unreadable.clone(),
        };
        let mut kept_old = 0usize;
        let deleted_keys = diff_manifest(&meta.files, &current_keys);
        let (to_index, was_cancelled) =
            diff_candidates(&candidates, &meta.files, false, &mut fast_skips, &mut kept_old, cancel);
        if was_cancelled {
            return Ok(DiskSearchResult {
                hits: Vec::new(),
                skips: fast_skips,
                indexed_files: count_indexed(&meta.files),
                updated_files: 0,
                removed_files: 0,
                notes: Vec::new(),
                cancelled: true,
                no_searchable_terms: false,
            });
        }
        if deleted_keys.is_empty() && to_index.is_empty() {
            let indexed_files = count_indexed(&meta.files);
            let mut notes = Vec::new();
            if kept_old > 0 {
                notes.push(format!(
                    "Kept previous text for {} unreadable {}.",
                    kept_old,
                    if kept_old == 1 { "file" } else { "files" }
                ));
            }
            touch_on_search(&index_dir);
            if indexed_files == 0
                && fast_skips.unsupported == 0
                && fast_skips.binary == 0
                && fast_skips.too_large == 0
                && fast_skips.unreadable > 0
                && let Some((path, reason)) = fast_skips.first_unreadable.clone()
            {
                return Err(KernelError::new(format!("Could not read {path}: {reason}")));
            }
            return run_disk_query(idx, flds, cfg, fast_skips, indexed_files, 0, 0, notes);
        }
        drop(idx);
    }

    // Write path: take the external lock on `<root>/<key>.lock` FIRST so no
    // other window or eviction deletes or writes `<root>/<key>/` concurrently.
    let _dir_lock = match acquire_dir_lock(&root, &key, cancel) {
        Ok(lock) => lock,
        Err(WriterLockError::Cancelled) => {
            return Ok(DiskSearchResult {
                hits: Vec::new(),
                skips: base_skips,
                indexed_files: 0,
                updated_files: 0,
                removed_files: 0,
                notes: Vec::new(),
                cancelled: true,
                no_searchable_terms: false,
            });
        }
        Err(WriterLockError::Busy) => {
            if !force_rebuild
                && let (Some((old_idx, old_flds, old_meta)), _) =
                    try_open_disk_index(&index_dir, cfg.language)
            {
                let notes = vec!["Index is busy in another window; searched existing index.".into()];
                let indexed_files = count_indexed(&old_meta.files);
                return run_disk_query(old_idx, old_flds, cfg, base_skips, indexed_files, 0, 0, notes);
            }
            return Err(KernelError::new(
                "The search index is being built by another process. Try again in a moment.",
            ));
        }
        Err(WriterLockError::Other(msg)) => {
            return Err(KernelError::new(format!("Could not lock search index: {msg}")));
        }
    };

    // Re-open and re-read meta.json AFTER holding the lock so concurrent commits
    // from another window are never overwritten with a stale manifest.
    let (existing, open_reason) = if force_rebuild {
        (None, RebuildReason::Requested)
    } else {
        try_open_disk_index(&index_dir, cfg.language)
    };
    let mut notes = Vec::new();
    match open_reason {
        RebuildReason::FormatChanged => notes.push("Rebuilt index for new format version.".into()),
        RebuildReason::Damaged => notes.push("Rebuilt damaged index.".into()),
        RebuildReason::Requested => notes.push("Rebuilt index.".into()),
        RebuildReason::None => {}
    }

    let mut skips = base_skips;
    let mut unreadable_kept_old = 0usize;
    let need_fresh = existing.is_none();
    let empty_manifest = BTreeMap::new();
    let prev_files = existing.as_ref().map(|(_, _, m)| &m.files).unwrap_or(&empty_manifest);
    let deleted_keys = if need_fresh { Vec::new() } else { diff_manifest(prev_files, &current_keys) };
    let (to_index, was_cancelled) =
        diff_candidates(&candidates, prev_files, need_fresh, &mut skips, &mut unreadable_kept_old, cancel);
    if was_cancelled {
        return Ok(DiskSearchResult {
            hits: Vec::new(),
            skips,
            indexed_files: count_indexed(prev_files),
            updated_files: 0,
            removed_files: 0,
            notes,
            cancelled: true,
            no_searchable_terms: false,
        });
    }

    // Another window may have already caught up while we waited for the lock.
    if !need_fresh && deleted_keys.is_empty() && to_index.is_empty() {
        let (idx, flds, meta) = existing.unwrap();
        let indexed_files = count_indexed(&meta.files);
        if unreadable_kept_old > 0 {
            notes.push(format!(
                "Kept previous text for {} unreadable {}.",
                unreadable_kept_old,
                if unreadable_kept_old == 1 { "file" } else { "files" }
            ));
        }
        touch_on_search(&index_dir);
        if indexed_files == 0
            && skips.unsupported == 0
            && skips.binary == 0
            && skips.too_large == 0
            && skips.unreadable > 0
            && let Some((path, reason)) = skips.first_unreadable.clone()
        {
            return Err(KernelError::new(format!("Could not read {path}: {reason}")));
        }
        return run_disk_query(idx, flds, cfg, skips, indexed_files, 0, 0, notes);
    }

    let (idx, flds, mut next_files) = if need_fresh {
        let (i, f) = create_fresh_disk_index(&index_dir, cfg.language)?;
        // Mark last_used right away so long builds never look unused to eviction.
        touch_during_build(&index_dir);
        (i, f, BTreeMap::new())
    } else {
        let (i, f, meta) = existing.unwrap();
        touch_during_build(&index_dir);
        (i, f, meta.files)
    };

    let mut updated_files = 0usize;
    let mut removed_files = 0usize;
    let mut dirty = need_fresh;

    let (mut writer, _res) = match acquire_writer(&idx, to_index.len(), cancel) {
        Ok(w) => w,
        Err(WriterLockError::Cancelled) => {
            return Ok(DiskSearchResult {
                hits: Vec::new(),
                skips,
                indexed_files: count_indexed(&next_files),
                updated_files: 0,
                removed_files: 0,
                notes,
                cancelled: true,
                no_searchable_terms: false,
            });
        }
        Err(WriterLockError::Busy) => {
            if !need_fresh {
                notes.push("Index is busy in another window; searched existing index.".into());
                let indexed_files = count_indexed(&next_files);
                return run_disk_query(idx, flds, cfg, skips, indexed_files, 0, 0, notes);
            }
            return Err(KernelError::new(
                "The search index is being built by another process. Try again in a moment.",
            ));
        }
        Err(WriterLockError::Other(msg)) => {
            return Err(KernelError::new(format!("Could not open search index for writing: {msg}")));
        }
    };

    for k in &deleted_keys {
        if let Some(prev) = next_files.remove(k) {
            if prev.status == FileStatus::Indexed {
                delete_by_path_key(&writer, flds, k);
            }
            removed_files += 1;
            dirty = true;
        }
    }

    let total_to_index = to_index.len();
    let pool = budget::pool();
    let mut last_emit = Instant::now();
    let mut last_heartbeat = Instant::now();
    let mut done = 0usize;
    let mut was_cancelled = false;

    for batch in to_index.chunks(INDEX_BATCH_SIZE) {
        if cancel.load(Ordering::Relaxed) {
            was_cancelled = true;
            break;
        }
        let outcomes: Vec<IndexedFileOutcome> = pool.install(|| {
            batch.par_iter().map(|c| read_and_chunk_file(c, cfg.max_file_size_bytes, cancel)).collect()
        });
        for (c, outcome) in batch.iter().zip(outcomes) {
            match outcome {
                IndexedFileOutcome::Cancelled => {
                    was_cancelled = true;
                    break;
                }
                IndexedFileOutcome::SkippedBinary(entry) => {
                    if let Some(prev) = next_files.get(&c.dedup_key)
                        && prev.status == FileStatus::Indexed
                    {
                        delete_by_path_key(&writer, flds, &c.dedup_key);
                    }
                    next_files.insert(c.dedup_key.clone(), entry);
                    dirty = true;
                    skips.binary += 1;
                }
                IndexedFileOutcome::SkippedTooLarge(entry) => {
                    if let Some(prev) = next_files.get(&c.dedup_key)
                        && prev.status == FileStatus::Indexed
                    {
                        delete_by_path_key(&writer, flds, &c.dedup_key);
                    }
                    next_files.insert(c.dedup_key.clone(), entry);
                    dirty = true;
                    skips.too_large += 1;
                }
                IndexedFileOutcome::SkippedUnreadable(detail) => {
                    skips.record_unreadable(c.display.clone(), detail);
                    if let Some(prev) = next_files.get(&c.dedup_key)
                        && prev.status == FileStatus::Indexed
                    {
                        unreadable_kept_old += 1;
                    }
                }
                IndexedFileOutcome::Indexed { passages, entry } => {
                    delete_by_path_key(&writer, flds, &c.dedup_key);
                    add_passages(&writer, flds, &c.dedup_key, &c.display, &passages)?;
                    next_files.insert(c.dedup_key.clone(), entry);
                    updated_files += 1;
                    dirty = true;
                }
            }
        }
        if was_cancelled {
            break;
        }
        done += batch.len();
        if last_heartbeat.elapsed() >= Duration::from_secs(15) {
            touch_during_build(&index_dir);
            last_heartbeat = Instant::now();
        }
        if last_emit.elapsed() >= UPDATE_INTERVAL || done == total_to_index {
            let frac = if total_to_index == 0 { 1.0 } else { done as f64 / total_to_index as f64 };
            report(ctx, format!("Indexing {done}/{total_to_index} files..."), frac);
            last_emit = Instant::now();
        }
    }

    if was_cancelled || cancel.load(Ordering::Relaxed) {
        // Drop uncommitted writer: previously committed index stays intact.
        drop(writer);
        return Ok(DiskSearchResult {
            hits: Vec::new(),
            skips,
            indexed_files: count_indexed(&next_files),
            updated_files: 0,
            removed_files: 0,
            notes,
            cancelled: true,
            no_searchable_terms: false,
        });
    }

    let indexed_files = count_indexed(&next_files);
    if dirty {
        let new_meta = IndexMeta { format_version: INDEX_FORMAT_VERSION, files: next_files };
        writer.commit().map_err(|e| KernelError::new(format!("Could not commit search index: {e}")))?;
        drop(writer);
        save_meta_and_touch(&index_dir, &new_meta)?;
    } else {
        // Only unreadable files failed — do not commit or rewrite meta.json.
        drop(writer);
        touch_on_search(&index_dir);
    }
    drop(_dir_lock);
    if dirty {
        evict_old_indexes(&root, &index_dir, MAX_TOTAL_INDEX_BYTES);
    }

    if unreadable_kept_old > 0 {
        notes.push(format!(
            "Kept previous text for {} unreadable {}.",
            unreadable_kept_old,
            if unreadable_kept_old == 1 { "file" } else { "files" }
        ));
    }

    if indexed_files == 0
        && skips.unsupported == 0
        && skips.binary == 0
        && skips.too_large == 0
        && skips.unreadable > 0
        && let Some((path, reason)) = skips.first_unreadable.clone()
    {
        return Err(KernelError::new(format!("Could not read {path}: {reason}")));
    }

    run_disk_query(idx, flds, cfg, skips, indexed_files, updated_files, removed_files, notes)
}

#[allow(clippy::too_many_arguments)]
fn run_disk_query(
    index: tantivy::Index,
    fields: crate::index_store::Fields,
    cfg: &SearchConfig,
    skips: SkipCounts,
    indexed_files: usize,
    updated_files: usize,
    removed_files: usize,
    notes: Vec<String>,
) -> Result<DiskSearchResult, KernelError> {
    let Some(q) = build_query(&cfg.query, fields.title, fields.body, cfg.language, cfg.match_mode) else {
        return Ok(DiskSearchResult {
            hits: Vec::new(),
            skips,
            indexed_files,
            updated_files,
            removed_files,
            notes,
            cancelled: false,
            no_searchable_terms: true,
        });
    };
    let mut hits = execute_search(&index, fields, q.as_ref(), cfg.max_results)?;
    normalize_scores(&mut hits);
    Ok(DiskSearchResult {
        hits,
        skips,
        indexed_files,
        updated_files,
        removed_files,
        notes,
        cancelled: false,
        no_searchable_terms: false,
    })
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

pub fn compute(
    inputs: &ValueMap,
    ctx: &mut Context,
    force_rebuild: bool,
) -> Result<KernelOutput, KernelError> {
    let cfg = match parse_inputs(inputs)? {
        Parsed::EmptyQuery => {
            report(ctx, "Waiting for query.".into(), 0.0);
            return empty_output();
        }
        Parsed::NoSources => {
            report(ctx, "Connect a folder or documents to search.".into(), 0.0);
            return empty_output();
        }
        Parsed::Ready(cfg) => cfg,
    };

    let cancel = ctx.cancel_flag();
    if cancel.load(Ordering::Relaxed) {
        report(ctx, "Search cancelled.".into(), 0.0);
        return empty_output();
    }

    let mut all_hits = Vec::new();
    let mut notes = Vec::new();
    let mut skip_suffix = None;
    let mut no_searchable_terms = false;
    let mut update_info = None;
    let both_sources = cfg.has_folder_input && cfg.has_docs_input && !cfg.documents.is_empty();

    if cfg.has_folder_input {
        let disk = search_folder_on_disk(&cfg, force_rebuild, &cancel, ctx)?;
        if disk.cancelled {
            report(ctx, "Search cancelled.".into(), 0.0);
            return empty_output();
        }
        all_hits.extend(disk.hits);
        notes.extend(disk.notes);
        skip_suffix = disk.skips.format_suffix();
        no_searchable_terms |= disk.no_searchable_terms;
        if disk.updated_files > 0 || disk.removed_files > 0 {
            update_info = Some(format!(
                "Index updated ({} written, {} removed; {} total).",
                disk.updated_files, disk.removed_files, disk.indexed_files
            ));
        }
    }

    if cfg.has_docs_input && !cfg.documents.is_empty() {
        let Some(ram_hits) = search_documents_in_ram(&cfg.documents, &cfg, &cancel)? else {
            report(ctx, "Search cancelled.".into(), 0.0);
            return empty_output();
        };
        all_hits.extend(ram_hits);
        if !cfg.has_folder_input {
            let (_, fields) = create_ram_index(cfg.language);
            if build_query(&cfg.query, fields.title, fields.body, cfg.language, cfg.match_mode).is_none() {
                no_searchable_terms = true;
            }
        }
    }

    if both_sources {
        notes.push("Folder and documents were ranked separately.".into());
    }

    sort_hits(&mut all_hits);
    all_hits.truncate(cfg.max_results);

    let mut parts = Vec::new();
    if no_searchable_terms && all_hits.is_empty() {
        parts.push("Query has no searchable words.".to_string());
    } else {
        parts.push(format!("Found {}.", plural(all_hits.len(), "passage", "passages")));
    }
    if let Some(info) = update_info {
        parts.push(info);
    }
    parts.extend(notes);
    if let Some(s) = skip_suffix {
        parts.push(s);
    }
    report(ctx, parts.join(" "), 1.0);
    build_output(all_hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_extensions_include_text_and_exclude_binary_docs() {
        assert!(is_supported_text_file(Path::new("notes.md")));
        assert!(is_supported_text_file(Path::new("main.rs")));
        assert!(is_supported_text_file(Path::new("data.csv")));
        assert!(is_supported_text_file(Path::new("index.html")));
        assert!(is_supported_text_file(Path::new("README")));
        assert!(!is_supported_text_file(Path::new("report.pdf")));
        assert!(!is_supported_text_file(Path::new("spec.docx")));
        assert!(!is_supported_text_file(Path::new("photo.png")));
        assert!(!is_supported_text_file(Path::new("archive.zip")));
    }
}

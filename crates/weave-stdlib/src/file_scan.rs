// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Shared native file-walking, glob-filtering, path-cleaning, and encoding /
//! binary-detection helpers used by `FindInFiles` and `DocumentSearch`.

use std::borrow::Cow;
use std::cell::Cell;
use std::fs::File;
use std::io::{self, Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use encoding_rs::{UTF_16BE, UTF_16LE, WINDOWS_1252};
use encoding_rs_io::DecodeReaderBytesBuilder;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use ignore::WalkBuilder;
use weave_core::node::KernelError;
use weave_core::value::Value;

use crate::py;

/// Probe size for BOM and early NUL detection.
pub const PROBE_BYTES: usize = 8192;

/// Compiled glob rules matching both files (including everything under a
/// matching folder) and directories (so excluded folders can be pruned
/// before walking them).
#[derive(Clone, Debug)]
pub struct PatternSet {
    files: GlobSet,
    dirs: GlobSet,
}

impl PatternSet {
    pub fn matches_file(&self, rel: &Path) -> bool {
        let norm = normalize_rel_str(rel);
        self.files.is_match(norm.as_ref())
    }

    pub fn matches_dir(&self, rel: &Path) -> bool {
        let norm = normalize_rel_str(rel);
        self.dirs.is_match(norm.as_ref())
    }
}

/// A deduplicated file candidate discovered during folder walking.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub path: PathBuf,
    pub display: String,
    pub dedup_key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReaderStop {
    None,
    Cancelled,
    Binary,
    InvalidUtf8,
}

/// Streams bytes from `inner` while checking cancellation, NUL bytes (for
/// binary detection), and optionally incremental UTF-8 validity across
/// chunk boundaries.
pub struct CancelReader<R> {
    inner: R,
    cancel: Arc<AtomicBool>,
    check_binary: bool,
    check_utf8: bool,
    stop: Rc<Cell<ReaderStop>>,
    utf8_pending: [u8; 4],
    utf8_pending_len: usize,
}

impl<R: Read> CancelReader<R> {
    pub fn new(
        inner: R,
        cancel: Arc<AtomicBool>,
        check_binary: bool,
        check_utf8: bool,
        stop: Rc<Cell<ReaderStop>>,
    ) -> Self {
        Self { inner, cancel, check_binary, check_utf8, stop, utf8_pending: [0; 4], utf8_pending_len: 0 }
    }

    fn validate_utf8(&mut self, chunk: &[u8]) -> bool {
        let mut rest = chunk;
        if self.utf8_pending_len > 0 {
            let take = (4 - self.utf8_pending_len).min(rest.len());
            let mut combined = [0u8; 8];
            combined[..self.utf8_pending_len].copy_from_slice(&self.utf8_pending[..self.utf8_pending_len]);
            combined[self.utf8_pending_len..self.utf8_pending_len + take].copy_from_slice(&rest[..take]);
            let total = self.utf8_pending_len + take;
            match std::str::from_utf8(&combined[..total]) {
                Ok(_) => {
                    self.utf8_pending_len = 0;
                    rest = &rest[take..];
                }
                Err(e) => {
                    if e.error_len().is_some() {
                        return false;
                    }
                    let valid = e.valid_up_to();
                    if valid == 0 {
                        if total > 3 {
                            return false;
                        }
                        self.utf8_pending[..total].copy_from_slice(&combined[..total]);
                        self.utf8_pending_len = total;
                        return true;
                    }
                    let consumed_from_rest = valid.saturating_sub(self.utf8_pending_len);
                    self.utf8_pending_len = 0;
                    rest = &rest[consumed_from_rest..];
                }
            }
        }
        match std::str::from_utf8(rest) {
            Ok(_) => {
                self.utf8_pending_len = 0;
                true
            }
            Err(e) => {
                if e.error_len().is_some() {
                    false
                } else {
                    let tail = &rest[e.valid_up_to()..];
                    if tail.len() > 3 {
                        return false;
                    }
                    self.utf8_pending[..tail.len()].copy_from_slice(tail);
                    self.utf8_pending_len = tail.len();
                    true
                }
            }
        }
    }
}

impl<R: Read> Read for CancelReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // Use ErrorKind::Other (not Interrupted) so readers do not retry.
        if self.cancel.load(Ordering::Relaxed) {
            self.stop.set(ReaderStop::Cancelled);
            return Err(io::Error::other("search cancelled"));
        }
        let n = self.inner.read(buf)?;
        if n == 0 {
            if self.check_utf8 && self.utf8_pending_len > 0 {
                self.stop.set(ReaderStop::InvalidUtf8);
                return Err(io::Error::other("invalid utf-8"));
            }
            return Ok(0);
        }
        let chunk = &buf[..n];
        if self.check_binary && chunk.contains(&0) {
            self.stop.set(ReaderStop::Binary);
            return Err(io::Error::other("binary file"));
        }
        if self.check_utf8 && !self.validate_utf8(chunk) {
            self.stop.set(ReaderStop::InvalidUtf8);
            return Err(io::Error::other("invalid utf-8"));
        }
        Ok(n)
    }
}

/// Encoding detected from the initial byte probe of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetectedEncoding {
    Utf8 { skip_bom: usize },
    Utf16Le,
    Utf16Be,
    Binary,
}

/// Inspects a file's leading bytes for BOM markers or NUL bytes.
pub fn detect_encoding(probe: &[u8]) -> DetectedEncoding {
    if probe.starts_with(&[0xFF, 0xFE]) {
        DetectedEncoding::Utf16Le
    } else if probe.starts_with(&[0xFE, 0xFF]) {
        DetectedEncoding::Utf16Be
    } else if probe.starts_with(&[0xEF, 0xBB, 0xBF]) {
        if probe[3..].contains(&0) {
            DetectedEncoding::Binary
        } else {
            DetectedEncoding::Utf8 { skip_bom: 3 }
        }
    } else if probe.contains(&0) {
        DetectedEncoding::Binary
    } else {
        DetectedEncoding::Utf8 { skip_bom: 0 }
    }
}

/// Outcome of reading a text file with encoding detection and binary check.
#[derive(Debug)]
pub enum ReadTextOutcome {
    Cancelled,
    Binary,
    TooLarge,
    NotReadable(String),
    Text(String),
}

fn read_all_with_cancel(
    reader: impl Read,
    stop: &Rc<Cell<ReaderStop>>,
    max_bytes: Option<u64>,
) -> Result<String, ReadTextOutcome> {
    let mut reader = reader;
    let mut out = String::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return Ok(out),
            Ok(n) => {
                // Readers return valid UTF-8 after decoding (or validation).
                let text = std::str::from_utf8(&buf[..n])
                    .map_err(|e| ReadTextOutcome::NotReadable(e.to_string()))?;
                if let Some(limit) = max_bytes
                    && (out.len() as u64).saturating_add(n as u64) > limit
                {
                    return Err(ReadTextOutcome::TooLarge);
                }
                out.push_str(text);
            }
            Err(e) => {
                return Err(match stop.get() {
                    ReaderStop::Cancelled => ReadTextOutcome::Cancelled,
                    ReaderStop::Binary => ReadTextOutcome::Binary,
                    ReaderStop::InvalidUtf8 => ReadTextOutcome::NotReadable("invalid utf-8".into()),
                    ReaderStop::None => ReadTextOutcome::NotReadable(e.to_string()),
                });
            }
        }
    }
}

/// Reads a text file into a `String` using the same encoding detection
/// (UTF-8 with/without BOM, UTF-16 LE/BE with BOM, Windows-1252 fallback),
/// NUL-byte binary check, size limit, and cancellation checks as `FindInFiles`.
pub fn read_text_file(path: &Path, max_bytes: Option<u64>, cancel: &Arc<AtomicBool>) -> ReadTextOutcome {
    if cancel.load(Ordering::Relaxed) {
        return ReadTextOutcome::Cancelled;
    }
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return ReadTextOutcome::NotReadable(e.to_string()),
    };
    if let Some(limit) = max_bytes
        && meta.len() > limit
    {
        return ReadTextOutcome::TooLarge;
    }
    if meta.len() == 0 {
        return ReadTextOutcome::Text(String::new());
    }
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) => return ReadTextOutcome::NotReadable(e.to_string()),
    };
    let mut probe_buf = vec![0u8; PROBE_BYTES.min(meta.len() as usize)];
    let probe_len = match file.read(&mut probe_buf) {
        Ok(n) => n,
        Err(e) => return ReadTextOutcome::NotReadable(e.to_string()),
    };
    probe_buf.truncate(probe_len);
    if probe_len == 0 {
        return ReadTextOutcome::Text(String::new());
    }

    match detect_encoding(&probe_buf) {
        DetectedEncoding::Binary => ReadTextOutcome::Binary,
        enc @ (DetectedEncoding::Utf16Le | DetectedEncoding::Utf16Be) => {
            let encoding = if enc == DetectedEncoding::Utf16Le { UTF_16LE } else { UTF_16BE };
            let stop = Rc::new(Cell::new(ReaderStop::None));
            let chained = Cursor::new(probe_buf[2..].to_vec()).chain(file);
            let cancel_reader = CancelReader::new(chained, cancel.clone(), false, false, stop.clone());
            let decoded = DecodeReaderBytesBuilder::new()
                .encoding(Some(encoding))
                .bom_sniffing(false)
                .build(cancel_reader);
            // Decoded UTF-8 can be up to 1.5x larger than UTF-16 bytes; check
            // the raw file size above rather than capping decoded length to `limit`.
            match read_all_with_cancel(decoded, &stop, None) {
                Ok(s) if s.as_bytes().contains(&0) => ReadTextOutcome::Binary,
                Ok(s) => ReadTextOutcome::Text(s),
                Err(outcome) => outcome,
            }
        }
        DetectedEncoding::Utf8 { skip_bom } => {
            let stop = Rc::new(Cell::new(ReaderStop::None));
            let chained = Cursor::new(probe_buf[skip_bom..].to_vec()).chain(file);
            let cancel_reader = CancelReader::new(chained, cancel.clone(), true, true, stop.clone());
            match read_all_bytes_utf8(cancel_reader, &stop, max_bytes) {
                Ok(s) => ReadTextOutcome::Text(s),
                Err(RetryWindows1252) => read_windows_1252(path, cancel),
                Err(outcome) => outcome.into(),
            }
        }
    }
}

enum Utf8ReadErr {
    Stop(ReadTextOutcome),
    RetryWindows1252,
}

use Utf8ReadErr::RetryWindows1252;

impl From<Utf8ReadErr> for ReadTextOutcome {
    fn from(value: Utf8ReadErr) -> Self {
        match value {
            Utf8ReadErr::Stop(o) => o,
            Utf8ReadErr::RetryWindows1252 => ReadTextOutcome::NotReadable("invalid utf-8".into()),
        }
    }
}

fn read_all_bytes_utf8(
    mut reader: impl Read,
    stop: &Rc<Cell<ReaderStop>>,
    max_bytes: Option<u64>,
) -> Result<String, Utf8ReadErr> {
    let mut bytes = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => {
                return String::from_utf8(bytes).map_err(|_| Utf8ReadErr::RetryWindows1252);
            }
            Ok(n) => {
                if let Some(limit) = max_bytes
                    && (bytes.len() as u64).saturating_add(n as u64) > limit
                {
                    return Err(Utf8ReadErr::Stop(ReadTextOutcome::TooLarge));
                }
                bytes.extend_from_slice(&buf[..n]);
            }
            Err(e) => {
                return Err(match stop.get() {
                    ReaderStop::Cancelled => Utf8ReadErr::Stop(ReadTextOutcome::Cancelled),
                    ReaderStop::Binary => Utf8ReadErr::Stop(ReadTextOutcome::Binary),
                    ReaderStop::InvalidUtf8 => Utf8ReadErr::RetryWindows1252,
                    ReaderStop::None => Utf8ReadErr::Stop(ReadTextOutcome::NotReadable(e.to_string())),
                });
            }
        }
    }
}

fn read_windows_1252(path: &Path, cancel: &Arc<AtomicBool>) -> ReadTextOutcome {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) => return ReadTextOutcome::NotReadable(e.to_string()),
    };
    let stop = Rc::new(Cell::new(ReaderStop::None));
    let cancel_reader = CancelReader::new(file, cancel.clone(), true, false, stop.clone());
    let decoded =
        DecodeReaderBytesBuilder::new().encoding(Some(WINDOWS_1252)).bom_sniffing(false).build(cancel_reader);
    // Windows-1252 bytes above 0x7F expand to 2-3 UTF-8 bytes; raw size was already checked.
    match read_all_with_cancel(decoded, &stop, None) {
        Ok(s) if s.as_bytes().contains(&0) => ReadTextOutcome::Binary,
        Ok(s) => ReadTextOutcome::Text(s),
        Err(outcome) => outcome,
    }
}

/// Lexically cleans a path to an absolute path with the OS separator,
/// collapsing `.` and `..` without following symbolic links.
pub fn clean_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|cwd| cwd.join(path)).unwrap_or_else(|_| path.to_path_buf())
    };
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

pub fn path_dedup_key(cleaned: &Path) -> String {
    let s = cleaned.to_string_lossy();
    #[cfg(windows)]
    {
        s.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        s.into_owned()
    }
}

pub fn normalize_rel_str(rel: &Path) -> Cow<'_, str> {
    let raw = rel.to_string_lossy();
    if raw.contains('\\') { Cow::Owned(raw.replace('\\', "/")) } else { raw }
}

/// Splits a pattern list on commas outside `{}` brace groups and `[]`
/// character classes.
pub fn split_pattern_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut brace_depth = 0usize;
    let mut in_bracket = false;
    let mut bracket_just_opened = false;
    let mut bracket_negated = false;
    let mut escaped = false;

    for ch in raw.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' => {
                cur.push(ch);
                if !cfg!(windows) {
                    escaped = true;
                }
            }
            '[' if !in_bracket => {
                in_bracket = true;
                bracket_just_opened = true;
                bracket_negated = false;
                cur.push(ch);
            }
            '!' | '^' if in_bracket && bracket_just_opened && !bracket_negated => {
                bracket_negated = true;
                cur.push(ch);
            }
            ']' if in_bracket && !bracket_just_opened => {
                in_bracket = false;
                cur.push(ch);
            }
            '{' if !in_bracket => {
                brace_depth += 1;
                cur.push(ch);
            }
            '}' if !in_bracket => {
                brace_depth = brace_depth.saturating_sub(1);
                cur.push(ch);
            }
            ',' if !in_bracket && brace_depth == 0 => {
                let trimmed = cur.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_string());
                }
                cur.clear();
            }
            _ => {
                if in_bracket {
                    bracket_just_opened = false;
                }
                cur.push(ch);
            }
        }
        if in_bracket && ch != '[' && ch != '!' && ch != '^' {
            bracket_just_opened = false;
        }
    }
    let trimmed = cur.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
    out
}

fn add_glob(builder: &mut GlobSetBuilder, pat: &str, label: &str, orig: &str) -> Result<(), KernelError> {
    let glob =
        GlobBuilder::new(pat).case_insensitive(cfg!(windows)).literal_separator(true).build().map_err(
            |e| {
                KernelError::new(format!(
                    "Invalid {label} pattern '{}': {e}",
                    py::shorten_text(orig, py::MAX_QUOTED_CHARS)
                ))
            },
        )?;
    builder.add(glob);
    Ok(())
}

pub fn parse_glob_list(raw: &str, label: &str) -> Result<Option<PatternSet>, KernelError> {
    let parts = split_pattern_list(raw);
    if parts.is_empty() {
        return Ok(None);
    }
    let mut files = GlobSetBuilder::new();
    let mut dirs = GlobSetBuilder::new();
    let mut added = 0usize;

    for orig in &parts {
        let mut pat = orig.replace('\\', "/");
        while let Some(rest) = pat.strip_prefix("./") {
            pat = rest.to_string();
        }
        let dir_only = pat.ends_with('/');
        let pat = pat.trim_end_matches('/');
        let had_leading_slash = pat.starts_with('/');
        let pat = pat.trim_start_matches('/');
        if pat.is_empty() {
            continue;
        }
        let anchored = had_leading_slash || pat.contains('/');
        added += 1;

        if anchored {
            add_glob(&mut dirs, pat, label, orig)?;
            if !dir_only {
                add_glob(&mut files, pat, label, orig)?;
            }
            add_glob(&mut files, &format!("{pat}/**"), label, orig)?;
        } else {
            add_glob(&mut dirs, pat, label, orig)?;
            add_glob(&mut dirs, &format!("**/{pat}"), label, orig)?;
            if !dir_only {
                add_glob(&mut files, pat, label, orig)?;
                add_glob(&mut files, &format!("**/{pat}"), label, orig)?;
            }
            add_glob(&mut files, &format!("{pat}/**"), label, orig)?;
            add_glob(&mut files, &format!("**/{pat}/**"), label, orig)?;
        }
    }

    if added == 0 {
        return Ok(None);
    }
    Ok(Some(PatternSet {
        files: files.build().map_err(|e| KernelError::new(format!("Invalid {label} patterns: {e}")))?,
        dirs: dirs.build().map_err(|e| KernelError::new(format!("Invalid {label} patterns: {e}")))?,
    }))
}

pub fn passes_filters(rel: &Path, include: Option<&PatternSet>, exclude: Option<&PatternSet>) -> bool {
    if let Some(inc) = include
        && !inc.matches_file(rel)
    {
        return false;
    }
    if let Some(exc) = exclude
        && exc.matches_file(rel)
    {
        return false;
    }
    true
}

pub fn coerce_paths(v: &Value) -> Vec<String> {
    match v {
        Value::None => Vec::new(),
        Value::List(list) => list
            .iter()
            .map(|item| match item {
                Value::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
                other => py::str(other),
            })
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        Value::Bytes(b) => {
            let s = String::from_utf8_lossy(b).trim().to_string();
            if s.is_empty() { Vec::new() } else { vec![s] }
        }
        other => {
            let s = py::str(other).trim().to_string();
            if s.is_empty() { Vec::new() } else { vec![s] }
        }
    }
}

pub fn extract_walk_error(err: &ignore::Error) -> (String, String) {
    match err {
        ignore::Error::WithPath { path, err } => {
            (clean_path(path).to_string_lossy().into_owned(), err.to_string())
        }
        ignore::Error::WithDepth { err, .. } => extract_walk_error(err),
        other => ("(folder walk)".to_string(), other.to_string()),
    }
}

/// Options controlling how [`collect_candidates`] walks folders and filters files.
pub struct ScanOptions<'a> {
    pub direct_files: &'a [PathBuf],
    pub folders: &'a [PathBuf],
    pub include: Option<&'a PatternSet>,
    pub exclude: Option<&'a PatternSet>,
    pub subfolders: bool,
    pub respect_gitignore: bool,
    pub input_unreadable: &'a [(String, String)],
}

/// Walks direct files and folders with `ignore::WalkBuilder`, never following
/// symbolic links, optionally descending into subfolders and respecting
/// `.gitignore` and hidden-file rules. Returns sorted, deduplicated
/// `(candidates, unreadable, cancelled)`.
pub fn collect_candidates(
    opts: &ScanOptions<'_>,
    cancel: &Arc<AtomicBool>,
) -> (Vec<Candidate>, Vec<(String, String)>, bool) {
    let mut candidates = Vec::new();
    let mut walk_unreadable = opts.input_unreadable.to_vec();

    for path in opts.direct_files {
        if cancel.load(Ordering::Relaxed) {
            return (candidates, walk_unreadable, true);
        }
        let cleaned = clean_path(path);
        let rel = cleaned.file_name().map(PathBuf::from).unwrap_or_else(|| cleaned.clone());
        if passes_filters(&rel, opts.include, opts.exclude) {
            let display = cleaned.to_string_lossy().into_owned();
            let dedup_key = path_dedup_key(&cleaned);
            candidates.push(Candidate { path: cleaned, display, dedup_key });
        }
    }

    for root in opts.folders {
        if cancel.load(Ordering::Relaxed) {
            return (candidates, walk_unreadable, true);
        }
        let root_clean = clean_path(root);
        let exclude_for_walk = opts.exclude.cloned();
        let root_for_filter = root_clean.clone();
        let mut wb = WalkBuilder::new(&root_clean);
        wb.follow_links(false)
            .max_depth(if opts.subfolders { None } else { Some(1) })
            .hidden(opts.respect_gitignore)
            .git_ignore(opts.respect_gitignore)
            .git_global(opts.respect_gitignore)
            .git_exclude(opts.respect_gitignore)
            .ignore(opts.respect_gitignore)
            .parents(opts.respect_gitignore)
            .require_git(false);
        if let Some(exc) = exclude_for_walk {
            wb.filter_entry(move |entry| {
                if entry.depth() == 0 {
                    return true;
                }
                if entry.file_type().is_some_and(|ft| ft.is_dir()) {
                    let rel = entry.path().strip_prefix(&root_for_filter).unwrap_or(entry.path());
                    return !exc.matches_dir(rel);
                }
                true
            });
        }
        for result in wb.build() {
            if cancel.load(Ordering::Relaxed) {
                return (candidates, walk_unreadable, true);
            }
            match result {
                Ok(dent) => {
                    let Some(ft) = dent.file_type() else { continue };
                    if ft.is_symlink() || !ft.is_file() {
                        continue;
                    }
                    let cleaned = clean_path(dent.path());
                    let rel = cleaned.strip_prefix(&root_clean).unwrap_or(&cleaned).to_path_buf();
                    if passes_filters(&rel, opts.include, opts.exclude) {
                        let display = cleaned.to_string_lossy().into_owned();
                        let dedup_key = path_dedup_key(&cleaned);
                        candidates.push(Candidate { path: cleaned, display, dedup_key });
                    }
                }
                Err(err) => {
                    walk_unreadable.push(extract_walk_error(&err));
                }
            }
        }
    }

    candidates.sort_by(|a, b| a.dedup_key.cmp(&b.dedup_key).then_with(|| a.display.cmp(&b.display)));
    candidates.dedup_by(|a, b| a.dedup_key == b.dedup_key);
    walk_unreadable.sort_by(|a, b| a.0.cmp(&b.0));
    walk_unreadable.dedup_by(|a, b| a.0 == b.0);
    (candidates, walk_unreadable, false)
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn utf8_validator_handles_split_multibyte_chars() {
        let text = "äöü café 日本語 € end".as_bytes();
        for chunk_size in 1..=5 {
            let stop = Rc::new(Cell::new(ReaderStop::None));
            let mut r = CancelReader::new(
                Cursor::new(text.to_vec()),
                Arc::new(AtomicBool::new(false)),
                true,
                true,
                stop.clone(),
            );
            let mut buf = vec![0u8; chunk_size];
            let mut collected = Vec::new();
            loop {
                let n = r.read(&mut buf).expect("valid utf-8 must succeed");
                if n == 0 {
                    break;
                }
                collected.extend_from_slice(&buf[..n]);
            }
            assert_eq!(collected, text);
            assert_eq!(stop.get(), ReaderStop::None);
        }
    }

    #[test]
    fn utf8_validator_rejects_windows_1252_umlaut() {
        let data = b"caf\xe9 \xfcber";
        let stop = Rc::new(Cell::new(ReaderStop::None));
        let mut r = CancelReader::new(
            Cursor::new(data.to_vec()),
            Arc::new(AtomicBool::new(false)),
            true,
            true,
            stop.clone(),
        );
        let mut buf = [0u8; 4];
        let mut saw_err = false;
        loop {
            match r.read(&mut buf) {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => {
                    saw_err = true;
                    break;
                }
            }
        }
        assert!(saw_err);
        assert_eq!(stop.get(), ReaderStop::InvalidUtf8);
    }

    #[test]
    fn split_patterns_preserves_braces_and_brackets() {
        assert_eq!(split_pattern_list("*.{rs,js}, src/[,], *.md"), vec!["*.{rs,js}", "src/[,]", "*.md"]);
    }
}

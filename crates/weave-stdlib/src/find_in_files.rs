// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `FindInFiles`: search files and folders using ripgrep's libraries
//! (`ignore`, `globset`, `grep-searcher`, `grep-regex`, `grep-matcher`).
//!
//! Runs inside the engine's thread budget ([`weave_core::budget::pool`]) with
//! deterministic output order (by path, then line, then column) and a
//! deterministic cutoff when `max_matches` is reached. On `wasm32`, returns an
//! error because filesystem walking and parallel search are not available.

use std::sync::Arc;

use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput};
use weave_core::value::ValueMap;

use crate::files::ExecuteOn;

/// `FindInFiles` kernel.
#[derive(Default)]
pub struct FindInFiles;

impl Kernel for FindInFiles {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            native::compute(inputs, ctx)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (inputs, ctx);
            Err(KernelError::new("Find in Files is not available on wasm32."))
        }
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(ExecuteOn("search_btn")))
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::cell::Cell;
    use std::collections::BTreeSet;
    use std::fs::File;
    use std::io::{self, Cursor, Read};
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use encoding_rs::{UTF_16BE, UTF_16LE, WINDOWS_1252};
    use encoding_rs_io::DecodeReaderBytesBuilder;
    use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
    use grep_matcher::{LineTerminator, Matcher};
    use grep_regex::{RegexMatcher, RegexMatcherBuilder};
    use grep_searcher::{BinaryDetection, SearcherBuilder, Sink, SinkContext, SinkFinish, SinkMatch};
    use ignore::WalkBuilder;
    use rayon::prelude::*;
    use weave_core::budget;
    use weave_core::node::{Context, KernelError, KernelOutput};
    use weave_core::value::{Value, ValueMap};

    use crate::{get, out, py};

    /// Minimum interval between live progress/status updates.
    const UPDATE_INTERVAL: Duration = Duration::from_millis(50);
    /// Probe size for BOM and early NUL detection.
    const PROBE_BYTES: usize = 8192;
    /// Maximum characters kept in a single line snippet (match or passage).
    const MAX_LINE_SNIPPET_CHARS: usize = 300;
    /// Maximum characters kept in the `match` field of a hit dictionary.
    const MAX_MATCH_CHARS: usize = 512;
    /// Maximum unreadable file paths listed in `summary.unreadable_files`.
    const MAX_UNREADABLE_LISTED: usize = 500;
    /// Compiled regex and DFA size limits (10 MiB each), matching regex defaults.
    const REGEX_SIZE_LIMIT: usize = 10 * (1 << 20);
    /// Default match limit when omitted.
    const DEFAULT_MAX_MATCHES: usize = 1000;
    /// Default context lines before and after each match.
    const DEFAULT_CONTEXT: usize = 2;
    /// Default max file size in MiB (`0.0` means unlimited).
    const DEFAULT_MAX_FILE_SIZE_MB: f64 = 16.0;
    /// Ellipsis marker inserted where a long line or match is cut.
    const CUT_MARKER: &str = "...";

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum SearchMode {
        Text,
        Regex,
    }

    struct SearchConfig {
        query: String,
        mode: SearchMode,
        match_case: bool,
        whole_word: bool,
        include: Option<GlobSet>,
        exclude: Option<GlobSet>,
        respect_gitignore: bool,
        context_before: usize,
        context_after: usize,
        max_matches: usize,
        max_file_size_bytes: Option<u64>,
        direct_files: Vec<PathBuf>,
        folders: Vec<PathBuf>,
    }

    enum ParsedInputs {
        EmptyQuery,
        Ready(SearchConfig),
    }

    #[derive(Clone, Debug)]
    struct Candidate {
        path: PathBuf,
        display: String,
        rel: PathBuf,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum SkipReason {
        Binary,
        TooLarge,
        NotReadable,
    }

    #[derive(Clone, Debug)]
    struct Hit {
        file: String,
        line: u64,
        column: usize,
        text: String,
        matched: String,
    }

    #[derive(Clone, Debug)]
    struct PassageLine {
        line: u64,
        text: String,
    }

    #[derive(Debug)]
    enum FileOutcome {
        Cancelled,
        Skipped { reason: SkipReason, path: String },
        Searched { hits: Vec<Hit>, passage_lines: Vec<PassageLine> },
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ReaderStop {
        None,
        Cancelled,
        Binary,
        InvalidUtf8,
    }

    /// Streams bytes from `inner` while checking cancellation, NUL bytes (for
    /// binary detection), and optionally incremental UTF-8 validity across
    /// chunk boundaries.
    struct CancelReader<R> {
        inner: R,
        cancel: Arc<AtomicBool>,
        check_binary: bool,
        check_utf8: bool,
        stop: Rc<Cell<ReaderStop>>,
        utf8_pending: [u8; 4],
        utf8_pending_len: usize,
    }

    impl<R: Read> CancelReader<R> {
        fn new(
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
                combined[..self.utf8_pending_len]
                    .copy_from_slice(&self.utf8_pending[..self.utf8_pending_len]);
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
                            // Still incomplete after appending all available bytes.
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

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum DetectedEncoding {
        Utf8 { skip_bom: usize },
        Utf16Le,
        Utf16Be,
        Binary,
    }

    fn detect_encoding(probe: &[u8]) -> DetectedEncoding {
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

    fn strip_line_ending(bytes: &[u8]) -> &[u8] {
        let mut end = bytes.len();
        if end > 0 && bytes[end - 1] == b'\n' {
            end -= 1;
        }
        if end > 0 && bytes[end - 1] == b'\r' {
            end -= 1;
        }
        &bytes[..end]
    }

    fn truncate_chars(text: &str, max_chars: usize) -> String {
        if text.len() <= max_chars {
            return text.to_string();
        }
        let mut iter = text.char_indices();
        match iter.nth(max_chars) {
            None => text.to_string(),
            Some((byte_idx, _)) => {
                let mut out = String::with_capacity(byte_idx + CUT_MARKER.len());
                out.push_str(&text[..byte_idx]);
                out.push_str(CUT_MARKER);
                out
            }
        }
    }

    fn byte_to_char_floor(text: &str, byte_offset: usize) -> usize {
        let clamped = byte_offset.min(text.len());
        text[..clamped].chars().count()
    }

    fn slice_chars(text: &str, start_char: usize, end_char: usize) -> &str {
        if start_char >= end_char {
            return "";
        }
        let mut start_byte = text.len();
        let mut end_byte = text.len();
        for (idx, (b, _)) in text.char_indices().enumerate() {
            if idx == start_char {
                start_byte = b;
            }
            if idx == end_char {
                end_byte = b;
                break;
            }
        }
        if start_byte > end_byte { "" } else { &text[start_byte..end_byte] }
    }

    /// Cuts a very long line around `[match_start, match_end)` (byte offsets)
    /// and marks each cut side with `...`.
    pub(crate) fn snippet_around_match(
        line: &str,
        match_start: usize,
        match_end: usize,
        max_chars: usize,
    ) -> String {
        if line.len() <= max_chars {
            return line.to_string();
        }
        let total = line.chars().count();
        if total <= max_chars {
            return line.to_string();
        }
        let m_start = byte_to_char_floor(line, match_start).min(total);
        let m_end = byte_to_char_floor(line, match_end).max(m_start).min(total);
        let m_len = m_end - m_start;

        let (win_start, win_end) = if m_len >= max_chars {
            (m_start, (m_start + max_chars).min(total))
        } else {
            let extra = max_chars - m_len;
            let left = extra / 2;
            let right = extra - left;
            let mut s = m_start.saturating_sub(left);
            let mut e = (m_end + right).min(total);
            if e - s < max_chars {
                if s == 0 {
                    e = max_chars.min(total);
                } else if e == total {
                    s = total.saturating_sub(max_chars);
                }
            }
            (s, e)
        };

        let mut out = String::with_capacity((win_end - win_start).saturating_mul(2) + CUT_MARKER.len() * 2);
        if win_start > 0 {
            out.push_str(CUT_MARKER);
        }
        out.push_str(slice_chars(line, win_start, win_end));
        if win_end < total {
            out.push_str(CUT_MARKER);
        }
        out
    }

    struct CollectSink<'a> {
        file: &'a str,
        matcher: &'a RegexMatcher,
        per_file_limit: usize,
        hits: Vec<Hit>,
        passage_lines: Vec<PassageLine>,
        saw_binary: bool,
    }

    impl<'a> CollectSink<'a> {
        fn new(file: &'a str, matcher: &'a RegexMatcher, per_file_limit: usize) -> Self {
            Self {
                file,
                matcher,
                per_file_limit,
                hits: Vec::new(),
                passage_lines: Vec::new(),
                saw_binary: false,
            }
        }

        fn push_passage_line(&mut self, line: u64, text: String) {
            if let Some(last) = self.passage_lines.last()
                && last.line == line
            {
                return;
            }
            self.passage_lines.push(PassageLine { line, text });
        }
    }

    impl Sink for CollectSink<'_> {
        type Error = io::Error;

        fn matched(
            &mut self,
            _searcher: &grep_searcher::Searcher,
            mat: &SinkMatch<'_>,
        ) -> Result<bool, Self::Error> {
            let line_num = mat.line_number().unwrap_or(0);
            let raw = strip_line_ending(mat.bytes());
            let line_cow = String::from_utf8_lossy(raw);
            let line_str = line_cow.as_ref();

            let mut first_span: Option<(usize, usize)> = None;
            let _ = self.matcher.find_iter(raw, |m| {
                if self.hits.len() >= self.per_file_limit {
                    return false;
                }
                let (ms, me) = (m.start(), m.end());
                if first_span.is_none() {
                    first_span = Some((ms, me));
                }
                let col = byte_to_char_floor(line_str, ms) + 1;
                let matched_slice =
                    slice_chars(line_str, byte_to_char_floor(line_str, ms), byte_to_char_floor(line_str, me));
                self.hits.push(Hit {
                    file: self.file.to_string(),
                    line: line_num,
                    column: col,
                    text: snippet_around_match(line_str, ms, me, MAX_LINE_SNIPPET_CHARS),
                    matched: truncate_chars(matched_slice, MAX_MATCH_CHARS),
                });
                true
            });

            if let Some((ms, me)) = first_span {
                self.push_passage_line(
                    line_num,
                    snippet_around_match(line_str, ms, me, MAX_LINE_SNIPPET_CHARS),
                );
            } else {
                self.push_passage_line(line_num, truncate_chars(line_str, MAX_LINE_SNIPPET_CHARS));
            }
            Ok(self.hits.len() < self.per_file_limit)
        }

        fn context(
            &mut self,
            _searcher: &grep_searcher::Searcher,
            ctx: &SinkContext<'_>,
        ) -> Result<bool, Self::Error> {
            let line_num = ctx.line_number().unwrap_or(0);
            let raw = strip_line_ending(ctx.bytes());
            let line_cow = String::from_utf8_lossy(raw);
            self.push_passage_line(line_num, truncate_chars(line_cow.as_ref(), MAX_LINE_SNIPPET_CHARS));
            Ok(true)
        }

        fn finish(
            &mut self,
            _searcher: &grep_searcher::Searcher,
            finish: &SinkFinish,
        ) -> Result<(), Self::Error> {
            self.saw_binary = finish.binary_byte_offset().is_some();
            Ok(())
        }
    }

    fn run_search_reader<R: Read>(
        reader: R,
        file: &str,
        matcher: &RegexMatcher,
        context_before: usize,
        context_after: usize,
        per_file_limit: usize,
        binary_quit: bool,
    ) -> io::Result<(Vec<Hit>, Vec<PassageLine>, bool)> {
        let mut searcher = SearcherBuilder::new()
            .binary_detection(if binary_quit {
                BinaryDetection::quit(b'\x00')
            } else {
                BinaryDetection::none()
            })
            .line_terminator(LineTerminator::crlf())
            .line_number(true)
            .before_context(context_before)
            .after_context(context_after)
            .build();
        let mut sink = CollectSink::new(file, matcher, per_file_limit);
        let res = searcher.search_reader(matcher, reader, &mut sink);
        match res {
            Ok(()) => Ok((sink.hits, sink.passage_lines, sink.saw_binary)),
            Err(e) => Err(e),
        }
    }

    fn search_file(
        candidate: &Candidate,
        matcher: &RegexMatcher,
        cfg: &SearchConfig,
        cancel: &Arc<AtomicBool>,
    ) -> FileOutcome {
        if cancel.load(Ordering::Relaxed) {
            return FileOutcome::Cancelled;
        }
        let meta = match std::fs::metadata(&candidate.path) {
            Ok(m) => m,
            Err(_) => {
                return FileOutcome::Skipped {
                    reason: SkipReason::NotReadable,
                    path: candidate.display.clone(),
                };
            }
        };
        if let Some(limit) = cfg.max_file_size_bytes
            && meta.len() > limit
        {
            return FileOutcome::Skipped { reason: SkipReason::TooLarge, path: candidate.display.clone() };
        }
        if meta.len() == 0 {
            return FileOutcome::Searched { hits: Vec::new(), passage_lines: Vec::new() };
        }

        let mut file = match File::open(&candidate.path) {
            Ok(f) => f,
            Err(_) => {
                return FileOutcome::Skipped {
                    reason: SkipReason::NotReadable,
                    path: candidate.display.clone(),
                };
            }
        };
        let mut probe_buf = vec![0u8; PROBE_BYTES.min(meta.len() as usize)];
        let probe_len = match file.read(&mut probe_buf) {
            Ok(n) => n,
            Err(_) => {
                return FileOutcome::Skipped {
                    reason: SkipReason::NotReadable,
                    path: candidate.display.clone(),
                };
            }
        };
        probe_buf.truncate(probe_len);
        if probe_len == 0 {
            return FileOutcome::Searched { hits: Vec::new(), passage_lines: Vec::new() };
        }

        match detect_encoding(&probe_buf) {
            DetectedEncoding::Binary => {
                FileOutcome::Skipped { reason: SkipReason::Binary, path: candidate.display.clone() }
            }
            enc @ (DetectedEncoding::Utf16Le | DetectedEncoding::Utf16Be) => {
                let encoding = if enc == DetectedEncoding::Utf16Le { UTF_16LE } else { UTF_16BE };
                let stop = Rc::new(Cell::new(ReaderStop::None));
                let chained = Cursor::new(probe_buf[2..].to_vec()).chain(file);
                let cancel_reader = CancelReader::new(chained, cancel.clone(), false, false, stop.clone());
                let decoded = DecodeReaderBytesBuilder::new()
                    .encoding(Some(encoding))
                    .bom_sniffing(false)
                    .build(cancel_reader);
                match run_search_reader(
                    decoded,
                    &candidate.display,
                    matcher,
                    cfg.context_before,
                    cfg.context_after,
                    cfg.max_matches,
                    true,
                ) {
                    Ok((_, _, true)) => {
                        FileOutcome::Skipped { reason: SkipReason::Binary, path: candidate.display.clone() }
                    }
                    Ok((hits, passage_lines, false)) => FileOutcome::Searched { hits, passage_lines },
                    Err(_) if stop.get() == ReaderStop::Cancelled => FileOutcome::Cancelled,
                    Err(_) => FileOutcome::Skipped {
                        reason: SkipReason::NotReadable,
                        path: candidate.display.clone(),
                    },
                }
            }
            DetectedEncoding::Utf8 { skip_bom } => {
                let stop = Rc::new(Cell::new(ReaderStop::None));
                let chained = Cursor::new(probe_buf[skip_bom..].to_vec()).chain(file);
                let cancel_reader = CancelReader::new(chained, cancel.clone(), true, true, stop.clone());
                match run_search_reader(
                    cancel_reader,
                    &candidate.display,
                    matcher,
                    cfg.context_before,
                    cfg.context_after,
                    cfg.max_matches,
                    true,
                ) {
                    Ok((_, _, true)) => {
                        FileOutcome::Skipped { reason: SkipReason::Binary, path: candidate.display.clone() }
                    }
                    Ok((hits, passage_lines, false)) => FileOutcome::Searched { hits, passage_lines },
                    Err(_) => match stop.get() {
                        ReaderStop::Cancelled => FileOutcome::Cancelled,
                        ReaderStop::Binary => FileOutcome::Skipped {
                            reason: SkipReason::Binary,
                            path: candidate.display.clone(),
                        },
                        ReaderStop::InvalidUtf8 => search_windows_1252(candidate, matcher, cfg, cancel),
                        ReaderStop::None => FileOutcome::Skipped {
                            reason: SkipReason::NotReadable,
                            path: candidate.display.clone(),
                        },
                    },
                }
            }
        }
    }

    fn search_windows_1252(
        candidate: &Candidate,
        matcher: &RegexMatcher,
        cfg: &SearchConfig,
        cancel: &Arc<AtomicBool>,
    ) -> FileOutcome {
        let file = match File::open(&candidate.path) {
            Ok(f) => f,
            Err(_) => {
                return FileOutcome::Skipped {
                    reason: SkipReason::NotReadable,
                    path: candidate.display.clone(),
                };
            }
        };
        let stop = Rc::new(Cell::new(ReaderStop::None));
        let cancel_reader = CancelReader::new(file, cancel.clone(), true, false, stop.clone());
        let decoded = DecodeReaderBytesBuilder::new()
            .encoding(Some(WINDOWS_1252))
            .bom_sniffing(false)
            .build(cancel_reader);
        match run_search_reader(
            decoded,
            &candidate.display,
            matcher,
            cfg.context_before,
            cfg.context_after,
            cfg.max_matches,
            true,
        ) {
            Ok((_, _, true)) => {
                FileOutcome::Skipped { reason: SkipReason::Binary, path: candidate.display.clone() }
            }
            Ok((hits, passage_lines, false)) => FileOutcome::Searched { hits, passage_lines },
            Err(_) => match stop.get() {
                ReaderStop::Cancelled => FileOutcome::Cancelled,
                ReaderStop::Binary => {
                    FileOutcome::Skipped { reason: SkipReason::Binary, path: candidate.display.clone() }
                }
                _ => {
                    FileOutcome::Skipped { reason: SkipReason::NotReadable, path: candidate.display.clone() }
                }
            },
        }
    }

    /// Merges adjacent or overlapping context lines into passages.
    fn merge_passages(lines: &[PassageLine]) -> Vec<String> {
        let mut passages = Vec::new();
        let mut current: Vec<&str> = Vec::new();
        let mut last_line: Option<u64> = None;

        for pl in lines {
            if last_line == Some(pl.line) {
                continue;
            }
            if let Some(prev) = last_line
                && pl.line > prev + 1
            {
                passages.push(current.join("\n"));
                current.clear();
            }
            current.push(&pl.text);
            last_line = Some(pl.line);
        }
        if !current.is_empty() {
            passages.push(current.join("\n"));
        }
        passages
    }

    /// Filters a file's passage lines to only those within context of `kept_hits`
    /// (used when `max_matches` truncates hits inside a file).
    fn filter_passages_for_hits(
        passage_lines: &[PassageLine],
        kept_hits: &[Hit],
        before: usize,
        after: usize,
    ) -> Vec<PassageLine> {
        let before = before as u64;
        let after = after as u64;
        passage_lines
            .iter()
            .filter(|pl| {
                kept_hits.iter().any(|h| {
                    pl.line >= h.line.saturating_sub(before) && pl.line <= h.line.saturating_add(after)
                })
            })
            .cloned()
            .collect()
    }

    fn matches_globs(set: &GlobSet, rel: &Path, path: &Path) -> bool {
        if set.is_match(rel) {
            return true;
        }
        path.file_name().is_some_and(|n| set.is_match(n))
    }

    fn passes_filters(candidate: &Candidate, cfg: &SearchConfig) -> bool {
        if let Some(inc) = &cfg.include
            && !matches_globs(inc, &candidate.rel, &candidate.path)
        {
            return false;
        }
        if let Some(exc) = &cfg.exclude
            && matches_globs(exc, &candidate.rel, &candidate.path)
        {
            return false;
        }
        true
    }

    fn parse_glob_list(raw: &str, label: &str) -> Result<Option<GlobSet>, KernelError> {
        let parts: Vec<&str> = raw.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            return Ok(None);
        }
        let mut builder = GlobSetBuilder::new();
        for pat in parts {
            let glob = GlobBuilder::new(pat)
                .case_insensitive(cfg!(windows))
                .literal_separator(false)
                .build()
                .map_err(|e| KernelError::new(format!("Invalid {label} pattern '{pat}': {e}")))?;
            builder.add(glob);
        }
        let set = builder.build().map_err(|e| KernelError::new(format!("Invalid {label} patterns: {e}")))?;
        Ok(Some(set))
    }

    fn coerce_paths(v: &Value) -> Vec<String> {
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

    fn bool_param(inputs: &ValueMap, name: &str, default: bool) -> bool {
        match get(inputs, name) {
            Value::None => default,
            v => py::truthy(v),
        }
    }

    fn int_param(inputs: &ValueMap, name: &str, default: i64) -> Result<i64, KernelError> {
        match get(inputs, name) {
            Value::None => Ok(default),
            v => py::int(v).map_err(|e| KernelError::new(format!("{name}: {e}"))),
        }
    }

    fn float_param(inputs: &ValueMap, name: &str, default: f64) -> Result<f64, KernelError> {
        match get(inputs, name) {
            Value::None => Ok(default),
            v => py::float(v).map_err(|e| KernelError::new(format!("{name}: {e}"))),
        }
    }

    fn parse_inputs(inputs: &ValueMap) -> Result<ParsedInputs, KernelError> {
        let raw_query = get(inputs, "query");
        let query = match raw_query {
            Value::None => String::new(),
            Value::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
            other => py::str(other),
        };
        if query.is_empty() {
            return Ok(ParsedInputs::EmptyQuery);
        }

        let mode_raw = match get(inputs, "mode") {
            Value::None => "text".to_string(),
            v => py::str(v).trim().to_ascii_lowercase(),
        };
        let mode = match mode_raw.as_str() {
            "text" | "" => SearchMode::Text,
            "regex" => SearchMode::Regex,
            other => {
                return Err(KernelError::new(format!(
                    "Unknown search mode '{other}'. Expected 'text' or 'regex'."
                )));
            }
        };

        let match_case = bool_param(inputs, "match_case", false);
        let whole_word = bool_param(inputs, "whole_word", false);
        let respect_gitignore = bool_param(inputs, "respect_gitignore", true);

        let include_raw = match get(inputs, "include_patterns") {
            Value::None => String::new(),
            v => py::str(v),
        };
        let exclude_raw = match get(inputs, "exclude_patterns") {
            Value::None => String::new(),
            v => py::str(v),
        };
        let include = parse_glob_list(&include_raw, "include")?;
        let exclude = parse_glob_list(&exclude_raw, "exclude")?;

        let context_before_i = int_param(inputs, "context_before", DEFAULT_CONTEXT as i64)?;
        if context_before_i < 0 {
            return Err(KernelError::new(format!(
                "context_before must be 0 or greater, got {context_before_i}."
            )));
        }
        let context_after_i = int_param(inputs, "context_after", DEFAULT_CONTEXT as i64)?;
        if context_after_i < 0 {
            return Err(KernelError::new(format!(
                "context_after must be 0 or greater, got {context_after_i}."
            )));
        }
        let max_matches_i = int_param(inputs, "max_matches", DEFAULT_MAX_MATCHES as i64)?;
        if max_matches_i < 1 {
            return Err(KernelError::new(format!("max_matches must be at least 1, got {max_matches_i}.")));
        }
        let max_file_size_mb = float_param(inputs, "max_file_size_mb", DEFAULT_MAX_FILE_SIZE_MB)?;
        if !max_file_size_mb.is_finite() || max_file_size_mb < 0.0 {
            return Err(KernelError::new(format!(
                "max_file_size_mb must be a finite number of 0 or greater, got {max_file_size_mb}."
            )));
        }
        let max_file_size_bytes = if max_file_size_mb == 0.0 {
            None
        } else {
            let scaled = max_file_size_mb * 1_048_576.0;
            Some(if scaled >= u64::MAX as f64 { u64::MAX } else { scaled.round() as u64 })
        };

        let raw_paths = coerce_paths(get(inputs, "files"));
        let mut direct_files = Vec::new();
        let mut folders = Vec::new();
        for raw in raw_paths {
            let path = PathBuf::from(&raw);
            match std::fs::metadata(&path) {
                Ok(meta) if meta.is_dir() => folders.push(path),
                Ok(meta) if meta.is_file() => direct_files.push(path),
                Ok(_) => direct_files.push(path),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    return Err(KernelError::new(format!("Path does not exist: {raw}")));
                }
                Err(_) => direct_files.push(path),
            }
        }

        Ok(ParsedInputs::Ready(SearchConfig {
            query,
            mode,
            match_case,
            whole_word,
            include,
            exclude,
            respect_gitignore,
            context_before: context_before_i as usize,
            context_after: context_after_i as usize,
            max_matches: max_matches_i as usize,
            max_file_size_bytes,
            direct_files,
            folders,
        }))
    }

    fn build_matcher(cfg: &SearchConfig) -> Result<RegexMatcher, KernelError> {
        let mut builder = RegexMatcherBuilder::new();
        builder
            .case_insensitive(!cfg.match_case)
            .word(cfg.whole_word)
            .fixed_strings(cfg.mode == SearchMode::Text)
            .crlf(true)
            .multi_line(false)
            .size_limit(REGEX_SIZE_LIMIT)
            .dfa_size_limit(REGEX_SIZE_LIMIT);
        builder
            .build(&cfg.query)
            .map_err(|err| KernelError::new(format!("Invalid regular expression: {err}")))
    }

    fn normalize_dedup_key(path: &Path) -> String {
        let s = path.to_string_lossy();
        #[cfg(windows)]
        {
            s.replace('/', "\\").to_lowercase()
        }
        #[cfg(not(windows))]
        {
            s.into_owned()
        }
    }

    fn collect_candidates(
        cfg: &SearchConfig,
        cancel: &Arc<AtomicBool>,
    ) -> (Vec<Candidate>, Vec<String>, bool) {
        let mut candidates = Vec::new();
        let mut walk_unreadable = Vec::new();

        for path in &cfg.direct_files {
            if cancel.load(Ordering::Relaxed) {
                return (candidates, walk_unreadable, true);
            }
            let rel = path.file_name().map(PathBuf::from).unwrap_or_else(|| path.clone());
            let c = Candidate { display: path.to_string_lossy().into_owned(), path: path.clone(), rel };
            if passes_filters(&c, cfg) {
                candidates.push(c);
            }
        }

        for root in &cfg.folders {
            if cancel.load(Ordering::Relaxed) {
                return (candidates, walk_unreadable, true);
            }
            let mut wb = WalkBuilder::new(root);
            wb.follow_links(false)
                .hidden(cfg.respect_gitignore)
                .git_ignore(cfg.respect_gitignore)
                .git_global(cfg.respect_gitignore)
                .git_exclude(cfg.respect_gitignore)
                .ignore(cfg.respect_gitignore)
                .parents(cfg.respect_gitignore)
                .require_git(false);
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
                        let path = dent.path();
                        let rel = path.strip_prefix(root).unwrap_or(path).to_path_buf();
                        let c = Candidate {
                            display: path.to_string_lossy().into_owned(),
                            path: path.to_path_buf(),
                            rel,
                        };
                        if passes_filters(&c, cfg) {
                            candidates.push(c);
                        }
                    }
                    Err(err) => {
                        let bad = match &err {
                            ignore::Error::WithPath { path, .. } => path.to_string_lossy().into_owned(),
                            ignore::Error::WithDepth { err, .. } => {
                                if let ignore::Error::WithPath { path, .. } = err.as_ref() {
                                    path.to_string_lossy().into_owned()
                                } else {
                                    err.to_string()
                                }
                            }
                            other => other.to_string(),
                        };
                        walk_unreadable.push(bad);
                    }
                }
            }
        }

        candidates.sort_by(|a, b| {
            normalize_dedup_key(&a.path)
                .cmp(&normalize_dedup_key(&b.path))
                .then_with(|| a.display.cmp(&b.display))
        });
        candidates.dedup_by(|a, b| normalize_dedup_key(&a.path) == normalize_dedup_key(&b.path));
        walk_unreadable.sort();
        walk_unreadable.dedup();
        (candidates, walk_unreadable, false)
    }

    fn hit_to_value(hit: Hit) -> Value {
        let mut m = ValueMap::new();
        m.insert("file".into(), Value::str(hit.file));
        m.insert("line".into(), Value::Int(hit.line as i64));
        m.insert("column".into(), Value::Int(hit.column as i64));
        m.insert("text".into(), Value::str(hit.text));
        m.insert("match".into(), Value::str(hit.matched));
        Value::Map(Arc::new(m))
    }

    #[derive(Default)]
    struct SummaryCounts {
        matches: usize,
        files_with_matches: usize,
        files_searched: usize,
        binary: usize,
        too_large: usize,
        not_readable: usize,
        unreadable_files: Vec<String>,
        limit_reached: bool,
    }

    impl SummaryCounts {
        fn record_unreadable(&mut self, path: String) {
            self.not_readable += 1;
            if self.unreadable_files.len() < MAX_UNREADABLE_LISTED {
                self.unreadable_files.push(path);
            }
        }

        fn to_value(&self) -> Value {
            let mut skipped = ValueMap::new();
            skipped.insert("binary".into(), Value::Int(self.binary as i64));
            skipped.insert("too_large".into(), Value::Int(self.too_large as i64));
            skipped.insert("not_readable".into(), Value::Int(self.not_readable as i64));

            let mut summary = ValueMap::new();
            summary.insert("matches".into(), Value::Int(self.matches as i64));
            summary.insert("files_with_matches".into(), Value::Int(self.files_with_matches as i64));
            summary.insert("files_searched".into(), Value::Int(self.files_searched as i64));
            summary.insert(
                "files_skipped".into(),
                Value::Int((self.binary + self.too_large + self.not_readable) as i64),
            );
            summary.insert("skipped".into(), Value::Map(Arc::new(skipped)));
            summary.insert(
                "unreadable_files".into(),
                Value::list(self.unreadable_files.iter().map(Value::str).collect()),
            );
            summary.insert("limit_reached".into(), Value::Bool(self.limit_reached));
            Value::Map(Arc::new(summary))
        }
    }

    fn report(ctx: &mut Context, msg: String, fraction: f64) {
        ctx.display("status", Value::str(msg));
        ctx.display("progress", Value::Float(fraction.clamp(0.0, 1.0)));
    }

    fn build_output(
        hits: Vec<Hit>,
        passages: ValueMap,
        counts: &SummaryCounts,
    ) -> Result<KernelOutput, KernelError> {
        let match_values = hits.into_iter().map(hit_to_value).collect();
        out([
            ("matches", Value::list(match_values)),
            ("passages", Value::Map(Arc::new(passages))),
            ("summary", counts.to_value()),
        ])
    }

    pub(super) fn compute(inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let cfg = match parse_inputs(inputs)? {
            ParsedInputs::EmptyQuery => {
                report(ctx, "Enter a search query.".into(), 0.0);
                return out([("matches", Value::None), ("passages", Value::None), ("summary", Value::None)]);
            }
            ParsedInputs::Ready(cfg) => cfg,
        };

        let matcher = build_matcher(&cfg)?;

        let cancel = ctx.cancel_flag();
        if cancel.load(Ordering::Relaxed) {
            report(ctx, "Search cancelled.".into(), 0.0);
            return build_output(Vec::new(), ValueMap::new(), &SummaryCounts::default());
        }

        report(ctx, "Collecting files...".into(), 0.0);
        let (candidates, walk_unreadable, cancelled) = collect_candidates(&cfg, &cancel);
        let mut counts = SummaryCounts::default();
        for p in walk_unreadable {
            counts.record_unreadable(p);
        }
        if cancelled {
            report(ctx, "Search cancelled.".into(), 0.0);
            return build_output(Vec::new(), ValueMap::new(), &counts);
        }

        let total = candidates.len();
        if total == 0 {
            let msg = if counts.not_readable > 0 {
                format!("No readable files found ({} skipped).", counts.not_readable)
            } else {
                "No matching files to search.".into()
            };
            report(ctx, msg, 1.0);
            return build_output(Vec::new(), ValueMap::new(), &counts);
        }

        // Process sorted candidates in deterministic index-ordered batches on
        // the engine's shared rayon pool. Merging each batch strictly in path
        // order guarantees identical results and identical `max_matches` cuts
        // on every run regardless of thread scheduling.
        let batch_size = (total / 8).clamp(16, 256);
        let mut all_hits: Vec<Hit> = Vec::new();
        let mut passages: ValueMap = ValueMap::new();
        let mut files_seen = BTreeSet::new();
        let mut last_emit = Instant::now();
        let mut was_cancelled = false;

        report(ctx, format!("Searching 0/{total} files..."), 0.0);

        let pool = budget::pool();
        for (batch_idx, batch) in candidates.chunks(batch_size).enumerate() {
            if cancel.load(Ordering::Relaxed) {
                was_cancelled = true;
                break;
            }
            let outcomes: Vec<FileOutcome> =
                pool.install(|| batch.par_iter().map(|c| search_file(c, &matcher, &cfg, &cancel)).collect());

            for (offset, outcome) in outcomes.into_iter().enumerate() {
                let candidate = &batch[offset];
                match outcome {
                    FileOutcome::Cancelled => {
                        was_cancelled = true;
                        break;
                    }
                    FileOutcome::Skipped { reason: SkipReason::Binary, .. } => counts.binary += 1,
                    FileOutcome::Skipped { reason: SkipReason::TooLarge, .. } => counts.too_large += 1,
                    FileOutcome::Skipped { reason: SkipReason::NotReadable, path } => {
                        counts.record_unreadable(path);
                    }
                    FileOutcome::Searched { hits, passage_lines } => {
                        counts.files_searched += 1;
                        if hits.is_empty() {
                            continue;
                        }
                        let remaining = cfg.max_matches.saturating_sub(all_hits.len());
                        if remaining == 0 {
                            counts.limit_reached = true;
                            break;
                        }
                        let file_truncated = hits.len() > remaining;
                        let kept_hits = if file_truncated {
                            hits.into_iter().take(remaining).collect::<Vec<_>>()
                        } else {
                            hits
                        };
                        let kept_lines = if file_truncated {
                            filter_passages_for_hits(
                                &passage_lines,
                                &kept_hits,
                                cfg.context_before,
                                cfg.context_after,
                            )
                        } else {
                            passage_lines
                        };
                        let file_passages = merge_passages(&kept_lines);
                        files_seen.insert(candidate.display.clone());
                        passages.insert(
                            candidate.display.clone(),
                            Value::list(file_passages.into_iter().map(Value::str).collect()),
                        );
                        all_hits.extend(kept_hits);
                        if all_hits.len() >= cfg.max_matches {
                            counts.limit_reached = true;
                            break;
                        }
                    }
                }
            }

            if was_cancelled || counts.limit_reached {
                break;
            }
            let done = ((batch_idx + 1) * batch_size).min(total);
            if last_emit.elapsed() >= UPDATE_INTERVAL || done == total {
                report(ctx, format!("Searching {done}/{total} files..."), done as f64 / total as f64);
                last_emit = Instant::now();
            }
        }

        counts.matches = all_hits.len();
        counts.files_with_matches = files_seen.len();

        if was_cancelled {
            report(ctx, "Search cancelled.".into(), 0.0);
        } else if counts.limit_reached {
            report(
                ctx,
                format!(
                    "Found {} matches (limit reached) in {} files.",
                    counts.matches, counts.files_with_matches
                ),
                1.0,
            );
        } else {
            report(
                ctx,
                format!("Found {} matches in {} files.", counts.matches, counts.files_with_matches),
                1.0,
            );
        }
        build_output(all_hits, passages, &counts)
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
        fn snippet_cuts_long_line_around_match() {
            let long = format!("{}NEEDLE{}", "a".repeat(500), "b".repeat(500));
            let s = snippet_around_match(&long, 500, 506, 40);
            assert!(s.starts_with("..."));
            assert!(s.ends_with("..."));
            assert!(s.contains("NEEDLE"));
            assert!(s.chars().count() <= 46);
        }
    }
}

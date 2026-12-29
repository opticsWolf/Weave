// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `FindInFiles`: search files and folders using ripgrep's libraries
//! (`ignore`, `globset`, `grep-searcher`, `grep-regex`, `grep-matcher`).
//!
//! Runs inside the engine's thread budget ([`weave_core::budget::pool`]) with
//! deterministic output order (by cleaned path, then line, then column) and a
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
    use std::path::{Component, Path, PathBuf};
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
    /// How often `find_iter` polls the cancellation flag on a single line.
    const CANCEL_CHECK_MASK: usize = 63;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum SearchMode {
        Text,
        Regex,
    }

    /// Compiled glob rules matching both files (including everything under a
    /// matching folder) and directories (so excluded folders can be pruned
    /// before walking them).
    #[derive(Clone, Debug)]
    struct PatternSet {
        files: GlobSet,
        dirs: GlobSet,
    }

    impl PatternSet {
        fn matches_file(&self, rel: &Path) -> bool {
            let norm = normalize_rel_str(rel);
            self.files.is_match(norm.as_ref())
        }

        fn matches_dir(&self, rel: &Path) -> bool {
            let norm = normalize_rel_str(rel);
            self.dirs.is_match(norm.as_ref())
        }
    }

    struct SearchConfig {
        query: String,
        mode: SearchMode,
        match_case: bool,
        whole_word: bool,
        include: Option<PatternSet>,
        exclude: Option<PatternSet>,
        respect_gitignore: bool,
        context_before: usize,
        context_after: usize,
        max_matches: usize,
        max_file_size_bytes: Option<u64>,
        direct_files: Vec<PathBuf>,
        folders: Vec<PathBuf>,
        input_unreadable: Vec<(String, String)>,
    }

    enum ParsedInputs {
        NoFiles,
        EmptyQuery,
        Ready(Box<SearchConfig>),
    }

    #[derive(Clone, Debug)]
    struct Candidate {
        path: PathBuf,
        display: String,
        dedup_key: String,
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
        Skipped { reason: SkipReason, path: String, detail: Option<String> },
        Searched { hits: Vec<Hit>, passage_lines: Vec<PassageLine>, found_extra: bool },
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

    /// Lexically cleans a path to an absolute path with the OS separator,
    /// collapsing `.` and `..` without following symbolic links.
    fn clean_path(path: &Path) -> PathBuf {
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

    fn path_dedup_key(cleaned: &Path) -> String {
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

    fn normalize_rel_str(rel: &Path) -> std::borrow::Cow<'_, str> {
        let raw = rel.to_string_lossy();
        if raw.contains('\\') { std::borrow::Cow::Owned(raw.replace('\\', "/")) } else { raw }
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
        match text.char_indices().nth(max_chars) {
            None => text.to_string(),
            Some((byte_idx, _)) => {
                let mut out = String::with_capacity(byte_idx + CUT_MARKER.len());
                out.push_str(&text[..byte_idx]);
                out.push_str(CUT_MARKER);
                out
            }
        }
    }

    /// Walks back at most `limit` Unicode chars from `start`, returning the
    /// starting byte offset and how many chars were actually stepped back.
    fn walk_back_chars(text: &str, start: usize, limit: usize) -> (usize, usize) {
        if limit == 0 || start == 0 {
            return (start, 0);
        }
        let mut taken = 0usize;
        let mut pos = start;
        for (idx, _) in text[..start].char_indices().rev() {
            pos = idx;
            taken += 1;
            if taken == limit {
                break;
            }
        }
        (pos, taken)
    }

    /// Walks forward at most `limit` Unicode chars from `start`, returning the
    /// ending byte offset and how many chars were actually stepped forward.
    fn walk_forward_chars(text: &str, start: usize, limit: usize) -> (usize, usize) {
        if limit == 0 || start >= text.len() {
            return (start, 0);
        }
        let mut taken = 0usize;
        let mut pos = start;
        for (off, ch) in text[start..].char_indices() {
            pos = start + off + ch.len_utf8();
            taken += 1;
            if taken == limit {
                break;
            }
        }
        (pos, taken)
    }

    /// Counts Unicode chars inside `text[start..end]`, stopping once `limit`
    /// chars are seen, returning `(end_byte_or_clamped, count)`.
    fn count_chars_capped(text: &str, start: usize, end: usize, limit: usize) -> (usize, usize) {
        if start >= end {
            return (start, 0);
        }
        let mut count = 0usize;
        for (off, ch) in text[start..end].char_indices() {
            let pos = start + off + ch.len_utf8();
            count += 1;
            if count == limit {
                return (pos, count);
            }
        }
        (end, count)
    }

    /// Cuts a very long line around `[match_start, match_end)` (byte offsets)
    /// in O(`max_chars`) time without scanning the full line, and marks each
    /// cut side with `...`.
    pub(crate) fn snippet_around_match(
        line: &str,
        match_start: usize,
        match_end: usize,
        max_chars: usize,
    ) -> String {
        if line.len() <= max_chars {
            return line.to_string();
        }
        let ms = line.floor_char_boundary(match_start.min(line.len()));
        let me = line.ceil_char_boundary(match_end.min(line.len())).max(ms);

        let (capped_end, m_len) = count_chars_capped(line, ms, me, max_chars);
        let (win_start, win_end) = if m_len >= max_chars {
            (ms, capped_end)
        } else {
            let extra = max_chars - m_len;
            let want_left = extra / 2;
            let want_right = extra - want_left;
            let (mut s, got_left) = walk_back_chars(line, ms, want_left);
            let (mut e, got_right) = walk_forward_chars(line, me, want_right);
            if got_left < want_left && e < line.len() {
                let (e2, _) = walk_forward_chars(line, e, want_left - got_left);
                e = e2;
            } else if got_right < want_right && s > 0 {
                let (s2, _) = walk_back_chars(line, s, want_right - got_right);
                s = s2;
            }
            (s, e)
        };

        let cut_left = win_start > 0;
        let cut_right = win_end < line.len();
        let mut out = String::with_capacity((win_end - win_start) + CUT_MARKER.len() * 2);
        if cut_left {
            out.push_str(CUT_MARKER);
        }
        out.push_str(&line[win_start..win_end]);
        if cut_right {
            out.push_str(CUT_MARKER);
        }
        out
    }

    struct CollectSink<'a> {
        file: &'a str,
        matcher: &'a RegexMatcher,
        per_file_limit: usize,
        cancel: &'a Arc<AtomicBool>,
        hits: Vec<Hit>,
        passage_lines: Vec<PassageLine>,
        found_extra: bool,
        cancelled: bool,
        hit_checks: usize,
    }

    impl<'a> CollectSink<'a> {
        fn new(
            file: &'a str,
            matcher: &'a RegexMatcher,
            per_file_limit: usize,
            cancel: &'a Arc<AtomicBool>,
        ) -> Self {
            Self {
                file,
                matcher,
                per_file_limit,
                cancel,
                hits: Vec::new(),
                passage_lines: Vec::new(),
                found_extra: false,
                cancelled: false,
                hit_checks: 0,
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
            let mut prev_byte = 0usize;
            let mut prev_char = 0usize;
            let mut added_on_line = false;

            let _ = self.matcher.find_iter(raw, |m| {
                if (self.hit_checks & CANCEL_CHECK_MASK) == 0 && self.cancel.load(Ordering::Relaxed) {
                    self.cancelled = true;
                    return false;
                }
                self.hit_checks += 1;

                let (raw_ms, raw_me) = (m.start().min(line_str.len()), m.end().min(line_str.len()));
                // `grep-regex` sets `utf8_empty(false)`, so empty matches can
                // advance one byte at a time inside a multi-byte UTF-8 char.
                // Skip non-boundary positions to match Unicode regex semantics.
                if !line_str.is_char_boundary(raw_ms) || !line_str.is_char_boundary(raw_me) {
                    return true;
                }

                if self.hits.len() >= self.per_file_limit {
                    self.found_extra = true;
                    return false;
                }

                let (ms, me) = (raw_ms, raw_me.max(raw_ms));
                if first_span.is_none() {
                    first_span = Some((ms, me));
                }

                // Carry the character count forward so many matches on one
                // long line stay O(line_len + matches).
                let col_zero = if ms >= prev_byte {
                    prev_char + line_str[prev_byte..ms].chars().count()
                } else {
                    line_str[..ms].chars().count()
                };
                prev_byte = ms;
                prev_char = col_zero;

                self.hits.push(Hit {
                    file: self.file.to_string(),
                    line: line_num,
                    column: col_zero + 1,
                    text: snippet_around_match(line_str, ms, me, MAX_LINE_SNIPPET_CHARS),
                    matched: truncate_chars(&line_str[ms..me], MAX_MATCH_CHARS),
                });
                added_on_line = true;
                true
            });

            if self.cancelled {
                return Ok(false);
            }
            if added_on_line {
                if let Some((ms, me)) = first_span {
                    self.push_passage_line(
                        line_num,
                        snippet_around_match(line_str, ms, me, MAX_LINE_SNIPPET_CHARS),
                    );
                } else {
                    self.push_passage_line(line_num, truncate_chars(line_str, MAX_LINE_SNIPPET_CHARS));
                }
            }
            // Keep scanning after reaching `per_file_limit` so we only set
            // `limit_reached` if another match actually exists.
            Ok(!self.found_extra)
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
            if finish.binary_byte_offset().is_some() {
                self.hits.clear();
                self.passage_lines.clear();
                self.found_extra = false;
            }
            Ok(())
        }
    }

    struct SearchRun {
        hits: Vec<Hit>,
        passage_lines: Vec<PassageLine>,
        found_extra: bool,
        saw_binary: bool,
        cancelled: bool,
    }

    fn run_search_reader<R: Read>(
        reader: R,
        file: &str,
        matcher: &RegexMatcher,
        context_before: usize,
        context_after: usize,
        per_file_limit: usize,
        cancel: &Arc<AtomicBool>,
    ) -> io::Result<SearchRun> {
        struct BinarySink<'a>(CollectSink<'a>, bool);
        impl Sink for BinarySink<'_> {
            type Error = io::Error;
            fn matched(
                &mut self,
                s: &grep_searcher::Searcher,
                m: &SinkMatch<'_>,
            ) -> Result<bool, Self::Error> {
                self.0.matched(s, m)
            }
            fn context(
                &mut self,
                s: &grep_searcher::Searcher,
                c: &SinkContext<'_>,
            ) -> Result<bool, Self::Error> {
                self.0.context(s, c)
            }
            fn finish(&mut self, s: &grep_searcher::Searcher, f: &SinkFinish) -> Result<(), Self::Error> {
                self.1 = f.binary_byte_offset().is_some();
                self.0.finish(s, f)
            }
        }
        let mut searcher = SearcherBuilder::new()
            .binary_detection(BinaryDetection::quit(b'\x00'))
            .line_terminator(LineTerminator::crlf())
            .line_number(true)
            .before_context(context_before)
            .after_context(context_after)
            .build();
        let mut sink = BinarySink(CollectSink::new(file, matcher, per_file_limit, cancel), false);
        searcher.search_reader(matcher, reader, &mut sink)?;
        Ok(SearchRun {
            hits: sink.0.hits,
            passage_lines: sink.0.passage_lines,
            found_extra: sink.0.found_extra,
            saw_binary: sink.1,
            cancelled: sink.0.cancelled,
        })
    }

    fn search_file(
        candidate: &Candidate,
        matcher: &RegexMatcher,
        cfg: &SearchConfig,
        per_file_limit: usize,
        collect_context: bool,
        cancel: &Arc<AtomicBool>,
    ) -> FileOutcome {
        if cancel.load(Ordering::Relaxed) {
            return FileOutcome::Cancelled;
        }
        let meta = match std::fs::metadata(&candidate.path) {
            Ok(m) => m,
            Err(e) => {
                return FileOutcome::Skipped {
                    reason: SkipReason::NotReadable,
                    path: candidate.display.clone(),
                    detail: Some(e.to_string()),
                };
            }
        };
        if let Some(limit) = cfg.max_file_size_bytes
            && meta.len() > limit
        {
            return FileOutcome::Skipped {
                reason: SkipReason::TooLarge,
                path: candidate.display.clone(),
                detail: None,
            };
        }
        if meta.len() == 0 {
            return FileOutcome::Searched { hits: Vec::new(), passage_lines: Vec::new(), found_extra: false };
        }

        let mut file = match File::open(&candidate.path) {
            Ok(f) => f,
            Err(e) => {
                return FileOutcome::Skipped {
                    reason: SkipReason::NotReadable,
                    path: candidate.display.clone(),
                    detail: Some(e.to_string()),
                };
            }
        };
        let mut probe_buf = vec![0u8; PROBE_BYTES.min(meta.len() as usize)];
        let probe_len = match file.read(&mut probe_buf) {
            Ok(n) => n,
            Err(e) => {
                return FileOutcome::Skipped {
                    reason: SkipReason::NotReadable,
                    path: candidate.display.clone(),
                    detail: Some(e.to_string()),
                };
            }
        };
        probe_buf.truncate(probe_len);
        if probe_len == 0 {
            return FileOutcome::Searched { hits: Vec::new(), passage_lines: Vec::new(), found_extra: false };
        }

        let (ctx_b, ctx_a) = if collect_context { (cfg.context_before, cfg.context_after) } else { (0, 0) };

        match detect_encoding(&probe_buf) {
            DetectedEncoding::Binary => FileOutcome::Skipped {
                reason: SkipReason::Binary,
                path: candidate.display.clone(),
                detail: None,
            },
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
                    ctx_b,
                    ctx_a,
                    per_file_limit,
                    cancel,
                ) {
                    Ok(r) if r.cancelled => FileOutcome::Cancelled,
                    Ok(r) if r.saw_binary => FileOutcome::Skipped {
                        reason: SkipReason::Binary,
                        path: candidate.display.clone(),
                        detail: None,
                    },
                    Ok(r) => FileOutcome::Searched {
                        hits: r.hits,
                        passage_lines: r.passage_lines,
                        found_extra: r.found_extra,
                    },
                    Err(_) if stop.get() == ReaderStop::Cancelled => FileOutcome::Cancelled,
                    Err(e) => FileOutcome::Skipped {
                        reason: SkipReason::NotReadable,
                        path: candidate.display.clone(),
                        detail: Some(e.to_string()),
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
                    ctx_b,
                    ctx_a,
                    per_file_limit,
                    cancel,
                ) {
                    Ok(r) if r.cancelled => FileOutcome::Cancelled,
                    Ok(r) if r.saw_binary => FileOutcome::Skipped {
                        reason: SkipReason::Binary,
                        path: candidate.display.clone(),
                        detail: None,
                    },
                    Ok(r) => FileOutcome::Searched {
                        hits: r.hits,
                        passage_lines: r.passage_lines,
                        found_extra: r.found_extra,
                    },
                    Err(e) => match stop.get() {
                        ReaderStop::Cancelled => FileOutcome::Cancelled,
                        ReaderStop::Binary => FileOutcome::Skipped {
                            reason: SkipReason::Binary,
                            path: candidate.display.clone(),
                            detail: None,
                        },
                        ReaderStop::InvalidUtf8 => {
                            search_windows_1252(candidate, matcher, ctx_b, ctx_a, per_file_limit, cancel)
                        }
                        ReaderStop::None => FileOutcome::Skipped {
                            reason: SkipReason::NotReadable,
                            path: candidate.display.clone(),
                            detail: Some(e.to_string()),
                        },
                    },
                }
            }
        }
    }

    fn search_windows_1252(
        candidate: &Candidate,
        matcher: &RegexMatcher,
        ctx_b: usize,
        ctx_a: usize,
        per_file_limit: usize,
        cancel: &Arc<AtomicBool>,
    ) -> FileOutcome {
        let file = match File::open(&candidate.path) {
            Ok(f) => f,
            Err(e) => {
                return FileOutcome::Skipped {
                    reason: SkipReason::NotReadable,
                    path: candidate.display.clone(),
                    detail: Some(e.to_string()),
                };
            }
        };
        let stop = Rc::new(Cell::new(ReaderStop::None));
        let cancel_reader = CancelReader::new(file, cancel.clone(), true, false, stop.clone());
        let decoded = DecodeReaderBytesBuilder::new()
            .encoding(Some(WINDOWS_1252))
            .bom_sniffing(false)
            .build(cancel_reader);
        match run_search_reader(decoded, &candidate.display, matcher, ctx_b, ctx_a, per_file_limit, cancel) {
            Ok(r) if r.cancelled => FileOutcome::Cancelled,
            Ok(r) if r.saw_binary => FileOutcome::Skipped {
                reason: SkipReason::Binary,
                path: candidate.display.clone(),
                detail: None,
            },
            Ok(r) => FileOutcome::Searched {
                hits: r.hits,
                passage_lines: r.passage_lines,
                found_extra: r.found_extra,
            },
            Err(e) => match stop.get() {
                ReaderStop::Cancelled => FileOutcome::Cancelled,
                ReaderStop::Binary => FileOutcome::Skipped {
                    reason: SkipReason::Binary,
                    path: candidate.display.clone(),
                    detail: None,
                },
                _ => FileOutcome::Skipped {
                    reason: SkipReason::NotReadable,
                    path: candidate.display.clone(),
                    detail: Some(e.to_string()),
                },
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

    /// Filters sorted passage lines to only those within context of sorted
    /// `kept_hits` in O(`passage_lines.len() + kept_hits.len()`) time.
    fn filter_passages_for_hits(
        passage_lines: &[PassageLine],
        kept_hits: &[Hit],
        before: usize,
        after: usize,
    ) -> Vec<PassageLine> {
        let before = before as u64;
        let after = after as u64;
        let mut out = Vec::new();
        let mut hit_idx = 0usize;
        for pl in passage_lines {
            while hit_idx < kept_hits.len() && kept_hits[hit_idx].line.saturating_add(after) < pl.line {
                hit_idx += 1;
            }
            if let Some(hit) = kept_hits.get(hit_idx)
                && pl.line >= hit.line.saturating_sub(before)
            {
                out.push(pl.clone());
            }
        }
        out
    }

    /// Splits a pattern list on commas outside `{}` brace groups and `[]`
    /// character classes.
    fn split_pattern_list(raw: &str) -> Vec<String> {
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
        let glob = GlobBuilder::new(pat)
            .case_insensitive(cfg!(windows))
            .literal_separator(true)
            .build()
            .map_err(|e| KernelError::new(format!("Invalid {label} pattern '{orig}': {e}")))?;
        builder.add(glob);
        Ok(())
    }

    fn parse_glob_list(raw: &str, label: &str) -> Result<Option<PatternSet>, KernelError> {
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

    fn passes_filters(rel: &Path, cfg: &SearchConfig) -> bool {
        if let Some(inc) = &cfg.include
            && !inc.matches_file(rel)
        {
            return false;
        }
        if let Some(exc) = &cfg.exclude
            && exc.matches_file(rel)
        {
            return false;
        }
        true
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

    fn parse_inputs(inputs: &ValueMap) -> Result<ParsedInputs, KernelError> {
        if matches!(get(inputs, "files"), Value::None) {
            return Ok(ParsedInputs::NoFiles);
        }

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

        if query.contains('\n') || query.contains('\r') {
            return Err(KernelError::new(
                "The query contains a line break, and Find in Files searches one line at a time.",
            ));
        }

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

        let context_before_i = int_param(inputs, "context_before", "Context before", DEFAULT_CONTEXT as i64)?;
        if context_before_i < 0 {
            return Err(KernelError::new(format!(
                "Context before must be 0 or greater, got {context_before_i}."
            )));
        }
        let context_after_i = int_param(inputs, "context_after", "Context after", DEFAULT_CONTEXT as i64)?;
        if context_after_i < 0 {
            return Err(KernelError::new(format!(
                "Context after must be 0 or greater, got {context_after_i}."
            )));
        }
        let max_matches_i = int_param(inputs, "max_matches", "Max matches", DEFAULT_MAX_MATCHES as i64)?;
        if max_matches_i < 1 {
            return Err(KernelError::new(format!("Max matches must be at least 1, got {max_matches_i}.")));
        }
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

        let raw_paths = coerce_paths(get(inputs, "files"));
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
                    return Err(KernelError::new(format!("Path does not exist: {display}")));
                }
                Err(e) => {
                    input_unreadable.push((display, e.to_string()));
                }
            }
        }

        Ok(ParsedInputs::Ready(Box::new(SearchConfig {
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
            input_unreadable,
        })))
    }

    fn build_matcher(cfg: &SearchConfig) -> Result<RegexMatcher, KernelError> {
        let mut builder = RegexMatcherBuilder::new();
        builder
            .case_insensitive(!cfg.match_case)
            .word(cfg.whole_word)
            .fixed_strings(cfg.mode == SearchMode::Text)
            .crlf(true)
            .multi_line(true)
            .size_limit(REGEX_SIZE_LIMIT)
            .dfa_size_limit(REGEX_SIZE_LIMIT);
        builder.build(&cfg.query).map_err(|err| {
            let msg = err.to_string();
            let line_break_hint = msg.contains("literal \"\\n\"")
                || msg.contains("literal \"\\r\"")
                || msg.contains("'\\n'")
                || msg.contains("'\\r'");
            if line_break_hint {
                KernelError::new(
                    "The query contains a line break (\\n or \\r), and Find in Files searches one line at a time.",
                )
            } else {
                KernelError::new(format!("Invalid regular expression: {msg}"))
            }
        })
    }

    fn extract_walk_error(err: &ignore::Error) -> (String, String) {
        match err {
            ignore::Error::WithPath { path, err } => {
                (clean_path(path).to_string_lossy().into_owned(), err.to_string())
            }
            ignore::Error::WithDepth { err, .. } => extract_walk_error(err),
            other => ("(folder walk)".to_string(), other.to_string()),
        }
    }

    fn collect_candidates(
        cfg: &SearchConfig,
        cancel: &Arc<AtomicBool>,
    ) -> (Vec<Candidate>, Vec<(String, String)>, bool) {
        let mut candidates = Vec::new();
        let mut walk_unreadable = cfg.input_unreadable.clone();

        for path in &cfg.direct_files {
            if cancel.load(Ordering::Relaxed) {
                return (candidates, walk_unreadable, true);
            }
            let cleaned = clean_path(path);
            let rel = cleaned.file_name().map(PathBuf::from).unwrap_or_else(|| cleaned.clone());
            if passes_filters(&rel, cfg) {
                let display = cleaned.to_string_lossy().into_owned();
                let dedup_key = path_dedup_key(&cleaned);
                candidates.push(Candidate { path: cleaned, display, dedup_key });
            }
        }

        for root in &cfg.folders {
            if cancel.load(Ordering::Relaxed) {
                return (candidates, walk_unreadable, true);
            }
            let root_clean = clean_path(root);
            let exclude_for_walk = cfg.exclude.clone();
            let root_for_filter = root_clean.clone();
            let mut wb = WalkBuilder::new(&root_clean);
            wb.follow_links(false)
                .hidden(cfg.respect_gitignore)
                .git_ignore(cfg.respect_gitignore)
                .git_global(cfg.respect_gitignore)
                .git_exclude(cfg.respect_gitignore)
                .ignore(cfg.respect_gitignore)
                .parents(cfg.respect_gitignore)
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
                        if passes_filters(&rel, cfg) {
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
        first_unreadable: Option<(String, String)>,
        limit_reached: bool,
    }

    impl SummaryCounts {
        fn record_unreadable(&mut self, path: String, detail: Option<String>) {
            self.not_readable += 1;
            if self.first_unreadable.is_none() {
                self.first_unreadable =
                    Some((path.clone(), detail.unwrap_or_else(|| "could not be read".to_string())));
            }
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

    fn plural(n: usize, one: &str, many: &str) -> String {
        if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
    }

    fn unreadable_error(counts: &SummaryCounts) -> Option<KernelError> {
        if counts.files_searched == 0
            && counts.binary == 0
            && counts.too_large == 0
            && counts.not_readable > 0
        {
            let (path, reason) = counts.first_unreadable.clone()?;
            Some(KernelError::new(format!("Could not read {path}: {reason}")))
        } else {
            None
        }
    }

    fn finish_status(counts: &SummaryCounts) -> String {
        let m = plural(counts.matches, "match", "matches");
        let f = plural(counts.files_with_matches, "file", "files");
        let base = if counts.limit_reached {
            format!("Found {m} (limit reached) in {f}.")
        } else {
            format!("Found {m} in {f}.")
        };
        if counts.not_readable > 0 {
            let u = plural(counts.not_readable, "file could not be read", "files could not be read");
            format!("{base} {u}.")
        } else {
            base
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
            ParsedInputs::NoFiles => {
                report(ctx, "Connect files or folders to search.".into(), 0.0);
                return out([("matches", Value::None), ("passages", Value::None), ("summary", Value::None)]);
            }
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
        for (p, detail) in walk_unreadable {
            counts.record_unreadable(p, Some(detail));
        }
        if cancelled {
            report(ctx, "Search cancelled.".into(), 0.0);
            return build_output(Vec::new(), ValueMap::new(), &counts);
        }

        let total = candidates.len();
        if total == 0 {
            if let Some(err) = unreadable_error(&counts) {
                return Err(err);
            }
            report(ctx, "No matching files to search.".into(), 1.0);
            return build_output(Vec::new(), ValueMap::new(), &counts);
        }

        // Process sorted candidates in deterministic index-ordered batches on
        // the engine's shared rayon pool. Once `max_matches` is reached, keep
        // probing only until the first additional match is found so
        // `limit_reached` is exact without scanning everything unnecessarily.
        let batch_size = (total / 8).clamp(16, 256);
        let mut all_hits: Vec<Hit> = Vec::new();
        let mut passages: ValueMap = ValueMap::new();
        let mut files_seen = BTreeSet::new();
        let mut last_emit = Instant::now();
        let mut was_cancelled = false;
        let mut probing = false;

        report(ctx, format!("Searching 0/{total} files..."), 0.0);

        let pool = budget::pool();
        for (batch_idx, batch) in candidates.chunks(batch_size).enumerate() {
            if cancel.load(Ordering::Relaxed) {
                was_cancelled = true;
                break;
            }
            if probing {
                let probe_found = Arc::new(AtomicBool::new(false));
                let outcomes: Vec<FileOutcome> = pool.install(|| {
                    batch
                        .par_iter()
                        .map(|c| {
                            if probe_found.load(Ordering::Relaxed) {
                                return FileOutcome::Searched {
                                    hits: Vec::new(),
                                    passage_lines: Vec::new(),
                                    found_extra: false,
                                };
                            }
                            let res = search_file(c, &matcher, &cfg, 1, false, &cancel);
                            if let FileOutcome::Searched { hits, .. } = &res
                                && !hits.is_empty()
                            {
                                probe_found.store(true, Ordering::Relaxed);
                            }
                            res
                        })
                        .collect()
                });
                if cancel.load(Ordering::Relaxed) {
                    was_cancelled = true;
                    break;
                }
                if probe_found.load(Ordering::Relaxed) {
                    counts.limit_reached = true;
                    break;
                }
                for outcome in outcomes {
                    match outcome {
                        FileOutcome::Cancelled => {
                            was_cancelled = true;
                            break;
                        }
                        FileOutcome::Skipped { reason: SkipReason::Binary, .. } => counts.binary += 1,
                        FileOutcome::Skipped { reason: SkipReason::TooLarge, .. } => counts.too_large += 1,
                        FileOutcome::Skipped { reason: SkipReason::NotReadable, path, detail } => {
                            counts.record_unreadable(path, detail);
                        }
                        FileOutcome::Searched { .. } => counts.files_searched += 1,
                    }
                }
                if was_cancelled {
                    break;
                }
                continue;
            }

            let outcomes: Vec<FileOutcome> = pool.install(|| {
                batch
                    .par_iter()
                    .map(|c| search_file(c, &matcher, &cfg, cfg.max_matches, true, &cancel))
                    .collect()
            });

            for (offset, outcome) in outcomes.into_iter().enumerate() {
                let candidate = &batch[offset];
                match outcome {
                    FileOutcome::Cancelled => {
                        was_cancelled = true;
                        break;
                    }
                    FileOutcome::Skipped { reason: SkipReason::Binary, .. } => {
                        if !probing {
                            counts.binary += 1;
                        }
                    }
                    FileOutcome::Skipped { reason: SkipReason::TooLarge, .. } => {
                        if !probing {
                            counts.too_large += 1;
                        }
                    }
                    FileOutcome::Skipped { reason: SkipReason::NotReadable, path, detail } => {
                        if !probing {
                            counts.record_unreadable(path, detail);
                        }
                    }
                    FileOutcome::Searched { hits, passage_lines, found_extra } => {
                        if probing {
                            if !hits.is_empty() || found_extra {
                                counts.limit_reached = true;
                                break;
                            }
                            counts.files_searched += 1;
                            continue;
                        }
                        counts.files_searched += 1;
                        if hits.is_empty() {
                            continue;
                        }
                        let remaining = cfg.max_matches.saturating_sub(all_hits.len());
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
                        files_seen.insert(candidate.dedup_key.clone());
                        passages.insert(
                            candidate.display.clone(),
                            Value::list(file_passages.into_iter().map(Value::str).collect()),
                        );
                        all_hits.extend(kept_hits);
                        if file_truncated || found_extra {
                            counts.limit_reached = true;
                            break;
                        }
                        if all_hits.len() == cfg.max_matches {
                            probing = true;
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
            return build_output(all_hits, passages, &counts);
        }
        if let Some(err) = unreadable_error(&counts) {
            return Err(err);
        }
        report(ctx, finish_status(&counts), 1.0);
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

        #[test]
        fn split_patterns_preserves_braces_and_brackets() {
            assert_eq!(split_pattern_list("*.{rs,js}, src/[,], *.md"), vec!["*.{rs,js}", "src/[,]", "*.md"]);
        }
    }
}

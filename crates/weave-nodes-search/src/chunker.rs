// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Splits documents into overlapping passages with 1-based starting line
//! numbers and section titles (from Markdown headings or HTML `<title>`).
//!
//! Works on very long single lines and texts without spaces (Chinese,
//! Japanese) by falling back to sentence ends and then Unicode character
//! boundaries.

use std::sync::atomic::{AtomicBool, Ordering};

/// Preferred maximum characters per passage before starting a new piece.
pub const TARGET_CHARS: usize = 800;
/// Hard limit before splitting a single paragraph into sentence or char pieces.
pub const MAX_CHARS: usize = 1200;
/// Approximate overlap carried from the end of one passage to the start of the next.
pub const OVERLAP_CHARS: usize = 150;

/// One indexed passage extracted from a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Passage {
    pub title: String,
    /// 1-based line number where this passage begins in the source file.
    pub line: u64,
    pub text: String,
}

#[derive(Clone, Debug)]
struct Segment {
    line: u64,
    title: String,
    text: String,
}

/// Returns `true` if the extension should be treated as HTML (stripped to text).
pub fn is_html_extension(ext: &str) -> bool {
    matches!(ext, "html" | "htm" | "xhtml")
}

/// Returns `true` if the extension should be parsed for Markdown headings.
pub fn is_markdown_extension(ext: &str) -> bool {
    matches!(ext, "md" | "markdown" | "mdx")
}

/// Parses a Markdown ATX heading (`# Title` .. `###### Title`), returning the
/// stripped heading text.
fn parse_markdown_heading(line: &str) -> Option<&str> {
    let trimmed = line.trim_start_matches(' ');
    let leading_spaces = line.len() - trimmed.len();
    if leading_spaces > 3 {
        return None;
    }
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let after = &trimmed[hashes..];
    if !after.is_empty() && !after.starts_with([' ', '\t']) {
        return None;
    }
    let title = after.trim().trim_end_matches('#').trim();
    if title.is_empty() { None } else { Some(title) }
}

/// Detects a Markdown fenced code block delimiter (three or more `` ` `` or `~`).
fn fence_marker(line: &str) -> Option<(u8, usize)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    if count >= 3 { Some((first, count)) } else { None }
}

/// Decodes common named and numeric HTML entities.
fn decode_html_entity(entity: &str) -> Option<String> {
    match entity {
        "amp" => Some("&".into()),
        "lt" => Some("<".into()),
        "gt" => Some(">".into()),
        "quot" => Some("\"".into()),
        "apos" | "#39" => Some("'".into()),
        "nbsp" => Some(" ".into()),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            u32::from_str_radix(&entity[2..], 16).ok().and_then(char::from_u32).map(|c| c.to_string())
        }
        _ if entity.starts_with('#') => {
            entity[1..].parse::<u32>().ok().and_then(char::from_u32).map(|c| c.to_string())
        }
        _ => None,
    }
}

fn decode_entities_in_text(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';')
            && semi > 0
            && semi <= 12
            && let Some(decoded) = decode_html_entity(&after[..semi])
        {
            out.push_str(&decoded);
            rest = &after[semi + 1..];
            continue;
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Converts HTML to plain text while preserving source newlines (so passage
/// line numbers match the original file) and extracting `<title>` if present.
pub fn html_to_text(html: &str) -> (Option<String>, String) {
    let mut out = String::with_capacity(html.len() / 2);
    let mut title: Option<String> = None;
    let bytes = html.as_bytes();
    let mut i = 0usize;
    let mut skip_until: Option<&'static [u8]> = None;
    let mut in_title = false;
    let mut title_buf = String::new();

    while i < bytes.len() {
        if let Some(end_tag) = skip_until {
            if bytes[i] == b'<'
                && i + end_tag.len() <= bytes.len()
                && bytes[i..i + end_tag.len()].eq_ignore_ascii_case(end_tag)
            {
                // Preserve newlines inside the closing tag up to '>'.
                while i < bytes.len() && bytes[i] != b'>' {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
                skip_until = None;
                continue;
            }
            if bytes[i] == b'\n' {
                out.push('\n');
            }
            i += 1;
            continue;
        }

        if bytes[i] == b'<' {
            // Comment <!-- ... -->
            if html[i..].starts_with("<!--") {
                let mut j = i + 4;
                while j + 2 < bytes.len() && &bytes[j..j + 3] != b"-->" {
                    if bytes[j] == b'\n' {
                        out.push('\n');
                    }
                    j += 1;
                }
                i = (j + 3).min(bytes.len());
                continue;
            }
            // Find end of tag, preserving newlines.
            let mut j = i + 1;
            let mut tag_newlines = 0usize;
            while j < bytes.len() && bytes[j] != b'>' {
                if bytes[j] == b'\n' {
                    tag_newlines += 1;
                }
                j += 1;
            }
            let raw_tag = &html[i + 1..j.min(bytes.len())];
            let trimmed = raw_tag.trim();
            let is_close = trimmed.starts_with('/');
            let name_part = if is_close { trimmed[1..].trim_start() } else { trimmed };
            let tag_name: String = name_part
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == ':')
                .flat_map(|c| c.to_lowercase())
                .collect();

            if !is_close && tag_name == "script" && !trimmed.ends_with('/') {
                skip_until = Some(b"</script");
            } else if !is_close && tag_name == "style" && !trimmed.ends_with('/') {
                skip_until = Some(b"</style");
            } else if tag_name == "title" {
                if !is_close {
                    in_title = true;
                    title_buf.clear();
                } else {
                    in_title = false;
                    let decoded = decode_entities_in_text(title_buf.trim());
                    if title.is_none() && !decoded.is_empty() {
                        title = Some(decoded);
                    }
                }
            } else if matches!(
                tag_name.as_str(),
                "p" | "div"
                    | "br"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "li"
                    | "tr"
                    | "section"
                    | "article"
                    | "header"
                    | "footer"
                    | "blockquote"
                    | "pre"
                    | "hr"
            ) {
                if tag_newlines > 0 {
                    for _ in 0..tag_newlines {
                        out.push('\n');
                    }
                } else if !out.ends_with('\n') {
                    out.push(' ');
                }
            } else {
                for _ in 0..tag_newlines {
                    out.push('\n');
                }
            }
            i = if j < bytes.len() { j + 1 } else { bytes.len() };
            continue;
        }

        // Plain text run up to the next '<'.
        let start = i;
        while i < bytes.len() && bytes[i] != b'<' {
            i += 1;
        }
        let slice = &html[start..i];
        let decoded = decode_entities_in_text(slice);
        if in_title {
            title_buf.push_str(&decoded);
        }
        out.push_str(&decoded);
    }
    (title, out)
}

/// Splits a long paragraph string into smaller pieces of at most `max_chars`
/// characters, preferring sentence boundaries and otherwise cutting at a
/// Unicode character boundary.
fn split_long_text(text: &str, base_line: u64, title: &str, max_chars: usize) -> Vec<Segment> {
    let total_chars = text.chars().count();
    if total_chars <= max_chars {
        return vec![Segment { line: base_line, title: title.to_string(), text: text.to_string() }];
    }

    let mut out = Vec::new();
    let mut start_byte = 0usize;
    let mut cur_line = base_line;

    while start_byte < text.len() {
        let rest = &text[start_byte..];
        let mut chars_seen = 0usize;
        let mut split_byte: Option<usize> = None;
        let mut last_sentence_byte: Option<usize> = None;
        let mut last_space_byte: Option<usize> = None;
        let mut prev_ch = '\0';

        for (rel, ch) in rest.char_indices() {
            let end_rel = rel + ch.len_utf8();
            chars_seen += 1;

            // Good sentence boundary in the second half of the window.
            if chars_seen >= max_chars / 2 {
                if matches!(ch, '。' | '！' | '？' | '；' | '\n') {
                    last_sentence_byte = Some(end_rel);
                } else if matches!(prev_ch, '.' | '!' | '?') && ch.is_whitespace() {
                    last_sentence_byte = Some(rel);
                } else if ch.is_whitespace() {
                    last_space_byte = Some(rel);
                }
            }

            if chars_seen >= max_chars {
                split_byte = Some(last_sentence_byte.or(last_space_byte).unwrap_or(end_rel));
                break;
            }
            prev_ch = ch;
        }

        let piece_end_rel = split_byte.unwrap_or(rest.len());
        let piece_raw = &rest[..piece_end_rel];
        let trimmed = piece_raw.trim();
        if !trimmed.is_empty() {
            let leading_newlines =
                piece_raw[..piece_raw.find(trimmed).unwrap_or(0)].bytes().filter(|&b| b == b'\n').count()
                    as u64;
            out.push(Segment {
                line: cur_line + leading_newlines,
                title: title.to_string(),
                text: trimmed.to_string(),
            });
        }
        let consumed_newlines = piece_raw.bytes().filter(|&b| b == b'\n').count() as u64;
        cur_line += consumed_newlines;
        start_byte += piece_end_rel;
        if piece_end_rel == 0 {
            break;
        }
    }
    out
}

/// Returns trailing overlap text and how many leading characters were skipped.
fn tail_overlap(text: &str, overlap_chars: usize) -> (&str, u64) {
    let total = text.chars().count();
    if total <= overlap_chars {
        return (text, 0);
    }
    let skip_chars = total - overlap_chars;
    let mut byte_idx = 0usize;
    let mut newlines = 0u64;
    for (seen, (idx, ch)) in text.char_indices().enumerate() {
        if seen == skip_chars {
            byte_idx = idx;
            break;
        }
        if ch == '\n' {
            newlines += 1;
        }
    }
    // Snap forward slightly to a word boundary when one is nearby so we do not
    // start an overlap mid-word in spaced scripts.
    let slice = &text[byte_idx..];
    if let Some(ws) = slice.find(|c: char| c.is_whitespace())
        && ws < overlap_chars / 2
    {
        let extra_nl = slice[..=ws].bytes().filter(|&b| b == b'\n').count() as u64;
        let next = slice[ws..].trim_start();
        let trimmed_nl = slice[ws..slice.len() - next.len()].bytes().filter(|&b| b == b'\n').count() as u64;
        if !next.is_empty() {
            return (next, newlines + extra_nl.max(trimmed_nl));
        }
    }
    (slice, newlines)
}

/// Splits a document into overlapping [`Passage`]s. Returns `None` if
/// cancelled while chunking.
pub fn chunk_document(
    content: &str,
    default_title: &str,
    parse_markdown: bool,
    cancel: &AtomicBool,
) -> Option<Vec<Passage>> {
    let mut current_title = default_title.to_string();
    let mut paragraphs: Vec<(u64, String, String, bool)> = Vec::new();
    let mut para_lines: Vec<&str> = Vec::new();
    let mut para_start_line = 1u64;
    let mut in_fence: Option<(u8, usize)> = None;

    let flush_para = |paragraphs: &mut Vec<(u64, String, String, bool)>,
                      para_lines: &mut Vec<&str>,
                      para_start_line: u64,
                      title: &str,
                      section_break: bool| {
        if !para_lines.is_empty() {
            let joined = para_lines.join("\n");
            let trimmed = joined.trim();
            if !trimmed.is_empty() {
                paragraphs.push((para_start_line, title.to_string(), trimmed.to_string(), section_break));
            }
            para_lines.clear();
        }
    };

    let mut pending_section_break = false;
    let mut after_heading = false;
    for (idx, raw_line) in content.lines().enumerate() {
        if (idx & 255) == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        let line_no = idx as u64 + 1;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);

        if parse_markdown {
            if let Some((fc, fcount)) = in_fence {
                if let Some((cc, ccount)) = fence_marker(line)
                    && cc == fc
                    && ccount >= fcount
                    && line.trim_start().trim_start_matches(cc as char).trim().is_empty()
                {
                    in_fence = None;
                }
            } else if let Some(marker) = fence_marker(line) {
                in_fence = Some(marker);
            } else if let Some(heading) = parse_markdown_heading(line) {
                flush_para(
                    &mut paragraphs,
                    &mut para_lines,
                    para_start_line,
                    &current_title,
                    pending_section_break,
                );
                current_title = heading.to_string();
                pending_section_break = true;
                para_start_line = line_no;
                para_lines.push(line);
                after_heading = true;
                continue;
            }
        }

        if line.trim().is_empty() {
            if after_heading {
                para_lines.push("");
                after_heading = false;
                continue;
            }
            flush_para(
                &mut paragraphs,
                &mut para_lines,
                para_start_line,
                &current_title,
                pending_section_break,
            );
            pending_section_break = false;
            continue;
        }

        after_heading = false;
        if para_lines.is_empty() {
            para_start_line = line_no;
        }
        para_lines.push(line);
    }
    flush_para(&mut paragraphs, &mut para_lines, para_start_line, &current_title, pending_section_break);

    if paragraphs.is_empty() {
        return Some(Vec::new());
    }

    // Expand paragraphs into segments bounded by MAX_CHARS.
    let mut passages = Vec::new();
    let mut cur_text = String::new();
    let mut cur_chars = 0usize;
    let mut cur_line = 1u64;
    let mut cur_title = default_title.to_string();
    let mut cur_has_body = false;

    let emit_passage = |passages: &mut Vec<Passage>, title: &str, line: u64, text: &str| {
        let t = text.trim();
        if !t.is_empty() {
            passages.push(Passage { title: title.to_string(), line, text: t.to_string() });
        }
    };

    for (p_idx, (p_line, p_title, p_text, section_break)) in paragraphs.into_iter().enumerate() {
        if (p_idx & 63) == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        if section_break && cur_has_body {
            emit_passage(&mut passages, &cur_title, cur_line, &cur_text);
            cur_text.clear();
            cur_chars = 0;
            cur_has_body = false;
        }

        let segs = split_long_text(&p_text, p_line, &p_title, MAX_CHARS);
        for seg in segs {
            let seg_chars = seg.text.chars().count();
            if !cur_has_body {
                cur_title = seg.title;
                cur_line = seg.line;
                cur_text = seg.text;
                cur_chars = seg_chars;
                cur_has_body = true;
                continue;
            }
            if cur_title != seg.title {
                emit_passage(&mut passages, &cur_title, cur_line, &cur_text);
                cur_title = seg.title;
                cur_line = seg.line;
                cur_text = seg.text;
                cur_chars = seg_chars;
                continue;
            }
            if cur_chars + 2 + seg_chars <= TARGET_CHARS {
                cur_text.push_str("\n\n");
                cur_text.push_str(&seg.text);
                cur_chars += 2 + seg_chars;
            } else {
                emit_passage(&mut passages, &cur_title, cur_line, &cur_text);
                let (overlap, skip_nl) = tail_overlap(&cur_text, OVERLAP_CHARS);
                let overlap_chars = overlap.chars().count();
                if overlap_chars > 0 && overlap_chars + 2 + seg_chars <= MAX_CHARS {
                    let prev_nl = cur_text.bytes().filter(|&b| b == b'\n').count() as u64;
                    let overlap_line = cur_line.saturating_add(skip_nl.min(prev_nl));
                    cur_text = format!("{overlap}\n\n{}", seg.text);
                    cur_chars = overlap_chars + 2 + seg_chars;
                    cur_line = overlap_line;
                } else {
                    cur_text = seg.text;
                    cur_chars = seg_chars;
                    cur_line = seg.line;
                }
            }
        }
    }
    if cur_has_body {
        emit_passage(&mut passages, &cur_title, cur_line, &cur_text);
    }
    Some(passages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_headings_title_passages_and_ignore_fences() {
        let md = "\
# Intro

Hello world.

```md
# Not a heading
```

## Details

More information here.
";
        let cancel = AtomicBool::new(false);
        let chunks = chunk_document(md, "fallback.md", true, &cancel).unwrap();
        assert_eq!(chunks.len(), 2, "{chunks:#?}");
        assert_eq!(chunks[0].title, "Intro");
        assert_eq!(chunks[0].line, 1);
        assert!(chunks[0].text.contains("Not a heading"));
        assert_eq!(chunks[1].title, "Details");
        assert_eq!(chunks[1].line, 9);
    }

    #[test]
    fn long_space_free_cjk_line_splits_with_overlap() {
        let text = "日本語の文書検索テストです。".repeat(150);
        let cancel = AtomicBool::new(false);
        let chunks = chunk_document(&text, "cjk.txt", false, &cancel).unwrap();
        assert!(chunks.len() >= 2, "expected multiple passages, got {}", chunks.len());
        assert!(chunks.iter().all(|c| !c.text.is_empty()));
        assert!(chunks.iter().all(|c| c.text.chars().count() <= MAX_CHARS));
    }

    #[test]
    fn html_strips_tags_scripts_and_extracts_title() {
        let html = "<html><head><title>My &amp; Page</title><style>body{color:red}</style></head>\n\
                    <body><h1>Header</h1>\n<script>alert(1)</script>\n<p>Hello &lt;world&gt;.</p></body></html>";
        let (title, text) = html_to_text(html);
        assert_eq!(title.as_deref(), Some("My & Page"));
        assert!(!text.contains("color:red"));
        assert!(!text.contains("alert(1)"));
        assert!(text.contains("Hello <world>."));
    }
}

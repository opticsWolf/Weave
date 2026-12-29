// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Standard text nodes: joining, splitting, replacing, regex matching,
//! templating, case conversion, trimming, length, and number formatting/parsing.

use std::collections::HashSet;
use std::sync::Arc;

use regex::{Regex, RegexBuilder};
use serde_json::{Value as Json, json};
use unicode_segmentation::UnicodeSegmentation;
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Shape, Ui};
use weave_core::value::{Value, ValueMap};

use crate::display::int_commas;
use crate::{declaration, dynamic_entry, entry, get, get_or, out, py, shape};

/// Compiled regex and DFA size limits (10 MiB each), matching regex defaults.
pub const REGEX_SIZE_LIMIT: usize = 10 * (1 << 20);

/// How often loops over large text or item lists poll the cancellation flag.
const CANCEL_EVERY: usize = 4_096;

const JOIN_DEFAULT_INPUTS: i64 = 2;
const JOIN_MAX_INPUTS: i64 = 16;

const TEMPLATE_RESERVED: [&str; 2] = ["template", "values"];

/// Format a `regex` / `grep-regex` error in plain English with position when
/// available. When `from_grep_regex` is true, line-break rejections get the
/// line-by-line search explanation used by Find in Files, and the `(?:...)`
/// wrapper added by `grep-regex` is excluded from the reported column.
pub(crate) fn format_regex_error(raw: &str, from_grep_regex: bool) -> String {
    if from_grep_regex {
        let line_break_hint = raw.contains("literal \"\\n\"")
            || raw.contains("literal \"\\r\"")
            || raw.contains("'\\n'")
            || raw.contains("'\\r'");
        if line_break_hint {
            return "The query contains a line break (\\n or \\r), and Find in Files searches one line at a time."
                .into();
        }
    }
    if raw.contains("regex parse error:") {
        let lines: Vec<&str> = raw.lines().collect();
        let detail = lines
            .iter()
            .rev()
            .find_map(|l| l.trim_start().strip_prefix("error: "))
            .map(str::trim)
            .unwrap_or(raw.trim());
        // Single-line errors indent the pattern by 4 spaces. Multi-line errors
        // wrap the pattern in `~~~` dividers and prefix each line with `N: `.
        let mut pattern_line_num: Option<usize> = None;
        let mut col: Option<usize> = None;
        let mut seen_pattern_lines = 0usize;
        let mut last_prefix_len = 4usize;
        let mut last_line_num: Option<usize> = None;
        for line in lines.iter().skip(1) {
            let trimmed = line.trim_start();
            if trimmed.starts_with("error:") {
                break;
            }
            if !trimmed.is_empty() && trimmed.bytes().all(|b| b == b'~') {
                continue;
            }
            if trimmed.starts_with('^') {
                let leading = line.len() - trimmed.len();
                let mut c = leading.saturating_sub(last_prefix_len) + 1;
                if from_grep_regex && last_line_num.unwrap_or(seen_pattern_lines.max(1)) == 1 {
                    c = c.saturating_sub(3).max(1);
                }
                col = Some(c);
                pattern_line_num = last_line_num.or(Some(seen_pattern_lines.max(1)));
                break;
            }
            if !trimmed.is_empty() {
                seen_pattern_lines += 1;
                if let Some((num_s, _)) = line.split_once(": ")
                    && let Ok(n) = num_s.trim().parse::<usize>()
                {
                    last_line_num = Some(n);
                    last_prefix_len = num_s.len() + 2;
                } else {
                    last_line_num = None;
                    last_prefix_len = 4;
                }
            }
        }
        return match (pattern_line_num, col) {
            (Some(ln), Some(c)) if ln > 1 => {
                format!("Invalid regular expression at line {ln}, position {c}: {detail}")
            }
            (_, Some(c)) => format!("Invalid regular expression at position {c}: {detail}"),
            _ => format!("Invalid regular expression: {detail}"),
        };
    }
    format!("Invalid regular expression: {}", raw.trim())
}

fn compile_regex(
    pattern: &str,
    match_case: bool,
    multi_line: bool,
    dot_matches_newline: bool,
) -> Result<Regex, KernelError> {
    RegexBuilder::new(pattern)
        .case_insensitive(!match_case)
        .multi_line(multi_line)
        .dot_matches_new_line(dot_matches_newline)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_SIZE_LIMIT)
        .build()
        .map_err(|e| KernelError::new(format_regex_error(&e.to_string(), false)))
}

fn check_cancel(ctx: &Context) -> Result<(), KernelError> {
    if ctx.is_cancelled() { Err(KernelError::cancelled("Cancelled")) } else { Ok(()) }
}

fn err(msg: impl Into<String>) -> KernelError {
    KernelError::new(msg.into())
}

/// Extract an optional text setting/input: absent returns `Ok(Some(default))`,
/// present `Value::None` returns `Ok(None)`, `Value::Str(s)` returns `Ok(Some(s))`,
/// and any other value returns an error naming `label`.
fn text_or<'a>(
    inputs: &'a ValueMap,
    name: &str,
    label: &str,
    default: &'a str,
) -> Result<Option<&'a str>, KernelError> {
    match inputs.get(name) {
        None => Ok(Some(default)),
        Some(v) => require_text(label, v),
    }
}

/// Extract a text value from `v`. Returns `Ok(None)` for `Value::None`,
/// `Err` for non-text values naming `label`.
fn require_text<'a>(label: &str, v: &'a Value) -> Result<Option<&'a str>, KernelError> {
    match v {
        Value::None => Ok(None),
        Value::Str(s) => Ok(Some(s)),
        other => Err(err(format!("{label} must be text, got {}.", py::type_with_article(other)))),
    }
}

/// Extract a boolean setting value with plain-English error naming `label`.
fn bool_setting(inputs: &ValueMap, name: &str, label: &str, default: bool) -> Result<bool, KernelError> {
    match get(inputs, name) {
        Value::None => Ok(default),
        Value::Bool(b) => Ok(*b),
        Value::Str(s) if &**s == "true" => Ok(true),
        Value::Str(s) if &**s == "false" => Ok(false),
        other => {
            Err(err(format!("{label} must be a true/false value, got {}.", py::type_with_article(other))))
        }
    }
}

/// Extract a choice setting value as a string slice.
fn choice_setting<'a>(
    inputs: &'a ValueMap,
    name: &str,
    label: &str,
    default: &'a str,
) -> Result<&'a str, KernelError> {
    match get(inputs, name) {
        Value::None => Ok(default),
        Value::Str(s) => Ok(s),
        other => Err(err(format!("{label} must be text, got {}.", py::type_with_article(other)))),
    }
}

/// Return true if `s` is non-empty ASCII digits with no leading zero
/// (except `"0"` itself). Shared with `weave-nodes-table` CSV Reader.
pub fn valid_plain_int_part(s: &str) -> bool {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    s.len() == 1 || !s.starts_with('0')
}

/// Validate thousands-grouped integer digits (e.g. `"1,234,567"`) separated by
/// `group_sep` and return the concatenated ASCII digits if valid.
/// Requires at least `min_groups` separator groups, a leading group of 1..=3
/// digits not starting with `'0'`, and every subsequent group of exactly 3
/// digits. Shared with `weave-nodes-table` CSV Reader.
pub fn strip_thousands_groups(int_side: &str, group_sep: char, min_groups: usize) -> Option<String> {
    let mut parts = int_side.split(group_sep);
    let first = parts.next()?;
    if first.is_empty()
        || first.len() > 3
        || first.starts_with('0')
        || !first.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let mut digits = String::with_capacity(int_side.len());
    digits.push_str(first);
    let mut groups = 0usize;
    for p in parts {
        if p.len() != 3 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.push_str(p);
        groups += 1;
    }
    (groups >= min_groups).then_some(digits)
}

/// Parse an integer with optional thousands grouping (no leading `'+'`).
/// Shared with `weave-nodes-table` CSV Reader (which passes `min_groups = 2`).
pub fn parse_grouped_int(s: &str, group_sep: char, min_groups: usize) -> Option<i64> {
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') { (true, r) } else { (false, s) };
    let digits = strip_thousands_groups(rest, group_sep, min_groups)?;
    let signed = if neg { format!("-{digits}") } else { digits };
    signed.parse::<i64>().ok()
}

/// Parse a float with valid thousands grouping on the integer part and an
/// explicit decimal separator (e.g. `"1,234.56"` or `"1.234,56"`).
/// Shared with `weave-nodes-table` CSV Reader.
pub fn parse_grouped_float(s: &str, group_sep: char, dec_sep: char) -> Option<f64> {
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let (int_side, frac_exp) = rest.split_once(dec_sep)?;
    let (frac, exp) = match frac_exp.split_once(['e', 'E']) {
        Some((f, e)) => (f, Some(e)),
        None => (frac_exp, None),
    };
    if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if let Some(e) = exp {
        let e = e.strip_prefix(['+', '-']).unwrap_or(e);
        if e.is_empty() || !e.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let digits = strip_thousands_groups(int_side, group_sep, 1)?;
    let mut norm = String::with_capacity(s.len() + 1);
    if neg {
        norm.push('-');
    }
    norm.push_str(&digits);
    norm.push('.');
    norm.push_str(frac);
    if let Some(e) = exp {
        norm.push('e');
        norm.push_str(e);
    }
    norm.parse::<f64>().ok()
}

/// Insert `sep` every 3 digits from the right into an ASCII digit string.
fn insert_thousands_sep(digits: &str, sep: char) -> String {
    let len = digits.len();
    if len <= 3 {
        return digits.to_string();
    }
    let mut out = String::with_capacity(len + (len - 1) / 3 * sep.len_utf8());
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(sep);
        }
        out.push(ch);
    }
    out
}

/// Check whether a string is a valid template placeholder identifier.
fn is_placeholder_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_alphanumeric() || c == '_')
}

/// Dynamic structure builder for `JoinText`.
pub(crate) fn join_structure(facts: &Json) -> Json {
    let n =
        facts.get("count").and_then(Json::as_i64).unwrap_or(JOIN_DEFAULT_INPUTS).clamp(0, JOIN_MAX_INPUTS);
    let inputs: Vec<Json> = (0..n)
        .map(|i| {
            json!({
                "description": format!("Text input {i} appended after items."),
                "name": format!("text_{i}"),
                "required": false,
                "type": "any"
            })
        })
        .collect();
    json!({
        "controls": [],
        "inputs": inputs,
        "outputs": []
    })
}

/// Dynamic structure builder for `TextTemplate`.
pub(crate) fn template_structure(facts: &Json) -> Json {
    let names: Vec<String> = facts
        .get("names")
        .and_then(Json::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Json::as_str)
                .filter(|n| is_placeholder_name(n) && !TEMPLATE_RESERVED.contains(n))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let inputs: Vec<Json> = names
        .into_iter()
        .map(|name| {
            json!({
                "description": format!("Value for {{{name}}}. Overrides the values dictionary when connected."),
                "name": name,
                "required": false,
                "type": "any"
            })
        })
        .collect();
    json!({
        "controls": [],
        "inputs": inputs,
        "outputs": []
    })
}

/// Best-effort extraction of valid placeholder names from a template string.
/// Ignores unclosed braces, empty braces, and invalid names so `facts()` never
/// errors while a user is mid-edit.
fn extract_template_names(template: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                if bytes.get(i + 1) == Some(&b'{') {
                    i += 2;
                    continue;
                }
                let start = i + 1;
                let mut j = start;
                while j < bytes.len() && bytes[j] != b'}' && bytes[j] != b'{' {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'}' {
                    let inner = &template[start..j];
                    let name = inner.split_once(':').map_or(inner, |(n, _)| n);
                    if is_placeholder_name(name)
                        && !TEMPLATE_RESERVED.contains(&name)
                        && seen.insert(name.to_string())
                    {
                        names.push(name.to_string());
                    }
                    i = j + 1;
                } else {
                    i = start;
                }
            }
            b'}' if bytes.get(i + 1) == Some(&b'}') => {
                i += 2;
            }
            _ => {
                i += 1;
            }
        }
    }
    names
}

// --- 1. JoinText ------------------------------------------------------------

struct JoinHooks;
impl Hooks for JoinHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        let count = py::int_for("Inputs", get(values, "count"))
            .unwrap_or(JOIN_DEFAULT_INPUTS)
            .clamp(0, JOIN_MAX_INPUTS);
        Ok(Value::from_json(&json!({"count": count})))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        shape(&declaration("JoinText"), &join_structure(&facts.to_json().unwrap_or(Json::Null)))
    }
}

/// `JoinText`: joins an optional list followed by `text_0..text_n`.
#[derive(Default)]
pub struct JoinText;
impl Kernel for JoinText {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        check_cancel(ctx)?;
        let count_val = get_or(inputs, "count", Value::Int(JOIN_DEFAULT_INPUTS));
        let count = py::int_for("Inputs", &count_val).map_err(err)?;
        if !(0..=JOIN_MAX_INPUTS).contains(&count) {
            return Err(err(format!("Inputs must be between 0 and {JOIN_MAX_INPUTS}, got {count}.")));
        }
        let sep = text_or(inputs, "separator", "Separator", "")?.unwrap_or("");
        let skip_empty = bool_setting(inputs, "skip_empty", "Skip Empty", false)?;

        let mut parts: Vec<String> = Vec::new();
        let mut total_bytes: usize = 0;
        let mut any_provided = false;

        let items = get(inputs, "items");
        if !items.is_none() {
            any_provided = true;
            let Value::List(list) = items else {
                return Err(err(format!("Items must be a list, got {}.", py::type_with_article(items))));
            };
            parts.reserve(list.len() + count as usize);
            for (idx, item) in list.iter().enumerate() {
                if idx.is_multiple_of(CANCEL_EVERY) {
                    check_cancel(ctx)?;
                }
                let s = py::str(item);
                if skip_empty && s.is_empty() {
                    continue;
                }
                total_bytes += s.len();
                parts.push(s);
            }
        }

        for i in 0..count {
            let v = get(inputs, &format!("text_{i}"));
            if v.is_none() {
                continue;
            }
            any_provided = true;
            let s = py::str(v);
            if skip_empty && s.is_empty() {
                continue;
            }
            total_bytes += s.len();
            parts.push(s);
        }

        if !any_provided && count > 0 {
            ctx.display("status", "Waiting for items or text");
            return out([("text", Value::None)]);
        }

        let sep_total = if parts.len() > 1 { sep.len().saturating_mul(parts.len() - 1) } else { 0 };
        let mut result = String::with_capacity(total_bytes.saturating_add(sep_total));
        for (idx, part) in parts.iter().enumerate() {
            if idx.is_multiple_of(CANCEL_EVERY) {
                check_cancel(ctx)?;
            }
            if idx > 0 {
                result.push_str(sep);
            }
            result.push_str(part);
        }
        ctx.display("status", format!("Joined {} item(s).", parts.len()));
        out([("text", Value::str(result))])
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(JoinHooks))
    }
}

// --- 2. SplitText -----------------------------------------------------------

/// Split text on `\r\n`, `\n`, and `\r`, respecting `max_splits` (0 = unlimited).
fn split_line_breaks<'a>(
    text: &'a str,
    max_splits: usize,
    ctx: &Context,
) -> Result<Vec<&'a str>, KernelError> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut i = 0;
    let mut splits = 0;
    let mut ticks = 0usize;
    while i < bytes.len() {
        ticks += 1;
        if ticks.is_multiple_of(CANCEL_EVERY) {
            check_cancel(ctx)?;
        }
        if max_splits > 0 && splits >= max_splits {
            break;
        }
        if bytes[i] == b'\r' {
            parts.push(&text[start..i]);
            splits += 1;
            if bytes.get(i + 1) == Some(&b'\n') {
                i += 2;
            } else {
                i += 1;
            }
            start = i;
        } else if bytes[i] == b'\n' {
            parts.push(&text[start..i]);
            splits += 1;
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    parts.push(&text[start..]);
    Ok(parts)
}

/// Split text on runs of Unicode whitespace, skipping leading/trailing runs
/// (matching standard `split(None, maxsplit)`).
fn split_on_whitespace<'a>(
    text: &'a str,
    max_splits: usize,
    ctx: &Context,
) -> Result<Vec<&'a str>, KernelError> {
    let mut parts = Vec::new();
    let mut chars = text.char_indices();
    let mut ticks = 0usize;
    let mut splits = 0;
    let mut word_start: Option<usize> = None;

    while let Some((idx, ch)) = chars.next() {
        ticks += 1;
        if ticks.is_multiple_of(CANCEL_EVERY) {
            check_cancel(ctx)?;
        }
        if ch.is_whitespace() {
            if let Some(start) = word_start.take() {
                parts.push(&text[start..idx]);
                splits += 1;
                if max_splits > 0 && splits >= max_splits {
                    // Keep remainder trimmed of leading whitespace only.
                    for (ridx, rch) in chars.by_ref() {
                        ticks += 1;
                        if ticks.is_multiple_of(CANCEL_EVERY) {
                            check_cancel(ctx)?;
                        }
                        if !rch.is_whitespace() {
                            parts.push(&text[ridx..]);
                            return Ok(parts);
                        }
                    }
                    return Ok(parts);
                }
            }
        } else if word_start.is_none() {
            word_start = Some(idx);
        }
    }
    if let Some(start) = word_start {
        parts.push(&text[start..]);
    }
    Ok(parts)
}

/// `SplitText`: splits text by separator, line breaks, blank space, regex, or grapheme characters.
#[derive(Default)]
pub struct SplitText;
impl Kernel for SplitText {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        check_cancel(ctx)?;
        let Some(text) = require_text("Text", get(inputs, "text"))? else {
            ctx.display("status", "Waiting for Text");
            return out([("list", Value::None)]);
        };
        let mode = choice_setting(inputs, "mode", "Mode", "separator")?;
        let sep = text_or(inputs, "separator", "Separator", ",")?.unwrap_or("");
        let max_splits_i =
            py::int_for("Max Splits", &get_or(inputs, "max_splits", Value::Int(0))).map_err(err)?;
        if max_splits_i < 0 {
            return Err(err(format!("Max Splits must be 0 or greater, got {max_splits_i}.")));
        }
        let max_splits = max_splits_i as usize;
        let trim = bool_setting(inputs, "trim", "Trim Parts", false)?;
        let drop_empty = bool_setting(inputs, "drop_empty", "Drop Empty", false)?;

        let raw_parts: Vec<&str> = match mode {
            "separator" => {
                if sep.is_empty() {
                    return Err(err(
                        "Separator cannot be empty. Choose the Characters mode to split into characters.",
                    ));
                }
                let mut parts = Vec::new();
                let mut start = 0;
                for (splits, (idx, matched)) in text.match_indices(sep).enumerate() {
                    if splits.is_multiple_of(CANCEL_EVERY) {
                        check_cancel(ctx)?;
                    }
                    if max_splits > 0 && splits >= max_splits {
                        break;
                    }
                    parts.push(&text[start..idx]);
                    start = idx + matched.len();
                }
                parts.push(&text[start..]);
                parts
            }
            "lines" => split_line_breaks(text, max_splits, ctx)?,
            "whitespace" => split_on_whitespace(text, max_splits, ctx)?,
            "characters" => {
                let mut parts = Vec::new();
                let mut consumed = 0;
                for (splits, g) in text.graphemes(true).enumerate() {
                    if splits.is_multiple_of(CANCEL_EVERY) {
                        check_cancel(ctx)?;
                    }
                    if max_splits > 0 && splits >= max_splits {
                        parts.push(&text[consumed..]);
                        consumed = text.len();
                        break;
                    }
                    parts.push(g);
                    consumed += g.len();
                }
                let _ = consumed;
                parts
            }
            "regex" => {
                if sep.is_empty() {
                    return Err(err(
                        "Separator cannot be empty. Choose the Characters mode to split into characters.",
                    ));
                }
                let re = compile_regex(sep, true, false, false)?;
                let mut parts = Vec::new();
                let mut start = 0;
                for (splits, m) in re.find_iter(text).enumerate() {
                    if splits.is_multiple_of(CANCEL_EVERY) {
                        check_cancel(ctx)?;
                    }
                    if max_splits > 0 && splits >= max_splits {
                        break;
                    }
                    parts.push(&text[start..m.start()]);
                    start = m.end();
                }
                parts.push(&text[start..]);
                parts
            }
            other => {
                return Err(err(format!(
                    "Unknown Mode '{other}'. Choose Separator, Line breaks, Blank space, Regex, or Characters."
                )));
            }
        };

        let mut list = Vec::with_capacity(raw_parts.len());
        for (idx, p) in raw_parts.into_iter().enumerate() {
            if idx.is_multiple_of(CANCEL_EVERY) {
                check_cancel(ctx)?;
            }
            let s = if trim { p.trim() } else { p };
            if drop_empty && s.is_empty() {
                continue;
            }
            list.push(Value::str(s));
        }
        ctx.display("status", format!("Split into {} part(s).", list.len()));
        out([("list", Value::list(list))])
    }
}

// --- 3. ReplaceText ---------------------------------------------------------

/// `ReplaceText`: plain text or regex find-and-replace with count.
#[derive(Default)]
pub struct ReplaceText;
impl Kernel for ReplaceText {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        check_cancel(ctx)?;
        let Some(text) = require_text("Text", get(inputs, "text"))? else {
            ctx.display("status", "Waiting for Text");
            return out([("text", Value::None), ("count", Value::None)]);
        };
        let Some(find) = require_text("Find", get(inputs, "find"))? else {
            ctx.display("status", "Waiting for Find");
            return out([("text", Value::None), ("count", Value::None)]);
        };
        if find.is_empty() {
            return Err(err("Find cannot be empty."));
        }
        let Some(replace_with) = text_or(inputs, "replace_with", "Replace With", "")? else {
            ctx.display("status", "Waiting for Replace With");
            return out([("text", Value::None), ("count", Value::None)]);
        };
        let use_regex = bool_setting(inputs, "use_regex", "Use Regex", false)?;
        let match_case = bool_setting(inputs, "match_case", "Match Case", true)?;
        let replace_all = bool_setting(inputs, "replace_all", "Replace All", true)?;

        let mut count: i64 = 0;
        let result = if use_regex {
            let re = compile_regex(find, match_case, false, false)?;
            let mut out_s = String::with_capacity(text.len());
            let mut last = 0;
            for (idx, caps) in re.captures_iter(text).enumerate() {
                if idx.is_multiple_of(CANCEL_EVERY) {
                    check_cancel(ctx)?;
                }
                let m = caps.get(0).expect("capture 0 always exists");
                out_s.push_str(&text[last..m.start()]);
                caps.expand(replace_with, &mut out_s);
                last = m.end();
                count += 1;
                if !replace_all {
                    break;
                }
            }
            out_s.push_str(&text[last..]);
            out_s
        } else if match_case {
            let mut out_s = String::with_capacity(text.len());
            let mut last = 0;
            for (idx, (start, matched)) in text.match_indices(find).enumerate() {
                if idx.is_multiple_of(CANCEL_EVERY) {
                    check_cancel(ctx)?;
                }
                out_s.push_str(&text[last..start]);
                out_s.push_str(replace_with);
                last = start + matched.len();
                count += 1;
                if !replace_all {
                    break;
                }
            }
            out_s.push_str(&text[last..]);
            out_s
        } else {
            let escaped = regex::escape(find);
            let re = compile_regex(&escaped, false, false, false)?;
            let mut out_s = String::with_capacity(text.len());
            let mut last = 0;
            for (idx, m) in re.find_iter(text).enumerate() {
                if idx.is_multiple_of(CANCEL_EVERY) {
                    check_cancel(ctx)?;
                }
                out_s.push_str(&text[last..m.start()]);
                out_s.push_str(replace_with);
                last = m.end();
                count += 1;
                if !replace_all {
                    break;
                }
            }
            out_s.push_str(&text[last..]);
            out_s
        };

        ctx.display("status", format!("Replaced {count} match(es)."));
        out([("text", Value::str(result)), ("count", Value::Int(count))])
    }
}

// --- 4. RegexMatch ----------------------------------------------------------

/// `RegexMatch`: whole matches and the first match's capture groups.
#[derive(Default)]
pub struct RegexMatch;
impl Kernel for RegexMatch {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        check_cancel(ctx)?;
        let Some(text) = require_text("Text", get(inputs, "text"))? else {
            ctx.display("status", "Waiting for Text");
            return out([("found", Value::None), ("matches", Value::None), ("groups", Value::None)]);
        };
        let Some(pattern) = require_text("Pattern", get(inputs, "pattern"))? else {
            ctx.display("status", "Waiting for Pattern");
            return out([("found", Value::None), ("matches", Value::None), ("groups", Value::None)]);
        };
        let match_case = bool_setting(inputs, "match_case", "Match Case", true)?;
        let multi_line = bool_setting(inputs, "multi_line", "Multi-Line", false)?;
        let dot_newline = bool_setting(inputs, "dot_matches_newline", "Dot Matches Line Breaks", false)?;
        let limit_i = py::int_for("Match Limit", &get_or(inputs, "limit", Value::Int(1000))).map_err(err)?;
        if limit_i < 1 {
            return Err(err(format!("Match Limit must be at least 1, got {limit_i}.")));
        }
        let limit = limit_i as usize;

        let re = compile_regex(pattern, match_case, multi_line, dot_newline)?;

        let groups = match re.captures(text) {
            Some(caps) => caps
                .iter()
                .skip(1)
                .map(|m| match m {
                    Some(m) => Value::str(m.as_str()),
                    None => Value::None,
                })
                .collect(),
            None => {
                ctx.display("status", "No matches found.");
                return out([
                    ("found", Value::Bool(false)),
                    ("matches", Value::list(Vec::new())),
                    ("groups", Value::list(Vec::new())),
                ]);
            }
        };

        let mut matches = Vec::new();
        let mut limit_reached = false;
        for (idx, m) in re.find_iter(text).enumerate() {
            if idx.is_multiple_of(CANCEL_EVERY) {
                check_cancel(ctx)?;
            }
            if matches.len() >= limit {
                limit_reached = true;
                break;
            }
            matches.push(Value::str(m.as_str()));
        }

        if limit_reached {
            ctx.display("status", format!("Reached match limit of {limit}."));
        } else {
            ctx.display("status", format!("Found {} match(es).", matches.len()));
        }

        out([
            ("found", Value::Bool(!matches.is_empty())),
            ("matches", Value::list(matches)),
            ("groups", Value::list(groups)),
        ])
    }
}

// --- 5. TextTemplate --------------------------------------------------------

struct TemplateHooks;
impl Hooks for TemplateHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        let names = match get(values, "template") {
            Value::Str(s) => extract_template_names(s),
            _ => Vec::new(),
        };
        Ok(Value::from_json(&json!({"names": names})))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        shape(&declaration("TextTemplate"), &template_structure(&facts.to_json().unwrap_or(Json::Null)))
    }
}

enum FormatSpec {
    Fixed(usize),
    ThousandsComma,
    ZeroPadInt(usize),
}

fn parse_format_spec(name: &str, spec: &str) -> Result<FormatSpec, KernelError> {
    if spec == "," {
        return Ok(FormatSpec::ThousandsComma);
    }
    if let Some(rest) = spec.strip_prefix('.').and_then(|s| s.strip_suffix('f'))
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        let prec = rest.parse::<usize>().map_err(|_| {
            err(format!("Decimal precision in '{{{name}:{spec}}}' is too large (maximum 100)."))
        })?;
        if prec > 100 {
            return Err(err(format!("Decimal precision in '{{{name}:{spec}}}' is too large (maximum 100).")));
        }
        return Ok(FormatSpec::Fixed(prec));
    }
    if let Some(rest) = spec.strip_prefix('0').and_then(|s| s.strip_suffix('d'))
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        let width = rest
            .parse::<usize>()
            .map_err(|_| err(format!("Width in '{{{name}:{spec}}}' is too large (maximum 1000).")))?;
        if !(1..=1_000).contains(&width) {
            return Err(err(format!("Width in '{{{name}:{spec}}}' must be between 1 and 1000.")));
        }
        return Ok(FormatSpec::ZeroPadInt(width));
    }
    Err(err(format!(
        "Unsupported format '{spec}' for '{name}'. Allowed formats: .Nf (for example .2f), , (thousands commas), and 0Nd (for example 05d)."
    )))
}

fn format_template_value(
    name: &str,
    val: &Value,
    spec: Option<(&str, FormatSpec)>,
) -> Result<String, KernelError> {
    let Some((raw_spec, parsed)) = spec else {
        return Ok(py::str(val));
    };
    match parsed {
        FormatSpec::Fixed(prec) => match val {
            Value::Int(i) => Ok(format_int_fixed(*i, prec)),
            other => {
                let f = py::float_for(name, other).map_err(err)?;
                Ok(format!("{f:.prec$}"))
            }
        },
        FormatSpec::ThousandsComma => match val {
            Value::Int(i) => Ok(int_commas(i128::from(*i))),
            other => {
                let f = py::float_for(name, other).map_err(err)?;
                Ok(format_float_with_sep(f, '.', Some(',')))
            }
        },
        FormatSpec::ZeroPadInt(width) => {
            let i = match val {
                Value::Int(i) => *i,
                Value::Float(_) => {
                    return Err(err(format!(
                        "{name} must be an integer for format '{raw_spec}', got a float."
                    )));
                }
                other => py::int_for(name, other).map_err(err)?,
            };
            Ok(format_zero_pad_int(i, width))
        }
    }
}

fn format_int_fixed(i: i64, prec: usize) -> String {
    if prec == 0 {
        return i.to_string();
    }
    let mut s = i.to_string();
    s.push('.');
    s.extend(std::iter::repeat_n('0', prec));
    s
}

fn format_zero_pad_int(i: i64, width: usize) -> String {
    let digits = i.unsigned_abs().to_string();
    if i < 0 {
        let pad = width.saturating_sub(digits.len() + 1);
        let mut s = String::with_capacity(1 + pad + digits.len());
        s.push('-');
        s.extend(std::iter::repeat_n('0', pad));
        s.push_str(&digits);
        s
    } else {
        let pad = width.saturating_sub(digits.len());
        let mut s = String::with_capacity(pad + digits.len());
        s.extend(std::iter::repeat_n('0', pad));
        s.push_str(&digits);
        s
    }
}

fn format_float_with_sep(f: f64, dec_sep: char, thousands_sep: Option<char>) -> String {
    let s = py::float_repr(f);
    if !f.is_finite() {
        return s;
    }
    let (neg, unsigned) = if let Some(r) = s.strip_prefix('-') { (true, r) } else { (false, s.as_str()) };
    let (mantissa, exp) = match unsigned.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e)),
        None => (unsigned, None),
    };
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((ip, fp)) => (ip, Some(fp)),
        None => (mantissa, None),
    };
    let grouped = match (thousands_sep, exp) {
        (Some(sep), None) => insert_thousands_sep(int_part, sep),
        _ => int_part.to_string(),
    };
    let mut out_s = String::with_capacity(grouped.len() + 16);
    if neg {
        out_s.push('-');
    }
    out_s.push_str(&grouped);
    if let Some(fp) = frac_part {
        out_s.push(dec_sep);
        out_s.push_str(fp);
    }
    if let Some(e) = exp {
        out_s.push('e');
        out_s.push_str(e);
    }
    out_s
}

enum TemplatePiece<'a> {
    Literal(&'a str),
    Field { name: &'a str, spec: Option<(&'a str, FormatSpec)> },
}

/// `TextTemplate`: formats `{name}` placeholders using connected ports (priority) or `values` dict.
#[derive(Default)]
pub struct TextTemplate;
impl Kernel for TextTemplate {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        check_cancel(ctx)?;
        let Some(template) = require_text("Template", get(inputs, "template"))? else {
            ctx.display("status", "Waiting for Template");
            return out([("text", Value::None)]);
        };
        let values_dict = match get(inputs, "values") {
            Value::None => None,
            Value::Map(m) => Some(m),
            other => {
                return Err(err(format!(
                    "Values must be a dictionary, got {}.",
                    py::type_with_article(other)
                )));
            }
        };

        let mut pieces: Vec<TemplatePiece<'_>> = Vec::new();
        let mut missing: Vec<String> = Vec::new();
        let mut missing_seen: HashSet<String> = HashSet::new();

        let bytes = template.as_bytes();
        let mut i = 0;
        let mut lit_start = 0;
        let mut char_pos = 1usize;
        let mut ticks = 0usize;

        while i < bytes.len() {
            ticks += 1;
            if ticks.is_multiple_of(CANCEL_EVERY) {
                check_cancel(ctx)?;
            }
            match bytes[i] {
                b'{' => {
                    if i > lit_start {
                        pieces.push(TemplatePiece::Literal(&template[lit_start..i]));
                    }
                    if bytes.get(i + 1) == Some(&b'{') {
                        pieces.push(TemplatePiece::Literal("{"));
                        i += 2;
                        char_pos += 2;
                        lit_start = i;
                        continue;
                    }
                    let open_pos = char_pos;
                    let start = i + 1;
                    let mut j = start;
                    let mut end_pos = char_pos + 1;
                    while j < bytes.len() && bytes[j] != b'}' {
                        let ch = template[j..].chars().next().expect("valid utf-8");
                        if ch == '{' {
                            return Err(err(format!(
                                "Unclosed opening brace '{{' at position {open_pos}. Use '{{{{' for a literal brace."
                            )));
                        }
                        j += ch.len_utf8();
                        end_pos += 1;
                    }
                    if j >= bytes.len() {
                        return Err(err(format!(
                            "Unclosed opening brace '{{' at position {open_pos}. Use '{{{{' for a literal brace."
                        )));
                    }
                    let inner = &template[start..j];
                    if inner.is_empty() {
                        return Err(err(format!("Empty placeholder '{{}}' at position {open_pos}.")));
                    }
                    let (name, raw_spec) = match inner.split_once(':') {
                        Some((n, s)) => (n, Some(s)),
                        None => (inner, None),
                    };
                    if !is_placeholder_name(name) {
                        return Err(err(format!(
                            "Invalid placeholder name '{name}' at position {open_pos}."
                        )));
                    }
                    let spec = match raw_spec {
                        Some(s) => Some((s, parse_format_spec(name, s)?)),
                        None => None,
                    };
                    let has_port = !TEMPLATE_RESERVED.contains(&name) && !get(inputs, name).is_none();
                    let has_dict = values_dict.is_some_and(|m| m.get(name).is_some_and(|v| !v.is_none()));
                    if !has_port && !has_dict && missing_seen.insert(name.to_string()) {
                        missing.push(name.to_string());
                    }
                    pieces.push(TemplatePiece::Field { name, spec });
                    i = j + 1;
                    char_pos = end_pos + 1;
                    lit_start = i;
                }
                b'}' => {
                    if i > lit_start {
                        pieces.push(TemplatePiece::Literal(&template[lit_start..i]));
                    }
                    if bytes.get(i + 1) == Some(&b'}') {
                        pieces.push(TemplatePiece::Literal("}"));
                        i += 2;
                        char_pos += 2;
                        lit_start = i;
                    } else {
                        return Err(err(format!(
                            "Unmatched closing brace '}}' at position {char_pos}. Use '}}}}' for a literal brace."
                        )));
                    }
                }
                _ => {
                    let ch = template[i..].chars().next().expect("valid utf-8");
                    i += ch.len_utf8();
                    char_pos += 1;
                }
            }
        }
        if lit_start < bytes.len() {
            pieces.push(TemplatePiece::Literal(&template[lit_start..]));
        }

        if !missing.is_empty() {
            return Err(err(format!("Missing template value(s): {}.", missing.join(", "))));
        }

        let mut result = String::with_capacity(template.len());
        for (idx, piece) in pieces.into_iter().enumerate() {
            if idx.is_multiple_of(CANCEL_EVERY) {
                check_cancel(ctx)?;
            }
            match piece {
                TemplatePiece::Literal(s) => result.push_str(s),
                TemplatePiece::Field { name, spec } => {
                    let val = if !TEMPLATE_RESERVED.contains(&name) && !get(inputs, name).is_none() {
                        get(inputs, name)
                    } else {
                        values_dict.and_then(|m| m.get(name)).expect("checked present above")
                    };
                    let formatted = format_template_value(name, val, spec)?;
                    result.push_str(&formatted);
                }
            }
        }
        ctx.display("status", "Formatted template.");
        out([("text", Value::str(result))])
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(TemplateHooks))
    }
}

// --- 6. ChangeCase ----------------------------------------------------------

/// Split text into Unicode words, splitting on non-alphanumeric separators as
/// well as camelCase and ACRONYMWord boundaries, in a single O(1)-space pass.
fn split_case_words<'a>(text: &'a str, ctx: &Context) -> Result<Vec<&'a str>, KernelError> {
    let mut words = Vec::new();
    let mut iter = text.char_indices().peekable();
    let mut start: Option<usize> = None;
    let mut prev: Option<char> = None;
    let mut ticks = 0usize;

    while let Some((byte_idx, ch)) = iter.next() {
        ticks += 1;
        if ticks.is_multiple_of(CANCEL_EVERY) {
            check_cancel(ctx)?;
        }
        if !ch.is_alphanumeric() {
            if let Some(s) = start.take() {
                words.push(&text[s..byte_idx]);
            }
            prev = Some(ch);
            continue;
        }
        if let Some(s) = start {
            let p = prev.expect("prev exists when word is open");
            let next_is_lower = iter.peek().is_some_and(|(_, n)| n.is_lowercase());
            let boundary = (ch.is_uppercase() && (p.is_lowercase() || p.is_ascii_digit()))
                || (ch.is_uppercase() && p.is_uppercase() && next_is_lower);
            if boundary {
                words.push(&text[s..byte_idx]);
                start = Some(byte_idx);
            }
        } else {
            start = Some(byte_idx);
        }
        prev = Some(ch);
    }
    if let Some(s) = start {
        words.push(&text[s..]);
    }
    Ok(words)
}

fn push_capitalized(out_s: &mut String, word: &str) {
    let mut chars = word.chars();
    if let Some(first) = chars.next() {
        for uc in first.to_uppercase() {
            out_s.push(uc);
        }
        for rest in chars {
            for lc in rest.to_lowercase() {
                out_s.push(lc);
            }
        }
    }
}

fn push_lower(out_s: &mut String, word: &str) {
    for ch in word.chars() {
        for lc in ch.to_lowercase() {
            out_s.push(lc);
        }
    }
}

fn push_upper(out_s: &mut String, word: &str) {
    for ch in word.chars() {
        for uc in ch.to_uppercase() {
            out_s.push(uc);
        }
    }
}

/// `ChangeCase`: Unicode-aware case conversion.
#[derive(Default)]
pub struct ChangeCase;
impl Kernel for ChangeCase {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        check_cancel(ctx)?;
        let Some(text) = require_text("Text", get(inputs, "text"))? else {
            ctx.display("status", "Waiting for Text");
            return out([("text", Value::None)]);
        };
        let case = choice_setting(inputs, "case", "Case", "lower")?;
        let result = match case {
            "lower" => {
                let mut out_s = String::with_capacity(text.len());
                for (i, ch) in text.chars().enumerate() {
                    if i.is_multiple_of(CANCEL_EVERY) {
                        check_cancel(ctx)?;
                    }
                    for lc in ch.to_lowercase() {
                        out_s.push(lc);
                    }
                }
                out_s
            }
            "upper" => {
                let mut out_s = String::with_capacity(text.len());
                for (i, ch) in text.chars().enumerate() {
                    if i.is_multiple_of(CANCEL_EVERY) {
                        check_cancel(ctx)?;
                    }
                    for uc in ch.to_uppercase() {
                        out_s.push(uc);
                    }
                }
                out_s
            }
            "title" => {
                let mut out_s = String::with_capacity(text.len());
                let mut new_word = true;
                let mut iter = text.chars().peekable();
                let mut prev: Option<char> = None;
                let mut i = 0usize;
                while let Some(ch) = iter.next() {
                    if i.is_multiple_of(CANCEL_EVERY) {
                        check_cancel(ctx)?;
                    }
                    i += 1;
                    if ch.is_alphanumeric() {
                        if new_word {
                            for uc in ch.to_uppercase() {
                                out_s.push(uc);
                            }
                            new_word = false;
                        } else {
                            for lc in ch.to_lowercase() {
                                out_s.push(lc);
                            }
                        }
                    } else {
                        out_s.push(ch);
                        // Keep contractions like "don't" or "it's" as one word.
                        let in_contraction = matches!(ch, '\'' | '\u{2019}')
                            && prev.is_some_and(char::is_alphabetic)
                            && iter.peek().is_some_and(|n| n.is_alphabetic());
                        if !in_contraction {
                            new_word = true;
                        }
                    }
                    prev = Some(ch);
                }
                out_s
            }
            "sentence" => {
                let mut out_s = String::with_capacity(text.len());
                let mut cap_next = true;
                let mut saw_end_punct = false;
                for (i, ch) in text.chars().enumerate() {
                    if i.is_multiple_of(CANCEL_EVERY) {
                        check_cancel(ctx)?;
                    }
                    if ch.is_alphabetic() {
                        if cap_next {
                            for uc in ch.to_uppercase() {
                                out_s.push(uc);
                            }
                            cap_next = false;
                        } else {
                            for lc in ch.to_lowercase() {
                                out_s.push(lc);
                            }
                        }
                        saw_end_punct = false;
                    } else if matches!(ch, '.' | '!' | '?') {
                        out_s.push(ch);
                        saw_end_punct = true;
                    } else if ch.is_whitespace() {
                        out_s.push(ch);
                        if saw_end_punct {
                            cap_next = true;
                            saw_end_punct = false;
                        }
                    } else {
                        out_s.push(ch);
                        saw_end_punct = false;
                    }
                }
                out_s
            }
            "camel" | "pascal" | "snake" | "kebab" | "constant" => {
                let words = split_case_words(text, ctx)?;
                let mut out_s = String::with_capacity(text.len());
                for (i, word) in words.into_iter().enumerate() {
                    if i.is_multiple_of(CANCEL_EVERY) {
                        check_cancel(ctx)?;
                    }
                    match case {
                        "camel" => {
                            if i == 0 {
                                push_lower(&mut out_s, word);
                            } else {
                                push_capitalized(&mut out_s, word);
                            }
                        }
                        "pascal" => push_capitalized(&mut out_s, word),
                        "snake" => {
                            if i > 0 {
                                out_s.push('_');
                            }
                            push_lower(&mut out_s, word);
                        }
                        "kebab" => {
                            if i > 0 {
                                out_s.push('-');
                            }
                            push_lower(&mut out_s, word);
                        }
                        _ => {
                            if i > 0 {
                                out_s.push('_');
                            }
                            push_upper(&mut out_s, word);
                        }
                    }
                }
                out_s
            }
            other => {
                return Err(err(format!(
                    "Unknown Case '{other}'. Choose lower, upper, title, sentence, camel, pascal, snake, kebab, or constant."
                )));
            }
        };
        ctx.display("status", format!("Converted to {case}."));
        out([("text", Value::str(result))])
    }
}

// --- 7. TrimText ------------------------------------------------------------

/// Collapse inner runs of Unicode whitespace between the first and last
/// non-whitespace characters to a single ASCII space `' '`.
fn collapse_inner_whitespace(s: &str, ctx: &Context) -> Result<String, KernelError> {
    let Some(first) = s.find(|c: char| !c.is_whitespace()) else {
        return Ok(s.to_string());
    };
    let last_start = s.rfind(|c: char| !c.is_whitespace()).expect("non-empty match exists");
    let last_end = last_start + s[last_start..].chars().next().expect("valid char").len_utf8();
    let prefix = &s[..first];
    let middle = &s[first..last_end];
    let suffix = &s[last_end..];

    let mut out_s = String::with_capacity(s.len());
    out_s.push_str(prefix);
    let mut in_ws = false;
    for (i, ch) in middle.chars().enumerate() {
        if i.is_multiple_of(CANCEL_EVERY) {
            check_cancel(ctx)?;
        }
        if ch.is_whitespace() {
            if !in_ws {
                out_s.push(' ');
                in_ws = true;
            }
        } else {
            out_s.push(ch);
            in_ws = false;
        }
    }
    out_s.push_str(suffix);
    Ok(out_s)
}

/// `TrimText`: trims blank space or chosen characters and optionally collapses inner whitespace.
#[derive(Default)]
pub struct TrimText;
impl Kernel for TrimText {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        check_cancel(ctx)?;
        let Some(text) = require_text("Text", get(inputs, "text"))? else {
            ctx.display("status", "Waiting for Text");
            return out([("text", Value::None)]);
        };
        let side = choice_setting(inputs, "side", "Side", "both")?;
        let trim_what = choice_setting(inputs, "trim_what", "Trim", "whitespace")?;
        let chars_str = text_or(inputs, "chars", "Characters", "")?.unwrap_or("");
        let collapse = bool_setting(inputs, "collapse_whitespace", "Collapse Inner Blank Space", false)?;

        let trimmed: &str = match trim_what {
            "whitespace" => match side {
                "both" => text.trim(),
                "start" => text.trim_start(),
                "end" => text.trim_end(),
                other => {
                    return Err(err(format!("Unknown Side '{other}'. Choose both, start, or end.")));
                }
            },
            "chars" => {
                if chars_str.is_empty() {
                    if !matches!(side, "both" | "start" | "end") {
                        return Err(err(format!("Unknown Side '{side}'. Choose both, start, or end.")));
                    }
                    text
                } else {
                    let set: HashSet<char> = chars_str.chars().collect();
                    let pred = |c: char| set.contains(&c);
                    match side {
                        "both" => text.trim_matches(pred),
                        "start" => text.trim_start_matches(pred),
                        "end" => text.trim_end_matches(pred),
                        other => {
                            return Err(err(format!("Unknown Side '{other}'. Choose both, start, or end.")));
                        }
                    }
                }
            }
            other => {
                return Err(err(format!("Unknown Trim mode '{other}'. Choose whitespace or chars.")));
            }
        };

        let result = if collapse { collapse_inner_whitespace(trimmed, ctx)? } else { trimmed.to_string() };
        out([("text", Value::str(result))])
    }
}

// --- 8. TextLength ----------------------------------------------------------

/// Count lines delimited by `\r\n`, `\n`, or `\r`.
/// Empty text has 0 lines; `"a\n"` has 1; `"a\nb"` has 2.
fn count_lines(text: &str, ctx: &Context) -> Result<usize, KernelError> {
    if text.is_empty() {
        return Ok(0);
    }
    let bytes = text.as_bytes();
    let mut lines = 0usize;
    let mut i = 0usize;
    let mut ticks = 0usize;
    while i < bytes.len() {
        ticks += 1;
        if ticks.is_multiple_of(CANCEL_EVERY) {
            check_cancel(ctx)?;
        }
        if bytes[i] == b'\r' {
            lines += 1;
            if bytes.get(i + 1) == Some(&b'\n') {
                i += 2;
            } else {
                i += 1;
            }
        } else if bytes[i] == b'\n' {
            lines += 1;
            i += 1;
        } else {
            i += 1;
        }
    }
    // If the text does not end with a line break, count the final line.
    if !matches!(bytes.last(), Some(b'\n' | b'\r')) {
        lines += 1;
    }
    Ok(lines)
}

/// `TextLength`: counts grapheme characters, code points, UTF-8 bytes, words, or lines.
#[derive(Default)]
pub struct TextLength;
impl Kernel for TextLength {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        check_cancel(ctx)?;
        let Some(text) = require_text("Text", get(inputs, "text"))? else {
            ctx.display("status", "Waiting for Text");
            return out([("length", Value::None)]);
        };
        let mode = choice_setting(inputs, "count_mode", "Count", "characters")?;
        let count: usize = match mode {
            "characters" => {
                let mut n = 0usize;
                for (i, _) in text.graphemes(true).enumerate() {
                    if i.is_multiple_of(CANCEL_EVERY) {
                        check_cancel(ctx)?;
                    }
                    n += 1;
                }
                n
            }
            "code_points" => {
                let mut n = 0usize;
                for (i, _) in text.chars().enumerate() {
                    if i.is_multiple_of(CANCEL_EVERY) {
                        check_cancel(ctx)?;
                    }
                    n += 1;
                }
                n
            }
            "bytes" => text.len(),
            "words" => {
                let mut n = 0usize;
                for (i, _) in text.unicode_words().enumerate() {
                    if i.is_multiple_of(CANCEL_EVERY) {
                        check_cancel(ctx)?;
                    }
                    n += 1;
                }
                n
            }
            "lines" => count_lines(text, ctx)?,
            other => {
                return Err(err(format!(
                    "Unknown Count mode '{other}'. Choose characters, code_points, bytes, words, or lines."
                )));
            }
        };
        out([("length", Value::Int(count as i64))])
    }
}

// --- 9. NumberToText --------------------------------------------------------

/// Format a number value with exact 64-bit integer support, configurable
/// decimals, thousands separator, decimal sign, and minimum zero-padded width.
#[derive(Default)]
pub struct NumberToText;
impl Kernel for NumberToText {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        check_cancel(ctx)?;
        let num = get(inputs, "number");
        if num.is_none() {
            ctx.display("status", "Waiting for Number");
            return out([("text", Value::None)]);
        }

        let decimals = py::int_for("Decimals", &get_or(inputs, "decimals", Value::Int(-1))).map_err(err)?;
        if !(-1..=100).contains(&decimals) {
            return Err(err(format!("Decimals must be between -1 and 100, got {decimals}.")));
        }
        let thousands_choice = choice_setting(inputs, "thousands_sep", "Thousands Separator", "none")?;
        let decimal_choice = choice_setting(inputs, "decimal_sep", "Decimal Sign", "dot")?;
        let min_width =
            py::int_for("Minimum Width", &get_or(inputs, "min_width", Value::Int(0))).map_err(err)?;
        if !(0..=1_000).contains(&min_width) {
            return Err(err(format!("Minimum Width must be between 0 and 1000, got {min_width}.")));
        }

        let thousands_sep = match thousands_choice {
            "none" => None,
            "comma" => Some(','),
            "dot" => Some('.'),
            "space" => Some(' '),
            "apostrophe" => Some('\''),
            other => {
                return Err(err(format!(
                    "Unknown Thousands Separator '{other}'. Choose none, comma, dot, space, or apostrophe."
                )));
            }
        };
        let decimal_sep = match decimal_choice {
            "dot" => '.',
            "comma" => ',',
            other => {
                return Err(err(format!("Unknown Decimal Sign '{other}'. Choose dot or comma.")));
            }
        };
        if thousands_sep == Some(decimal_sep) {
            return Err(err(format!("Thousands Separator and Decimal Sign cannot both be '{decimal_sep}'.")));
        }

        let min_w = min_width as usize;

        let formatted = match num {
            Value::Int(i) => format_exact_int(*i, decimals, thousands_sep, decimal_sep, min_w),
            Value::Bool(b) => format_exact_int(i64::from(*b), decimals, thousands_sep, decimal_sep, min_w),
            Value::Float(f) => format_float_full(*f, decimals, thousands_sep, decimal_sep, min_w),
            Value::Str(s) => {
                // Keep integer strings exact without routing through f64.
                let t = s.trim();
                if let Ok(i) = t.parse::<i64>() {
                    format_exact_int(i, decimals, thousands_sep, decimal_sep, min_w)
                } else {
                    let f = py::float_for("Number", num).map_err(err)?;
                    format_float_full(f, decimals, thousands_sep, decimal_sep, min_w)
                }
            }
            other => {
                return Err(err(format!("Number must be a number, got {}.", py::type_with_article(other))));
            }
        };

        out([("text", Value::str(formatted))])
    }
}

fn apply_width_and_group(
    neg: bool,
    int_digits: &str,
    frac_part: Option<&str>,
    exp_part: Option<&str>,
    thousands_sep: Option<char>,
    decimal_sep: char,
    min_width: usize,
) -> String {
    let grouped_len = match (thousands_sep, exp_part) {
        (Some(_), None) => int_digits.len() + (int_digits.len().saturating_sub(1)) / 3,
        _ => int_digits.len(),
    };
    let tail_len = frac_part.map_or(0, |f| 1 + f.len()) + exp_part.map_or(0, |e| 1 + e.len());
    let sign_len = usize::from(neg);
    let current_len = sign_len + grouped_len + tail_len;

    let mut out_s = String::with_capacity(current_len.max(min_width));
    if neg {
        out_s.push('-');
    }
    if current_len < min_width {
        let mut pad = min_width - current_len;
        // Pad leading zeros before the grouped digits so we never create ",001".
        while pad > 0 {
            out_s.push('0');
            pad -= 1;
        }
    }
    match (thousands_sep, exp_part) {
        (Some(sep), None) => out_s.push_str(&insert_thousands_sep(int_digits, sep)),
        _ => out_s.push_str(int_digits),
    }
    if let Some(fp) = frac_part {
        out_s.push(decimal_sep);
        out_s.push_str(fp);
    }
    if let Some(e) = exp_part {
        out_s.push('e');
        out_s.push_str(e);
    }
    out_s
}

fn format_exact_int(
    i: i64,
    decimals: i64,
    thousands_sep: Option<char>,
    decimal_sep: char,
    min_width: usize,
) -> String {
    let neg = i < 0;
    let digits = i.unsigned_abs().to_string();
    let zeros;
    let frac = if decimals > 0 {
        zeros = "0".repeat(decimals as usize);
        Some(zeros.as_str())
    } else {
        None
    };
    apply_width_and_group(neg, &digits, frac, None, thousands_sep, decimal_sep, min_width)
}

fn format_float_full(
    f: f64,
    decimals: i64,
    thousands_sep: Option<char>,
    decimal_sep: char,
    min_width: usize,
) -> String {
    if !f.is_finite() {
        return py::float_repr(f);
    }
    let raw = if decimals >= 0 {
        let prec = decimals as usize;
        let abs_str = format!("{:.prec$}", f.abs());
        let neg = f < 0.0 && abs_str.bytes().any(|b| matches!(b, b'1'..=b'9'));
        if neg { format!("-{abs_str}") } else { abs_str }
    } else {
        py::float_repr(f)
    };
    let (neg, unsigned) = if let Some(r) = raw.strip_prefix('-') { (true, r) } else { (false, raw.as_str()) };
    let (mantissa, exp) = match unsigned.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e)),
        None => (unsigned, None),
    };
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((ip, fp)) => (ip, Some(fp)),
        None => (mantissa, None),
    };
    apply_width_and_group(neg, int_part, frac_part, exp, thousands_sep, decimal_sep, min_width)
}

// --- 10. TextToNumber -------------------------------------------------------

enum ParseNumberError {
    Ambiguous(String),
    Invalid(String),
}

fn parse_non_finite(s: &str) -> Option<f64> {
    match s.to_ascii_lowercase().as_str() {
        "nan" => Some(f64::NAN),
        "inf" | "+inf" | "infinity" | "+infinity" => Some(f64::INFINITY),
        "-inf" | "-infinity" => Some(f64::NEG_INFINITY),
        _ => None,
    }
}

fn is_valid_exp(exp: &str) -> bool {
    let digits = exp.strip_prefix(['+', '-']).unwrap_or(exp);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn parse_plain_or_float(normalized: &str, had_decimal_or_exp: bool) -> Option<Value> {
    if !had_decimal_or_exp && let Ok(i) = normalized.parse::<i64>() {
        return Some(Value::Int(i));
    }
    normalized.parse::<f64>().ok().map(Value::Float)
}

/// Strip a single consistent grouping separator (space or apostrophe) from the
/// integer part of `unsigned`. Returns `Ok(Some(digits))` if valid grouping was
/// found, `Ok(None)` if no such separator is present, or `Err` if malformed.
fn try_strip_alt_group(int_part: &str, sep: char) -> Option<String> {
    if !int_part.contains(sep) {
        return None;
    }
    strip_thousands_groups(int_part, sep, 1)
}

fn parse_text_number(raw: &str, decimal_mode: &str) -> Result<Value, ParseNumberError> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(ParseNumberError::Invalid("Text is empty, expected a number.".into()));
    }
    if let Some(f) = parse_non_finite(s) {
        return Ok(Value::Float(f));
    }

    let (neg, unsigned) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    if unsigned.is_empty() {
        return Err(ParseNumberError::Invalid(format!("Text is not a valid number: {}.", py::str_repr(s))));
    }

    let (mantissa, exp) = match unsigned.split_once(['e', 'E']) {
        Some((m, e)) => {
            if !is_valid_exp(e) {
                return Err(ParseNumberError::Invalid(format!(
                    "Text is not a valid number: {}.",
                    py::str_repr(s)
                )));
            }
            (m, Some(e))
        }
        None => (unsigned, None),
    };
    if mantissa.is_empty() {
        return Err(ParseNumberError::Invalid(format!("Text is not a valid number: {}.", py::str_repr(s))));
    }

    // Fast path: plain ASCII digits (leading zeros allowed, e.g. "007").
    if mantissa.bytes().all(|b| b.is_ascii_digit()) {
        let mut norm = String::with_capacity(s.len());
        if neg {
            norm.push('-');
        }
        norm.push_str(mantissa);
        if let Some(e) = exp {
            norm.push('e');
            norm.push_str(e);
        }
        return parse_plain_or_float(&norm, exp.is_some()).ok_or_else(|| {
            ParseNumberError::Invalid(format!("Text is not a valid number: {}.", py::str_repr(s)))
        });
    }

    let has_dot = mantissa.contains('.');
    let has_comma = mantissa.contains(',');

    // Resolve decimal separator and thousands separator.
    let (dec_sep, group_sep): (char, Option<char>) = match decimal_mode {
        "dot" => ('.', Some(',')),
        "comma" => (',', Some('.')),
        "auto" => {
            if has_dot && has_comma {
                let last_dot = mantissa.rfind('.').expect("has_dot");
                let last_comma = mantissa.rfind(',').expect("has_comma");
                if last_dot > last_comma { ('.', Some(',')) } else { (',', Some('.')) }
            } else if has_dot || has_comma {
                let sep = if has_dot { '.' } else { ',' };
                let count = mantissa.chars().filter(|&c| c == sep).count();
                if count >= 2 {
                    // Multiple occurrences can only be thousands grouping.
                    let other = if sep == '.' { ',' } else { '.' };
                    (other, Some(sep))
                } else {
                    // Exactly one occurrence: check for ambiguity like "1,234" or "1.234".
                    let (ip, fp) = mantissa.split_once(sep).expect("count == 1");
                    if exp.is_none()
                        && fp.len() == 3
                        && fp.bytes().all(|b| b.is_ascii_digit())
                        && (1..=3).contains(&ip.len())
                        && !ip.starts_with('0')
                        && ip.bytes().all(|b| b.is_ascii_digit())
                    {
                        return Err(ParseNumberError::Ambiguous(format!(
                            "\"{s}\" is ambiguous because '{sep}' could be a decimal sign or a thousands separator. Set Decimal Sign to Dot (.) or Comma (,)."
                        )));
                    }
                    (sep, None)
                }
            } else {
                // Only space or apostrophe grouping possible.
                ('.', None)
            }
        }
        other => {
            return Err(ParseNumberError::Invalid(format!(
                "Unknown Decimal Sign '{other}'. Choose auto, dot, or comma."
            )));
        }
    };

    // Split mantissa at the decimal separator (at most once).
    let (int_raw, frac_raw) = match mantissa.split_once(dec_sep) {
        Some((ip, fp)) => {
            if fp.contains(dec_sep) || !fp.bytes().all(|b| b.is_ascii_digit()) {
                // Could be a grouped integer using dec_sep as nothing valid here.
                return Err(ParseNumberError::Invalid(format!(
                    "Text is not a valid number: {}.",
                    py::str_repr(s)
                )));
            }
            if let Some(gs) = group_sep
                && fp.contains(gs)
            {
                return Err(ParseNumberError::Invalid(format!(
                    "Text is not a valid number: {}.",
                    py::str_repr(s)
                )));
            }
            (ip, Some(fp))
        }
        None => (mantissa, None),
    };

    // Validate/strip thousands grouping on the integer part.
    let int_digits = if int_raw.is_empty() {
        // Forms like ".5" or ",5" are valid only when fractional digits exist.
        if frac_raw.is_none_or(str::is_empty) {
            return Err(ParseNumberError::Invalid(format!(
                "Text is not a valid number: {}.",
                py::str_repr(s)
            )));
        }
        "0".to_string()
    } else if int_raw.bytes().all(|b| b.is_ascii_digit()) {
        int_raw.to_string()
    } else if let Some(gs) = group_sep
        && int_raw.contains(gs)
    {
        strip_thousands_groups(int_raw, gs, 1).ok_or_else(|| {
            ParseNumberError::Invalid(format!("Text is not a valid number: {}.", py::str_repr(s)))
        })?
    } else if let Some(d) = try_strip_alt_group(int_raw, ' ') {
        d
    } else if let Some(d) = try_strip_alt_group(int_raw, '\'') {
        d
    } else {
        return Err(ParseNumberError::Invalid(format!("Text is not a valid number: {}.", py::str_repr(s))));
    };

    if frac_raw.is_some_and(str::is_empty) && int_raw.is_empty() {
        return Err(ParseNumberError::Invalid(format!("Text is not a valid number: {}.", py::str_repr(s))));
    }

    let had_dec_or_exp = frac_raw.is_some() || exp.is_some();
    let mut norm = String::with_capacity(int_digits.len() + 16);
    if neg {
        norm.push('-');
    }
    norm.push_str(&int_digits);
    if let Some(fp) = frac_raw
        && !fp.is_empty()
    {
        norm.push('.');
        norm.push_str(fp);
    }
    if let Some(e) = exp {
        norm.push('e');
        norm.push_str(e);
    }
    parse_plain_or_float(&norm, had_dec_or_exp)
        .ok_or_else(|| ParseNumberError::Invalid(format!("Text is not a valid number: {}.", py::str_repr(s))))
}

/// `TextToNumber`: parses text into an exact `i64` when possible, otherwise `f64`.
#[derive(Default)]
pub struct TextToNumber;
impl Kernel for TextToNumber {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        check_cancel(ctx)?;
        let Some(text) = require_text("Text", get(inputs, "text"))? else {
            ctx.display("status", "Waiting for Text");
            return out([("number", Value::None)]);
        };
        let decimal_mode = choice_setting(inputs, "decimal_sep", "Decimal Sign", "auto")?;
        let on_error = choice_setting(inputs, "on_error", "If Not a Number", "error")?;
        if !matches!(on_error, "error" | "none") {
            return Err(err(format!("Unknown If Not a Number mode '{on_error}'. Choose error or none.")));
        }

        match parse_text_number(text, decimal_mode) {
            Ok(v) => {
                ctx.display("status", "Parsed number.");
                out([("number", v)])
            }
            Err(ParseNumberError::Ambiguous(msg)) => Err(err(msg)),
            Err(ParseNumberError::Invalid(msg)) => {
                if on_error == "none" {
                    ctx.display("status", "Not a number.");
                    out([("number", Value::None)])
                } else {
                    Err(err(msg))
                }
            }
        }
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![
        dynamic_entry::<JoinText>("JoinText", json!({"count": JOIN_DEFAULT_INPUTS})),
        entry::<SplitText>("SplitText"),
        entry::<ReplaceText>("ReplaceText"),
        entry::<RegexMatch>("RegexMatch"),
        dynamic_entry::<TextTemplate>("TextTemplate", json!({"names": []})),
        entry::<ChangeCase>("ChangeCase"),
        entry::<TrimText>("TrimText"),
        entry::<TextLength>("TextLength"),
        entry::<NumberToText>("NumberToText"),
        entry::<TextToNumber>("TextToNumber"),
    ]
}

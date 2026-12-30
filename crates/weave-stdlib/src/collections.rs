// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The `List` and `Dictionary` nodes: item access, mutation on copy, length,
//! sorting, filtering, reversal, joining, deduplication, dictionary creation
//! and inspection, and strict RFC 8259 JSON reading and writing.
//!
//! - [`GetItem`] selects from a list by 0-based position (negative from the
//!   end) or from a dictionary by text key, or follows a nested `Path` such as
//!   `users[0].name`. Numeric text is never turned into a list position.
//! - [`SetItem`] returns a changed copy without modifying the input value.
//!   Setting at position `len` appends to a list.
//! - [`ItemCount`] returns the length of a list, dictionary, or text.
//! - [`SortList`] sorts numbers by exact mathematical value (`NaN` last in
//!   both directions) or text by Unicode order (optional case folding and
//!   natural number order). Supports `Sort by` for lists of dictionaries,
//!   placing entries without the key last. Always stable.
//! - [`FilterList`] keeps entries matching a comparison, text check, or
//!   non-emptiness. Entries that cannot be compared go to `rejected`, not to
//!   an error.
//! - [`ReverseList`] returns a reversed copy of a list.
//! - [`SliceList`] keeps the entries from a start to a stop position, every
//!   *step*-th of them, as a Python slice does.
//! - [`JoinLists`] concatenates `list_0` to `list_{count - 1}` (2 to 16).
//! - [`UniqueItems`] keeps the first occurrence of each distinct item in
//!   order and outputs its occurrence count. `1` and `1.0` match; `true` and
//!   `1` do not. `NaN` values deduplicate together. Uses hashing (O(n)
//!   average, never quadratic).
//! - [`MakeDictionary`] builds a dictionary from `key_i` / `value_i` entries
//!   (0 to 16) or from wired `keys` and `values` lists. Duplicate keys error.
//! - [`DictionaryKeys`] returns a dictionary's `keys` and `values` in order.
//! - [`ReadJson`] parses strict RFC 8259 JSON from `text` or a UTF-8 file
//!   (with or without BOM) using an iterative parser with a nesting limit.
//!   Rejects `NaN`, `Infinity`, comments, trailing commas, and integers
//!   outside `i64` with line and column in plain English. Keeps key order
//!   and reports duplicate keys in the status.
//! - [`WriteJson`] formats any JSON-compatible value (including arrays as
//!   nested lists and tables via `Opaque::as_table` as lists of row objects)
//!   and writes to a file only on **Save now** via [`write_atomic`].

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use serde_json::{Value as Json, json};
use unicode_segmentation::UnicodeSegmentation;
use weave_array::{Array, DType};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Shape, Ui};
use weave_core::value::{TableSource, Value, ValueMap};

use crate::compare::{
    Num, TWO_POW_63, cmp_num, is_empty_value, is_missing, unwrap_native,
    value_type_phrase as type_with_article_for_error, values_equal, values_order,
};
use crate::text_files::{counted, os_error, thousands, write_atomic};
use crate::{declaration, dynamic_entry, entry, get, get_or, out, py, shape};

/// Maximum nesting depth allowed when parsing or writing JSON.
const MAX_JSON_DEPTH: usize = 128;

/// How often long loops check cancellation.
const CANCEL_STEP: usize = 4_096;

/// Dynamic input bounds for `JoinLists` and `MakeDictionary`.
const JOIN_MIN: i64 = 2;
const JOIN_MAX: i64 = 16;
const JOIN_INITIAL: i64 = 2;
const DICT_MIN: i64 = 0;
const DICT_MAX: i64 = 16;
const DICT_INITIAL: i64 = 2;

/// Maximum number of existing keys listed in a missing-key error.
const MAX_LISTED_KEYS: usize = 5;

fn err(message: impl Into<String>) -> KernelError {
    KernelError::new(message)
}

fn cancelled() -> KernelError {
    KernelError::cancelled("Cancelled")
}

/// Shorten user-supplied text for error messages using the shared helper in `py`.
fn short(s: &str) -> String {
    py::shorten_text(s, py::MAX_QUOTED_CHARS)
}

/// Strict boolean setting parser (matches G1's `logic.rs`), naming *label* on error.
fn bool_setting(inputs: &ValueMap, name: &str, label: &str, default: bool) -> Result<bool, KernelError> {
    match inputs.get(name) {
        None | Some(Value::None) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(Value::Str(s)) if s.trim().eq_ignore_ascii_case("true") => Ok(true),
        Some(Value::Str(s)) if s.trim().eq_ignore_ascii_case("false") => Ok(false),
        Some(other) => {
            Err(err(format!("{label} must be true or false, got {}.", type_with_article_for_error(other))))
        }
    }
}

/// A text setting from a `Str` value, defaulting to empty string.
fn text_setting(inputs: &ValueMap, name: &str) -> String {
    match inputs.get(name) {
        None | Some(Value::None) => String::new(),
        Some(Value::Str(s)) => s.to_string(),
        Some(other) => py::str(other),
    }
}

/// Validate a non-string, non-bool whole number as a list index.
/// Rejects text (even `"0"`), booleans, NaN, infinities, and fractional floats.
fn list_index(label: &str, v: &Value) -> Result<i64, String> {
    let v = unwrap_native(v);
    match v {
        Value::Int(i) => Ok(i),
        Value::Float(f) => {
            if f.is_nan() {
                Err(format!("{label} must be a whole number, got NaN."))
            } else if f.is_infinite() {
                Err(format!("{label} must be a whole number, got infinity."))
            } else if f.fract() != 0.0 {
                Err(format!("{label} must be a whole number, got {}.", py::float_repr(f)))
            } else if !(-TWO_POW_63..TWO_POW_63).contains(&f) {
                Err(format!("{label} is too large to fit in a 64-bit integer."))
            } else {
                Ok(f as i64)
            }
        }
        Value::Str(_) => Err(format!("{label} must be a whole number for a list, not text.")),
        other => {
            Err(format!("{label} must be a whole number for a list, got {}.", py::type_with_article(&other)))
        }
    }
}

/// Resolve a list position where `-1` is the last element.
/// If `allow_end` is true, `idx == len` is accepted (for appending).
fn resolve_index(idx: i64, len: usize, allow_end: bool) -> Option<usize> {
    let len_i = len as i128;
    let resolved = if idx < 0 { len_i + i128::from(idx) } else { i128::from(idx) };
    let limit = if allow_end { len_i + 1 } else { len_i };
    if resolved >= 0 && resolved < limit { Some(resolved as usize) } else { None }
}

fn index_range_error(idx: i64, len: usize, allow_end: bool) -> String {
    if len == 0 {
        if allow_end {
            format!("Position {idx} is out of range. For an empty list, only position 0 is allowed.")
        } else {
            format!("Position {idx} is out of range. The list is empty.")
        }
    } else if allow_end {
        format!("Position {idx} is out of range. Allowed range: 0 to {len} (or -{len} to -1).")
    } else {
        format!("Position {idx} is out of range. Allowed range: 0 to {} (or -{len} to -1).", len - 1)
    }
}

fn missing_key_error(key: &str, map: &IndexMap<String, Value>) -> String {
    let key_s = short(key);
    if map.is_empty() {
        return format!("Key '{key_s}' not found. The dictionary is empty.");
    }
    let total = map.len();
    let shown: Vec<String> = map.keys().take(MAX_LISTED_KEYS).map(|k| short(k)).collect();
    let keys_text = short(&shown.join(", "));
    if total <= MAX_LISTED_KEYS {
        format!("Key '{key_s}' not found. Available keys: {keys_text}.")
    } else {
        format!("Key '{key_s}' not found. Available keys (first {MAX_LISTED_KEYS} of {total}): {keys_text}.")
    }
}

/// Compare two strings case-insensitively without allocating.
fn cmp_text_case_folded(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a.bytes().map(|c| c.to_ascii_lowercase()).cmp(b.bytes().map(|c| c.to_ascii_lowercase()));
    }
    a.chars().flat_map(char::to_lowercase).cmp(b.chars().flat_map(char::to_lowercase))
}

/// Compare two strings with embedded ASCII integer runs compared by value
/// (`"file2"` before `"file10"`). Exact for arbitrarily large digit runs.
fn cmp_text_natural(a: &str, b: &str, match_case: bool) -> Ordering {
    let mut ai = a.as_bytes();
    let mut bi = b.as_bytes();
    while !ai.is_empty() && !bi.is_empty() {
        let a_digit = ai[0].is_ascii_digit();
        let b_digit = bi[0].is_ascii_digit();
        if a_digit && b_digit {
            let a_end = ai.iter().position(|c| !c.is_ascii_digit()).unwrap_or(ai.len());
            let b_end = bi.iter().position(|c| !c.is_ascii_digit()).unwrap_or(bi.len());
            let a_raw = &ai[..a_end];
            let b_raw = &bi[..b_end];
            let a_sig = strip_leading_zeros(a_raw);
            let b_sig = strip_leading_zeros(b_raw);
            match a_sig.len().cmp(&b_sig.len()).then_with(|| a_sig.cmp(b_sig)) {
                Ordering::Equal => match a_raw.len().cmp(&b_raw.len()) {
                    Ordering::Equal => {
                        ai = &ai[a_end..];
                        bi = &bi[b_end..];
                    }
                    ord => return ord,
                },
                ord => return ord,
            }
        } else if a_digit != b_digit {
            let a_ch = std::str::from_utf8(ai).ok().and_then(|s| s.chars().next());
            let b_ch = std::str::from_utf8(bi).ok().and_then(|s| s.chars().next());
            return match (a_ch, b_ch) {
                (Some(ac), Some(bc)) => {
                    if match_case {
                        ac.cmp(&bc)
                    } else {
                        ac.to_lowercase().cmp(bc.to_lowercase())
                    }
                }
                _ => ai[0].cmp(&bi[0]),
            };
        } else {
            let a_end = ai.iter().position(u8::is_ascii_digit).unwrap_or(ai.len());
            let b_end = bi.iter().position(u8::is_ascii_digit).unwrap_or(bi.len());
            let a_txt = std::str::from_utf8(&ai[..a_end]).unwrap_or("");
            let b_txt = std::str::from_utf8(&bi[..b_end]).unwrap_or("");
            let ord = if match_case { a_txt.cmp(b_txt) } else { cmp_text_case_folded(a_txt, b_txt) };
            if ord != Ordering::Equal {
                return ord;
            }
            ai = &ai[a_end..];
            bi = &bi[b_end..];
        }
    }
    ai.len().cmp(&bi.len())
}

fn strip_leading_zeros(digits: &[u8]) -> &[u8] {
    let first_nonzero = digits.iter().position(|&b| b != b'0').unwrap_or(digits.len());
    if first_nonzero == digits.len() { b"0" } else { &digits[first_nonzero..] }
}

// --- Path parser for GetItem ----------------------------------------------

#[derive(Debug, PartialEq, Eq)]
enum PathStep {
    Key(String),
    Index(i64),
}

/// Parse a path such as `users[0].name`, `a\.b[1]`, or `["first.name"][-1]`.
fn parse_path(input: &str) -> Result<Vec<PathStep>, String> {
    let label = short(input);
    let mut steps = Vec::new();
    let mut chars = input.chars().peekable();
    let mut expect_segment = true;

    while let Some(&c) = chars.peek() {
        match c {
            '.' => {
                if expect_segment {
                    return Err(format!("Path '{label}' has an empty segment near '.'."));
                }
                chars.next();
                expect_segment = true;
            }
            '[' => {
                chars.next();
                match chars.peek().copied() {
                    None => return Err(format!("Path '{label}' has an unclosed '['.")),
                    Some(quote @ ('"' | '\'')) => {
                        chars.next();
                        let mut key = String::new();
                        let mut closed = false;
                        while let Some(ch) = chars.next() {
                            if ch == '\\' {
                                let Some(esc) = chars.next() else {
                                    return Err(format!("Path '{label}' ends with an unfinished escape."));
                                };
                                match esc {
                                    'n' => key.push('\n'),
                                    'r' => key.push('\r'),
                                    't' => key.push('\t'),
                                    other => key.push(other),
                                }
                            } else if ch == quote {
                                closed = true;
                                break;
                            } else {
                                key.push(ch);
                            }
                        }
                        if !closed {
                            return Err(format!("Path '{label}' has an unclosed quoted key."));
                        }
                        if chars.next() != Some(']') {
                            return Err(format!("Path '{label}' is missing ']' after quoted key."));
                        }
                        steps.push(PathStep::Key(key));
                    }
                    Some(_) => {
                        let mut num = String::new();
                        let mut closed = false;
                        for ch in chars.by_ref() {
                            if ch == ']' {
                                closed = true;
                                break;
                            }
                            num.push(ch);
                        }
                        if !closed {
                            return Err(format!("Path '{label}' has an unclosed '['."));
                        }
                        let idx = num.trim().parse::<i64>().map_err(|_| {
                            let ns = short(&num);
                            format!(
                                "Path '{label}' has invalid list position '{ns}'. Use a whole number like [0] or quotes like [\"{ns}\"]."
                            )
                        })?;
                        steps.push(PathStep::Index(idx));
                    }
                }
                expect_segment = false;
            }
            ']' => {
                return Err(format!("Path '{label}' has an unexpected ']'."));
            }
            _ => {
                if !expect_segment {
                    return Err(format!("Path '{label}' is missing '.' before '{c}'."));
                }
                let mut key = String::new();
                while let Some(&ch) = chars.peek() {
                    match ch {
                        '.' | '[' | ']' => break,
                        '\\' => {
                            chars.next();
                            let Some(esc) = chars.next() else {
                                return Err(format!("Path '{label}' ends with an unfinished escape."));
                            };
                            key.push(esc);
                        }
                        _ => {
                            chars.next();
                            key.push(ch);
                        }
                    }
                }
                if key.is_empty() {
                    return Err(format!("Path '{label}' has an empty key segment."));
                }
                steps.push(PathStep::Key(key));
                expect_segment = false;
            }
        }
    }

    if expect_segment && !steps.is_empty() {
        return Err(format!("Path '{label}' cannot end with '.'."));
    }
    Ok(steps)
}

fn format_path_step(prefix: &str, step: &PathStep) -> String {
    match step {
        PathStep::Index(i) => format!("{prefix}[{i}]"),
        PathStep::Key(k) => {
            if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            }
        }
    }
}

// --- GetItem --------------------------------------------------------------

/// The most keys or positions Get Item's drop-down offers.
const MAX_KEY_CHOICES: usize = 2_000;

/// What *v* is called beside its key in Get Item's drop-down.
fn short_type(v: &Value) -> &'static str {
    match v {
        Value::None => "empty",
        Value::Bool(_) => "True/False",
        Value::Int(_) => "Integer",
        Value::Float(_) => "Float",
        Value::Str(_) => "Text",
        Value::List(_) => "List",
        Value::Map(_) => "Dictionary",
        Value::Array(_) => "Array",
        Value::Opaque(o) if o.as_table().is_some() => "Table",
        Value::Bytes(_) | Value::Opaque(_) => "",
    }
}

/// The keys of a dictionary, or the positions of a list, for the drop-down of
/// Get Item; *chosen* is among them even past the limit, so it never reads as
/// missing.
fn key_choices(data: &Value, chosen: &str) -> Value {
    let choice = |name: &str, v: &Value| {
        let mut entry = IndexMap::with_capacity(2);
        entry.insert("name".to_string(), Value::str(name));
        entry.insert("type".to_string(), Value::str(short_type(v)));
        Value::map(entry)
    };
    let mut choices: Vec<Value> = match data {
        Value::Map(map) => map.iter().take(MAX_KEY_CHOICES).map(|(k, v)| choice(k, v)).collect(),
        Value::List(items) => {
            items.iter().take(MAX_KEY_CHOICES).enumerate().map(|(i, v)| choice(&i.to_string(), v)).collect()
        }
        _ => return Value::None,
    };
    let beyond = match data {
        Value::Map(map) => map.get_full(chosen).filter(|(i, ..)| *i >= MAX_KEY_CHOICES).map(|(_, _, v)| v),
        Value::List(items) => chosen
            .parse()
            .ok()
            .and_then(|i| resolve_index(i, items.len(), false))
            .filter(|i| i.to_string() != chosen || *i >= MAX_KEY_CHOICES)
            .map(|i| &items[i]),
        _ => None,
    };
    choices.extend(beyond.map(|v| choice(chosen, v)));
    Value::list(choices)
}

/// `GetItem` ("Get Item"): access a list element, dictionary entry, or nested path.
#[derive(Default)]
pub struct GetItem;
impl Kernel for GetItem {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Err(cancelled());
        }
        if is_missing(inputs, "data") {
            ctx.display("key", Value::None);
            ctx.display("status", "Waiting for data");
            return out([("value", Value::None)]);
        }
        let data = get(inputs, "data");
        let table_cow = if let Some(t) = weave_core::table::Table::of(data) {
            Some(std::borrow::Cow::Borrowed(t))
        } else if let Value::Opaque(o) = data {
            o.as_table().map(|src| std::borrow::Cow::Owned(weave_core::table::Table::from_source(src)))
        } else {
            None
        };
        let native = unwrap_native(data);
        // The key the drop-down holds: none when empty, and a position when
        // the data is a list. A wired key is taken as it is.
        let picked = match get(inputs, "key") {
            Value::Str(k) if !ctx.is_input_wired("key") => match (k.is_empty(), &native) {
                (true, _) => Some(Value::None),
                (false, Value::List(_)) => k.trim().parse().ok().map(Value::Int),
                _ => None,
            },
            _ => None,
        };
        let shown = get(inputs, "key").as_str().unwrap_or_default();
        ctx.display(
            "key",
            match &table_cow {
                Some(t) => weave_core::table::columns_display(Some(t)),
                None => key_choices(&native, shown),
            },
        );
        let path_str = text_setting(inputs, "path");
        let path_label = short(&path_str);
        let has_path = !path_str.is_empty();
        let key_val = picked.as_ref().unwrap_or_else(|| get(inputs, "key"));
        let has_key = !key_val.is_none();
        let has_default = ctx.is_input_wired("default") || !get(inputs, "default").is_none();
        let default_val = get_or(inputs, "default", Value::None);

        if has_path && has_key {
            return Err(err("Use either Key or Path, not both."));
        }
        if !has_path && !has_key {
            ctx.display("status", "Waiting for key");
            return out([("value", Value::None)]);
        }

        if has_path {
            let steps = parse_path(&path_str).map_err(err)?;
            let mut current = data.clone();
            let mut traversed = String::new();
            for (step_i, step) in steps.iter().enumerate() {
                if step_i.is_multiple_of(CANCEL_STEP) && ctx.is_cancelled() {
                    return Err(cancelled());
                }
                let inner = unwrap_native(&current);
                if inner.is_none() {
                    if has_default {
                        ctx.display("status", "Used default");
                        return out([("value", default_val)]);
                    }
                    let at = short(&traversed);
                    return Err(err(format!("In Path '{path_label}': '{at}' is empty (no value).")));
                }
                match (inner, step) {
                    (Value::List(items), PathStep::Index(idx)) => {
                        match resolve_index(*idx, items.len(), false) {
                            Some(pos) => current = items[pos].clone(),
                            None => {
                                if has_default {
                                    ctx.display("status", "Used default");
                                    return out([("value", default_val)]);
                                }
                                return Err(err(format!(
                                    "In Path '{path_label}': {}",
                                    index_range_error(*idx, items.len(), false)
                                )));
                            }
                        }
                    }
                    (Value::Map(map), PathStep::Key(k)) => match map.get(k) {
                        Some(v) => current = v.clone(),
                        None => {
                            if has_default {
                                ctx.display("status", "Used default");
                                return out([("value", default_val)]);
                            }
                            return Err(err(format!(
                                "In Path '{path_label}': {}",
                                missing_key_error(k, &map)
                            )));
                        }
                    },
                    (Value::List(_), PathStep::Key(k)) => {
                        let ks = short(k);
                        return Err(err(format!(
                            "In Path '{path_label}': key '{ks}' cannot be used on a list. Use a whole number like [0]."
                        )));
                    }
                    (Value::Map(_), PathStep::Index(idx)) => {
                        return Err(err(format!(
                            "In Path '{path_label}': position [{idx}] cannot be used on a dictionary. Use a text key."
                        )));
                    }
                    (other, _) => {
                        return Err(err(format!(
                            "In Path '{path_label}': expected a list or dictionary, got {}.",
                            type_with_article_for_error(&other)
                        )));
                    }
                }
                traversed = format_path_step(&traversed, step);
            }
            ctx.display("status", "Found item");
            return out([("value", current)]);
        }

        if let Some(table) = table_cow {
            let key_native = unwrap_native(key_val);
            return match key_native {
                Value::Str(name) => match table.column_index(&name) {
                    Ok(ci) => {
                        let col = &table.columns()[ci];
                        let mut vals = Vec::with_capacity(col.len());
                        for r in 0..col.len() {
                            if r.is_multiple_of(CANCEL_STEP) && ctx.is_cancelled() {
                                return Err(cancelled());
                            }
                            vals.push(col.value(r));
                        }
                        ctx.display("status", format!("Column '{}'", short(&name)));
                        out([("value", Value::list(vals))])
                    }
                    Err(_) if has_default => {
                        ctx.display("status", "Used default");
                        out([("value", default_val)])
                    }
                    Err(msg) => Err(err(msg)),
                },
                Value::Int(idx) => match resolve_index(idx, table.height(), false) {
                    Some(pos) => {
                        let mut row = IndexMap::with_capacity(table.width());
                        for (name, col) in table.names().iter().zip(table.columns()) {
                            row.insert(name.clone(), col.value(pos));
                        }
                        ctx.display("status", format!("Row {pos}"));
                        out([("value", Value::map(row))])
                    }
                    None if has_default => {
                        ctx.display("status", "Used default");
                        out([("value", default_val)])
                    }
                    None => Err(err(index_range_error(idx, table.height(), false))),
                },
                other => Err(err(format!(
                    "Table key must be a column name (text) or a row number (whole number), got {}.",
                    type_with_article_for_error(&other)
                ))),
            };
        }

        match native {
            Value::List(items) => {
                let idx = list_index("Key", key_val).map_err(err)?;
                match resolve_index(idx, items.len(), false) {
                    Some(pos) => {
                        ctx.display("status", format!("Found item at {pos}"));
                        out([("value", items[pos].clone())])
                    }
                    None if has_default => {
                        ctx.display("status", "Used default");
                        out([("value", default_val)])
                    }
                    None => Err(err(index_range_error(idx, items.len(), false))),
                }
            }
            Value::Map(map) => {
                let key_native = unwrap_native(key_val);
                let Value::Str(k) = key_native else {
                    return Err(err(format!(
                        "Dictionary key must be text, got {}.",
                        type_with_article_for_error(&key_native)
                    )));
                };
                match map.get(&*k) {
                    Some(v) => {
                        ctx.display("status", format!("Found '{}'", short(&k)));
                        out([("value", v.clone())])
                    }
                    None if has_default => {
                        ctx.display("status", "Used default");
                        out([("value", default_val)])
                    }
                    None => Err(err(missing_key_error(&k, &map))),
                }
            }
            other => Err(err(format!(
                "Data must be a list, dictionary, or table, got {}.",
                type_with_article_for_error(&other)
            ))),
        }
    }
}

// --- SetItem --------------------------------------------------------------

/// `SetItem` ("Set Item"): return a changed copy of a list or dictionary.
#[derive(Default)]
pub struct SetItem;
impl Kernel for SetItem {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Err(cancelled());
        }
        let mut missing = Vec::new();
        if is_missing(inputs, "data") {
            missing.push("data");
        }
        if is_missing(inputs, "key") {
            missing.push("key");
        }
        if is_missing(inputs, "value") && !ctx.is_input_wired("value") {
            missing.push("value");
        }
        if !missing.is_empty() {
            ctx.display("status", format!("Waiting for {}", missing.join(" and ")));
            return out([("data", Value::None)]);
        }

        let data = unwrap_native(get(inputs, "data"));
        let key = get(inputs, "key");
        let val = get_or(inputs, "value", Value::None);

        match data {
            Value::List(items) => {
                let idx = list_index("Key", key).map_err(err)?;
                let len = items.len();
                let Some(pos) = resolve_index(idx, len, true) else {
                    return Err(err(index_range_error(idx, len, true)));
                };
                if ctx.is_cancelled() {
                    return Err(cancelled());
                }
                let mut copy = (*items).clone();
                if pos == len {
                    copy.push(val);
                    ctx.display("status", format!("Appended at {pos}"));
                } else {
                    copy[pos] = val;
                    ctx.display("status", format!("Updated position {pos}"));
                }
                out([("data", Value::list(copy))])
            }
            Value::Map(map) => {
                let key_native = unwrap_native(key);
                let Value::Str(k) = key_native else {
                    return Err(err(format!(
                        "Dictionary key must be text, got {}.",
                        type_with_article_for_error(&key_native)
                    )));
                };
                if ctx.is_cancelled() {
                    return Err(cancelled());
                }
                let mut copy = (*map).clone();
                let replaced = copy.insert(k.to_string(), val).is_some();
                let ks = short(&k);
                ctx.display(
                    "status",
                    if replaced { format!("Updated '{ks}'") } else { format!("Added '{ks}'") },
                );
                out([("data", Value::map(copy))])
            }
            other => Err(err(format!(
                "Data must be a list or dictionary, got {}.",
                type_with_article_for_error(&other)
            ))),
        }
    }
}

// --- ItemCount ------------------------------------------------------------

/// `ItemCount` ("Length"): length of a list, dictionary, or text (grapheme clusters).
#[derive(Default)]
pub struct ItemCount;
impl Kernel for ItemCount {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Err(cancelled());
        }
        if is_missing(inputs, "data") {
            ctx.display("status", "Waiting for data");
            return out([("length", Value::None)]);
        }
        let raw = get(inputs, "data");
        if let Value::Opaque(o) = raw
            && let Some(src) = o.as_table()
        {
            let len = src.rows();
            ctx.display("status", format!("Length: {}", thousands(len)));
            return out([("length", Value::Int(len as i64))]);
        }
        let data = unwrap_native(raw);
        let len = match &data {
            Value::List(items) => items.len(),
            Value::Map(map) => map.len(),
            Value::Str(s) => s.graphemes(true).count(),
            other => {
                return Err(err(format!(
                    "Data must be a list, dictionary, text, or table, got {}.",
                    type_with_article_for_error(other)
                )));
            }
        };
        ctx.display("status", format!("Length: {}", thousands(len)));
        out([("length", Value::Int(len as i64))])
    }
}

// --- SortList -------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKind {
    Number,
    Text,
    Bool,
}

impl SortKind {
    fn label(self) -> &'static str {
        match self {
            SortKind::Number => "a number",
            SortKind::Text => "text",
            SortKind::Bool => "a true/false value",
        }
    }
}

/// `SortList` ("Sort"): stable sort for numbers or text (or dicts by `Sort by`).
#[derive(Default)]
pub struct SortList;
impl Kernel for SortList {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Err(cancelled());
        }
        if is_missing(inputs, "list") {
            ctx.display("status", "Waiting for list");
            return out([("list", Value::None)]);
        }
        let raw = unwrap_native(get(inputs, "list"));
        let Value::List(items) = raw else {
            return Err(err(format!("List must be a list, got {}.", type_with_article_for_error(&raw))));
        };
        let order = text_setting(inputs, "order");
        let descending = match order.as_str() {
            "" | "ascending" => false,
            "descending" => true,
            other => return Err(err(format!("Unknown sort order: '{}'.", short(other)))),
        };
        let match_case = bool_setting(inputs, "match_case", "Match case", true)?;
        let natural = bool_setting(inputs, "natural_numbers", "Numbers inside text by value", false)?;
        let sort_by = text_setting(inputs, "sort_by");
        let sort_by_label = short(&sort_by);

        if items.len() <= 1 {
            let n = items.len();
            ctx.display("status", if n == 1 { "Sorted 1 item" } else { "Sorted 0 items" });
            return out([("list", Value::List(items))]);
        }

        let mut kind: Option<SortKind> = None;
        let mut nums: Vec<(Num, usize)> = Vec::new();
        let mut texts: Vec<(Arc<str>, usize)> = Vec::new();
        let mut bools: Vec<(bool, usize)> = Vec::new();
        let mut nans: Vec<usize> = Vec::new();
        let mut empties: Vec<usize> = Vec::new();
        let mut missing_keys: Vec<usize> = Vec::new();

        for (i, item) in items.iter().enumerate() {
            if i.is_multiple_of(CANCEL_STEP) && ctx.is_cancelled() {
                return Err(cancelled());
            }
            let target = if sort_by.is_empty() {
                unwrap_native(item)
            } else {
                let inner = unwrap_native(item);
                let Value::Map(m) = inner else {
                    return Err(err(format!(
                        "Sort by '{sort_by_label}' requires a list of dictionaries, got {}.",
                        type_with_article_for_error(&inner)
                    )));
                };
                match m.get(&sort_by) {
                    Some(v) => unwrap_native(v),
                    None => {
                        missing_keys.push(i);
                        continue;
                    }
                }
            };

            match target {
                Value::None => {
                    empties.push(i);
                }
                Value::Int(n) => {
                    if let Some(prev) = kind
                        && prev != SortKind::Number
                    {
                        return Err(err(format!("Cannot sort {} and a number together.", prev.label())));
                    }
                    kind = Some(SortKind::Number);
                    nums.push((Num::Int(n), i));
                }
                Value::Float(f) => {
                    if let Some(prev) = kind
                        && prev != SortKind::Number
                    {
                        return Err(err(format!("Cannot sort {} and a number together.", prev.label())));
                    }
                    kind = Some(SortKind::Number);
                    if f.is_nan() {
                        nans.push(i);
                    } else {
                        nums.push((Num::Float(f), i));
                    }
                }
                Value::Str(s) => {
                    if let Some(prev) = kind
                        && prev != SortKind::Text
                    {
                        return Err(err(format!("Cannot sort {} and text together.", prev.label())));
                    }
                    kind = Some(SortKind::Text);
                    texts.push((s, i));
                }
                Value::Bool(b) => {
                    if let Some(prev) = kind
                        && prev != SortKind::Bool
                    {
                        return Err(err(format!(
                            "Cannot sort {} and a true/false value together.",
                            prev.label()
                        )));
                    }
                    kind = Some(SortKind::Bool);
                    bools.push((b, i));
                }
                other => {
                    return Err(err(format!("Cannot sort {}.", type_with_article_for_error(&other))));
                }
            }
        }

        let cancel_hit = std::cell::Cell::new(false);
        let steps = std::cell::Cell::new(0usize);
        let check_cancel = || {
            let n = steps.get().wrapping_add(1);
            steps.set(n);
            if n.is_multiple_of(CANCEL_STEP) && ctx.is_cancelled() {
                cancel_hit.set(true);
            }
        };

        let mut sorted: Vec<Value> = Vec::with_capacity(items.len());
        match kind {
            Some(SortKind::Number) => {
                nums.sort_by(|(a, _), (b, _)| {
                    if cancel_hit.get() {
                        return Ordering::Equal;
                    }
                    check_cancel();
                    let ord = cmp_num(*a, *b).unwrap_or(Ordering::Equal);
                    if descending { ord.reverse() } else { ord }
                });
                if cancel_hit.get() || ctx.is_cancelled() {
                    return Err(cancelled());
                }
                for (i, (_, idx)) in nums.iter().enumerate() {
                    if i.is_multiple_of(CANCEL_STEP) && ctx.is_cancelled() {
                        return Err(cancelled());
                    }
                    sorted.push(items[*idx].clone());
                }
            }
            Some(SortKind::Text) => {
                texts.sort_by(|(a, _), (b, _)| {
                    if cancel_hit.get() {
                        return Ordering::Equal;
                    }
                    check_cancel();
                    let ord = if natural {
                        cmp_text_natural(a, b, match_case)
                    } else if match_case {
                        a.cmp(b)
                    } else {
                        cmp_text_case_folded(a, b)
                    };
                    if descending { ord.reverse() } else { ord }
                });
                if cancel_hit.get() || ctx.is_cancelled() {
                    return Err(cancelled());
                }
                for (i, (_, idx)) in texts.iter().enumerate() {
                    if i.is_multiple_of(CANCEL_STEP) && ctx.is_cancelled() {
                        return Err(cancelled());
                    }
                    sorted.push(items[*idx].clone());
                }
            }
            Some(SortKind::Bool) => {
                bools.sort_by(|(a, _), (b, _)| {
                    if cancel_hit.get() {
                        return Ordering::Equal;
                    }
                    check_cancel();
                    let ord = a.cmp(b);
                    if descending { ord.reverse() } else { ord }
                });
                if cancel_hit.get() || ctx.is_cancelled() {
                    return Err(cancelled());
                }
                for (i, (_, idx)) in bools.iter().enumerate() {
                    if i.is_multiple_of(CANCEL_STEP) && ctx.is_cancelled() {
                        return Err(cancelled());
                    }
                    sorted.push(items[*idx].clone());
                }
            }
            None => {}
        }

        for idx in &nans {
            sorted.push(items[*idx].clone());
        }
        for idx in &empties {
            sorted.push(items[*idx].clone());
        }
        for idx in &missing_keys {
            sorted.push(items[*idx].clone());
        }

        let mut notes = Vec::new();
        if !nans.is_empty() {
            notes.push(format!("{} NaN last", thousands(nans.len())));
        }
        if !empties.is_empty() {
            notes.push(format!("{} empty last", thousands(empties.len())));
        }
        if !missing_keys.is_empty() {
            notes.push(format!("{} missing '{sort_by_label}' last", thousands(missing_keys.len())));
        }
        let status = if notes.is_empty() {
            format!("Sorted {}", counted(sorted.len(), "item"))
        } else {
            format!("Sorted {} ({})", counted(sorted.len(), "item"), notes.join(", "))
        };
        ctx.display("status", status);
        out([("list", Value::list(sorted))])
    }
}

// --- FilterList -----------------------------------------------------------

fn str_contains(haystack: &str, needle: &str, match_case: bool) -> bool {
    if match_case {
        haystack.contains(needle)
    } else if haystack.is_ascii() && needle.is_ascii() {
        let h = haystack.to_ascii_lowercase();
        let n = needle.to_ascii_lowercase();
        h.contains(&n)
    } else {
        haystack.to_lowercase().contains(&needle.to_lowercase())
    }
}

fn str_starts_with(haystack: &str, needle: &str, match_case: bool) -> bool {
    if match_case {
        haystack.starts_with(needle)
    } else if haystack.is_ascii() && needle.is_ascii() {
        haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
    } else {
        haystack.to_lowercase().starts_with(&needle.to_lowercase())
    }
}

fn str_ends_with(haystack: &str, needle: &str, match_case: bool) -> bool {
    if match_case {
        haystack.ends_with(needle)
    } else if haystack.is_ascii() && needle.is_ascii() {
        haystack.len() >= needle.len()
            && haystack[haystack.len() - needle.len()..].eq_ignore_ascii_case(needle)
    } else {
        haystack.to_lowercase().ends_with(&needle.to_lowercase())
    }
}

/// `FilterList` ("Filter"): keep entries matching a condition; incomparable go to `rejected`.
#[derive(Default)]
pub struct FilterList;
impl Kernel for FilterList {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Err(cancelled());
        }
        if is_missing(inputs, "list") {
            ctx.display("status", "Waiting for list");
            return out([("list", Value::None), ("rejected", Value::None)]);
        }
        let raw = unwrap_native(get(inputs, "list"));
        let Value::List(items) = raw else {
            return Err(err(format!("List must be a list, got {}.", type_with_article_for_error(&raw))));
        };
        let op = match inputs.get("op") {
            None | Some(Value::None) => "equal".to_string(),
            Some(Value::Str(s)) => s.to_string(),
            Some(other) => return Err(err(format!("Unknown comparison: '{}'.", short(&py::str(other))))),
        };
        let valid_op = matches!(
            op.as_str(),
            "equal"
                | "not_equal"
                | "less"
                | "less_equal"
                | "greater"
                | "greater_equal"
                | "contains"
                | "starts_with"
                | "ends_with"
                | "not_empty"
        );
        if !valid_op {
            return Err(err(format!("Unknown comparison: '{}'.", short(&op))));
        }

        let need_value = op != "not_empty";
        if need_value && is_missing(inputs, "value") {
            ctx.display("status", "Waiting for value");
            return out([("list", Value::None), ("rejected", Value::None)]);
        }

        let compare_val = get(inputs, "value");
        let compare_native = unwrap_native(compare_val);
        let match_case = bool_setting(inputs, "match_case", "Match case", true)?;
        let field = text_setting(inputs, "field");

        let mut kept = Vec::new();
        let mut rejected = Vec::new();
        let mut uncomparable = 0usize;

        for (i, item) in items.iter().enumerate() {
            if i.is_multiple_of(CANCEL_STEP) && ctx.is_cancelled() {
                return Err(cancelled());
            }
            let target = if field.is_empty() {
                unwrap_native(item)
            } else {
                let inner = unwrap_native(item);
                let Value::Map(m) = inner else {
                    uncomparable += 1;
                    rejected.push(item.clone());
                    continue;
                };
                match m.get(&field) {
                    Some(v) => unwrap_native(v),
                    None => {
                        uncomparable += 1;
                        rejected.push(item.clone());
                        continue;
                    }
                }
            };

            let matched: Result<bool, ()> = match op.as_str() {
                "equal" => values_equal("Filter", &target, &compare_native, 0.0, match_case).map_err(|_| ()),
                "not_equal" => values_equal("Filter", &target, &compare_native, 0.0, match_case)
                    .map(|b| !b)
                    .map_err(|_| ()),
                "less" => match values_order("Filter", &target, &compare_native, match_case) {
                    Ok(Some(Ordering::Less)) => Ok(true),
                    Ok(Some(_)) => Ok(false),
                    Ok(None) | Err(_) => Err(()),
                },
                "less_equal" => match values_order("Filter", &target, &compare_native, match_case) {
                    Ok(Some(Ordering::Less | Ordering::Equal)) => Ok(true),
                    Ok(Some(_)) => Ok(false),
                    Ok(None) | Err(_) => Err(()),
                },
                "greater" => match values_order("Filter", &target, &compare_native, match_case) {
                    Ok(Some(Ordering::Greater)) => Ok(true),
                    Ok(Some(_)) => Ok(false),
                    Ok(None) | Err(_) => Err(()),
                },
                "greater_equal" => match values_order("Filter", &target, &compare_native, match_case) {
                    Ok(Some(Ordering::Greater | Ordering::Equal)) => Ok(true),
                    Ok(Some(_)) => Ok(false),
                    Ok(None) | Err(_) => Err(()),
                },
                "contains" => match (&target, &compare_native) {
                    (Value::Str(h), Value::Str(n)) => Ok(str_contains(h, n, match_case)),
                    (Value::List(list), _) => {
                        let mut found = false;
                        let mut failed = false;
                        for elem in list.iter() {
                            match values_equal("Filter", elem, &compare_native, 0.0, match_case) {
                                Ok(true) => {
                                    found = true;
                                    break;
                                }
                                Ok(false) => {}
                                Err(_) => {
                                    failed = true;
                                    break;
                                }
                            }
                        }
                        if failed { Err(()) } else { Ok(found) }
                    }
                    _ => Err(()),
                },
                "starts_with" => match (&target, &compare_native) {
                    (Value::Str(h), Value::Str(n)) => Ok(str_starts_with(h, n, match_case)),
                    _ => Err(()),
                },
                "ends_with" => match (&target, &compare_native) {
                    (Value::Str(h), Value::Str(n)) => Ok(str_ends_with(h, n, match_case)),
                    _ => Err(()),
                },
                "not_empty" => Ok(!is_empty_value(&target, false)),
                _ => unreachable!(),
            };

            match matched {
                Ok(true) => kept.push(item.clone()),
                Ok(false) => rejected.push(item.clone()),
                Err(()) => {
                    uncomparable += 1;
                    rejected.push(item.clone());
                }
            }
        }

        let status = if uncomparable > 0 {
            format!(
                "Kept {}, rejected {} ({} could not be compared)",
                thousands(kept.len()),
                thousands(rejected.len()),
                thousands(uncomparable)
            )
        } else {
            format!("Kept {}, rejected {}", thousands(kept.len()), thousands(rejected.len()))
        };
        ctx.display("status", status);
        out([("list", Value::list(kept)), ("rejected", Value::list(rejected))])
    }
}

// --- ReverseList ----------------------------------------------------------

/// `ReverseList` ("Reverse"): return a reversed copy of a list.
#[derive(Default)]
pub struct ReverseList;
impl Kernel for ReverseList {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Err(cancelled());
        }
        if is_missing(inputs, "list") {
            ctx.display("status", "Waiting for list");
            return out([("list", Value::None)]);
        }
        let raw = unwrap_native(get(inputs, "list"));
        let Value::List(items) = raw else {
            return Err(err(format!("List must be a list, got {}.", type_with_article_for_error(&raw))));
        };
        let mut rev = Vec::with_capacity(items.len());
        for (i, item) in items.iter().rev().enumerate() {
            if i.is_multiple_of(CANCEL_STEP) && ctx.is_cancelled() {
                return Err(cancelled());
            }
            rev.push(item.clone());
        }
        ctx.display("status", format!("Reversed {}", counted(rev.len(), "item")));
        out([("list", Value::list(rev))])
    }
}

// --- SliceList ------------------------------------------------------------

/// The positions `list[start:stop:step]` takes from *len* entries; no *stop*
/// goes on to the end that *step* leads to. *step* is not 0.
fn slice_positions(len: usize, start: i64, stop: Option<i64>, step: i64) -> impl Iterator<Item = usize> {
    let n = len as i64;
    // Going down, the last entry is the highest start and -1 the lowest stop.
    let (low, high) = if step > 0 { (0, n) } else { (-1, n - 1) };
    let at = |v: i64| if v < 0 { v.saturating_add(n) } else { v }.clamp(low, high);
    let (first, end) = (at(start), stop.map_or(if step > 0 { high } else { low }, at));
    std::iter::successors(Some(first), move |i| i.checked_add(step))
        .take_while(move |i| if step > 0 { *i < end } else { *i > end })
        .map(|i| i as usize)
}

/// `SliceList` ("Slice List"): the entries from `start` up to `stop`.
#[derive(Default)]
pub struct SliceList;
impl Kernel for SliceList {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Err(cancelled());
        }
        if is_missing(inputs, "list") {
            ctx.display("status", "Waiting for list");
            return out([("list", Value::None)]);
        }
        let raw = unwrap_native(get(inputs, "list"));
        let Value::List(items) = raw else {
            return Err(err(format!("List must be a list, got {}.", type_with_article_for_error(&raw))));
        };
        let whole = |name: &str, label: &str, default: i64| match get(inputs, name) {
            Value::None => Ok(default),
            v => list_index(label, v).map_err(err),
        };
        // A connected stop counts whatever the check box says.
        let to_end = bool_setting(inputs, "to_end", "To the end", true)?
            && !(ctx.is_input_wired("stop") && !is_missing(inputs, "stop"));
        let (start, step) = (whole("start", "Start", 0)?, whole("step", "Step", 1)?);
        let stop = if to_end { None } else { Some(whole("stop", "Stop", 0)?) };
        if step == 0 {
            return Err(err("Step cannot be zero."));
        }
        let mut kept = Vec::new();
        for (i, at) in slice_positions(items.len(), start, stop, step).enumerate() {
            if i.is_multiple_of(CANCEL_STEP) && ctx.is_cancelled() {
                return Err(cancelled());
            }
            kept.push(items[at].clone());
        }
        ctx.display("status", format!("{} of {}", thousands(kept.len()), counted(items.len(), "item")));
        out([("list", Value::list(kept))])
    }
}

// --- JoinLists ------------------------------------------------------------

fn clamp_count(value: &Value, min: i64, max: i64, default: i64) -> i64 {
    match value {
        Value::Int(i) => (*i).clamp(min, max),
        Value::Float(f) if f.is_finite() => (*f as i64).clamp(min, max),
        Value::Str(s) => s.trim().parse::<i64>().unwrap_or(default).clamp(min, max),
        _ => default,
    }
}

/// Dynamic structure JSON for `JoinLists`: `list_0` to `list_{count - 1}`.
pub(crate) fn join_lists_structure(facts: &Json) -> Json {
    let n = facts.get("count").and_then(Json::as_i64).unwrap_or(JOIN_INITIAL).clamp(JOIN_MIN, JOIN_MAX);
    let inputs: Vec<Json> = (0..n)
        .map(|i| {
            json!({
                "name": format!("list_{i}"),
                "type": "list",
                "required": false,
                "description": format!("List {i} to append to the result.")
            })
        })
        .collect();
    json!({
        "inputs": inputs,
        "outputs": [],
        "controls": [],
    })
}

struct JoinListsHooks;
impl Hooks for JoinListsHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        Ok(Value::from_json(
            &json!({"count": clamp_count(get(values, "count"), JOIN_MIN, JOIN_MAX, JOIN_INITIAL)}),
        ))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        shape(&declaration("JoinLists"), &join_lists_structure(&facts.to_json().unwrap_or(Json::Null)))
    }
}

/// `JoinLists` ("Join Lists"): concatenate `list_0` to `list_{count - 1}`.
#[derive(Default)]
pub struct JoinLists;
impl Kernel for JoinLists {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Err(cancelled());
        }
        let count = clamp_count(get(inputs, "count"), JOIN_MIN, JOIN_MAX, JOIN_INITIAL);
        let mut combined = Vec::new();
        let mut used = 0usize;
        let mut any_present = false;
        let mut copied = 0usize;

        for i in 0..count {
            let port = format!("list_{i}");
            if is_missing(inputs, &port) {
                continue;
            }
            any_present = true;
            let raw = unwrap_native(get(inputs, &port));
            let Value::List(items) = raw else {
                return Err(err(format!(
                    "List {i} must be a list, got {}.",
                    type_with_article_for_error(&raw)
                )));
            };
            used += 1;
            combined.reserve(items.len());
            for item in items.iter() {
                if copied.is_multiple_of(CANCEL_STEP) && ctx.is_cancelled() {
                    return Err(cancelled());
                }
                copied += 1;
                combined.push(item.clone());
            }
        }

        if !any_present {
            ctx.display("status", "Waiting for lists");
            return out([("list", Value::None)]);
        }

        ctx.display(
            "status",
            format!("Joined {} ({})", counted(used, "list"), counted(combined.len(), "item")),
        );
        out([("list", Value::list(combined))])
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(JoinListsHooks))
    }
}

// --- UniqueItems ----------------------------------------------------------

/// Canonical hashable key for `UniqueItems`.
/// `1`, `1.0`, and `-0.0`/`0`/`0.0` map to the same `ExactInt`; `true` and `1`
/// stay distinct; large integers stay exact; `NaN` values deduplicate together.
enum UniqueKey {
    None,
    Bool(bool),
    ExactInt(i64),
    FloatBits(u64),
    NaN,
    Str(Arc<str>),
    Bytes(Arc<[u8]>),
    List(Vec<UniqueKey>),
    Map(Vec<(String, UniqueKey)>),
    Array(ArrayKey),
    Opaque(usize),
}

struct ArrayKey(Arc<Array>);

impl PartialEq for ArrayKey {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl Eq for ArrayKey {}
impl Hash for ArrayKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.dtype().name().hash(state);
        self.0.shape().hash(state);
        let rows = self.0.rows();
        let nulls = self.0.null_count();
        nulls.hash(state);
        if nulls > 0 {
            for r in 0..rows {
                self.0.is_valid(r).hash(state);
            }
        }
        self.0.bytes().hash(state);
    }
}

impl PartialEq for UniqueKey {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (UniqueKey::None, UniqueKey::None) | (UniqueKey::NaN, UniqueKey::NaN) => true,
            (UniqueKey::Bool(a), UniqueKey::Bool(b)) => a == b,
            (UniqueKey::ExactInt(a), UniqueKey::ExactInt(b)) => a == b,
            (UniqueKey::FloatBits(a), UniqueKey::FloatBits(b)) => a == b,
            (UniqueKey::Str(a), UniqueKey::Str(b)) => a == b,
            (UniqueKey::Bytes(a), UniqueKey::Bytes(b)) => a == b,
            (UniqueKey::List(a), UniqueKey::List(b)) => a == b,
            (UniqueKey::Map(a), UniqueKey::Map(b)) => a == b,
            (UniqueKey::Array(a), UniqueKey::Array(b)) => a == b,
            (UniqueKey::Opaque(a), UniqueKey::Opaque(b)) => a == b,
            _ => false,
        }
    }
}
impl Eq for UniqueKey {}

impl Hash for UniqueKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            UniqueKey::None | UniqueKey::NaN => {}
            UniqueKey::Bool(b) => b.hash(state),
            UniqueKey::ExactInt(i) => i.hash(state),
            UniqueKey::FloatBits(bits) => bits.hash(state),
            UniqueKey::Str(s) => s.hash(state),
            UniqueKey::Bytes(b) => b.hash(state),
            UniqueKey::List(items) => items.hash(state),
            UniqueKey::Map(entries) => entries.hash(state),
            UniqueKey::Array(a) => a.hash(state),
            UniqueKey::Opaque(ptr) => ptr.hash(state),
        }
    }
}

fn unique_key(v: &Value) -> UniqueKey {
    match v {
        Value::None => UniqueKey::None,
        Value::Bool(b) => UniqueKey::Bool(*b),
        Value::Int(i) => UniqueKey::ExactInt(*i),
        Value::Float(f) => {
            if f.is_nan() {
                UniqueKey::NaN
            } else if f.is_finite() && f.fract() == 0.0 && (-TWO_POW_63..TWO_POW_63).contains(f) {
                UniqueKey::ExactInt(*f as i64)
            } else {
                UniqueKey::FloatBits(f.to_bits())
            }
        }
        Value::Str(s) => UniqueKey::Str(s.clone()),
        Value::Bytes(b) => UniqueKey::Bytes(b.clone()),
        Value::List(items) => UniqueKey::List(items.iter().map(unique_key).collect()),
        Value::Map(map) => {
            let mut entries: Vec<(String, UniqueKey)> =
                map.iter().map(|(k, val)| (k.clone(), unique_key(val))).collect();
            entries.sort_by(|(a, _), (b, _)| a.cmp(b));
            UniqueKey::Map(entries)
        }
        Value::Array(a) => UniqueKey::Array(ArrayKey(a.clone())),
        Value::Opaque(o) => match o.to_native() {
            Some(native) if !matches!(native, Value::Opaque(_)) => unique_key(&native),
            _ => UniqueKey::Opaque(Arc::as_ptr(o) as *const () as usize),
        },
    }
}

/// `UniqueItems` ("Unique"): keep first occurrence of each distinct item and its count.
#[derive(Default)]
pub struct UniqueItems;
impl Kernel for UniqueItems {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Err(cancelled());
        }
        if is_missing(inputs, "list") {
            ctx.display("status", "Waiting for list");
            return out([("list", Value::None), ("counts", Value::None)]);
        }
        let raw = unwrap_native(get(inputs, "list"));
        let Value::List(items) = raw else {
            return Err(err(format!("List must be a list, got {}.", type_with_article_for_error(&raw))));
        };

        let mut seen: HashMap<UniqueKey, usize> = HashMap::new();
        let mut kept: Vec<Value> = Vec::new();
        let mut counts: Vec<i64> = Vec::new();

        for (i, item) in items.iter().enumerate() {
            if i.is_multiple_of(CANCEL_STEP) && ctx.is_cancelled() {
                return Err(cancelled());
            }
            let key = unique_key(item);
            if let Some(&pos) = seen.get(&key) {
                counts[pos] += 1;
            } else {
                seen.insert(key, kept.len());
                kept.push(item.clone());
                counts.push(1);
            }
        }

        let count_values: Vec<Value> = counts.into_iter().map(Value::Int).collect();
        ctx.display(
            "status",
            format!("{} unique from {}", thousands(kept.len()), counted(items.len(), "item")),
        );
        out([("list", Value::list(kept)), ("counts", Value::list(count_values))])
    }
}

// --- MakeDictionary -------------------------------------------------------

/// Dynamic structure JSON for `MakeDictionary`: `key_i` controls and `value_i` inputs.
pub(crate) fn make_dict_structure(facts: &Json) -> Json {
    let n = facts.get("count").and_then(Json::as_i64).unwrap_or(DICT_INITIAL).clamp(DICT_MIN, DICT_MAX);
    let mut inputs = Vec::with_capacity(n as usize);
    let mut controls = Vec::with_capacity(n as usize);
    for i in 0..n {
        controls.push(json!({
            "kind": "text",
            "name": format!("key_{i}"),
            "label": format!("Key {i}"),
            "role": "INTERNAL",
            "datatype": "string",
            "default": format!("key_{i}"),
            "debounce_ms": 200,
            "persisted": true,
            "description": format!("Dictionary key name for entry {i}.")
        }));
        inputs.push(json!({
            "name": format!("value_{i}"),
            "type": "any",
            "required": false,
            "description": format!("Value stored under Key {i}.")
        }));
    }
    json!({
        "inputs": inputs,
        "outputs": [],
        "controls": controls,
    })
}

struct MakeDictHooks;
impl Hooks for MakeDictHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        Ok(Value::from_json(
            &json!({"count": clamp_count(get(values, "count"), DICT_MIN, DICT_MAX, DICT_INITIAL)}),
        ))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        shape(&declaration("MakeDictionary"), &make_dict_structure(&facts.to_json().unwrap_or(Json::Null)))
    }
}

/// `MakeDictionary` ("Make Dictionary"): build a dictionary from entry ports or `keys`/`values`.
#[derive(Default)]
pub struct MakeDictionary;
impl Kernel for MakeDictionary {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Err(cancelled());
        }
        let keys_wired = ctx.is_input_wired("keys") || !is_missing(inputs, "keys");
        let vals_wired = ctx.is_input_wired("values") || !is_missing(inputs, "values");

        if keys_wired || vals_wired {
            if !keys_wired || is_missing(inputs, "keys") {
                ctx.display("status", "Waiting for keys");
                return out([("dict", Value::None)]);
            }
            if !vals_wired || is_missing(inputs, "values") {
                ctx.display("status", "Waiting for values");
                return out([("dict", Value::None)]);
            }
            let raw_keys = unwrap_native(get(inputs, "keys"));
            let Value::List(ks) = raw_keys else {
                return Err(err(format!(
                    "Keys must be a list, got {}.",
                    type_with_article_for_error(&raw_keys)
                )));
            };
            let raw_vals = unwrap_native(get(inputs, "values"));
            let Value::List(vs) = raw_vals else {
                return Err(err(format!(
                    "Values must be a list, got {}.",
                    type_with_article_for_error(&raw_vals)
                )));
            };
            if ks.len() != vs.len() {
                return Err(err(format!(
                    "Keys has {}, but Values has {}. They must have the same length.",
                    counted(ks.len(), "item"),
                    thousands(vs.len())
                )));
            }
            let mut map = IndexMap::with_capacity(ks.len());
            for (i, (k, v)) in ks.iter().zip(vs.iter()).enumerate() {
                if i.is_multiple_of(CANCEL_STEP) && ctx.is_cancelled() {
                    return Err(cancelled());
                }
                let kn = unwrap_native(k);
                let Value::Str(name) = kn else {
                    return Err(err(format!(
                        "Key at position {i} must be text, got {}.",
                        type_with_article_for_error(&kn)
                    )));
                };
                if map.contains_key(&*name) {
                    return Err(err(format!("Duplicate key: '{}'.", short(&name))));
                }
                map.insert(name.to_string(), v.clone());
            }
            ctx.display(
                "status",
                if map.len() == 1 { "1 entry".into() } else { format!("{} entries", thousands(map.len())) },
            );
            return out([("dict", Value::map(map))]);
        }

        let count = clamp_count(get(inputs, "count"), DICT_MIN, DICT_MAX, DICT_INITIAL);
        if count == 0 {
            ctx.display("status", "0 entries");
            return out([("dict", Value::map(IndexMap::new()))]);
        }
        let any_value = (0..count).any(|i| {
            let port = format!("value_{i}");
            ctx.is_input_wired(&port) || !is_missing(inputs, &port)
        });
        if !any_value {
            ctx.display("status", "Waiting for values");
            return out([("dict", Value::None)]);
        }

        let mut map = IndexMap::with_capacity(count as usize);
        let mut empty_count = 0usize;
        for i in 0..count {
            let key_param = format!("key_{i}");
            let name = match inputs.get(&key_param) {
                Some(Value::Str(s)) => s.to_string(),
                Some(other) if !other.is_none() => py::str(other),
                _ => format!("key_{i}"),
            };
            if name.is_empty() {
                return Err(err(format!("Key {i} cannot be empty.")));
            }
            if map.contains_key(&name) {
                return Err(err(format!("Duplicate key: '{}'.", short(&name))));
            }
            let val = get_or(inputs, &format!("value_{i}"), Value::None);
            if val.is_none() {
                empty_count += 1;
            }
            map.insert(name, val);
        }
        let base =
            if map.len() == 1 { "1 entry".into() } else { format!("{} entries", thousands(map.len())) };
        let status = if empty_count > 0 { format!("{base} ({empty_count} with no value)") } else { base };
        ctx.display("status", status);
        out([("dict", Value::map(map))])
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(MakeDictHooks))
    }
}

// --- DictionaryKeys -------------------------------------------------------

/// `DictionaryKeys` ("Keys"): extract a dictionary's keys and values in order.
#[derive(Default)]
pub struct DictionaryKeys;
impl Kernel for DictionaryKeys {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Err(cancelled());
        }
        if is_missing(inputs, "dict") {
            ctx.display("status", "Waiting for dict");
            return out([("keys", Value::None), ("values", Value::None)]);
        }
        let raw = unwrap_native(get(inputs, "dict"));
        let Value::Map(map) = raw else {
            return Err(err(format!(
                "Dictionary must be a dictionary, got {}.",
                type_with_article_for_error(&raw)
            )));
        };
        let mut keys = Vec::with_capacity(map.len());
        let mut values = Vec::with_capacity(map.len());
        for (i, (k, v)) in map.iter().enumerate() {
            if i.is_multiple_of(CANCEL_STEP) && ctx.is_cancelled() {
                return Err(cancelled());
            }
            keys.push(Value::str(k));
            values.push(v.clone());
        }
        ctx.display(
            "status",
            if keys.len() == 1 { "1 entry".into() } else { format!("{} entries", thousands(keys.len())) },
        );
        out([("keys", Value::list(keys)), ("values", Value::list(values))])
    }
}

// --- Strict iterative RFC 8259 JSON parser (for ReadJson) -----------------

enum JsonFrame {
    Array(Vec<Value>),
    Object { map: IndexMap<String, Value>, pending_key: Option<String> },
}

struct JsonParser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
    col: usize,
    steps: usize,
    duplicate_keys: usize,
    first_duplicate: Option<String>,
    ctx: &'a Context,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a str, ctx: &'a Context) -> Self {
        JsonParser {
            text,
            bytes: text.as_bytes(),
            pos: 0,
            line: 1,
            col: 1,
            steps: 0,
            duplicate_keys: 0,
            first_duplicate: None,
            ctx,
        }
    }

    fn here(&self) -> String {
        format!("line {}, column {}", self.line, self.col)
    }

    fn error(&self, msg: impl std::fmt::Display) -> KernelError {
        err(format!("Invalid JSON at {}: {msg}", self.here()))
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_char(&self) -> Option<char> {
        self.text[self.pos..].chars().next()
    }

    fn advance(&mut self) -> Option<u8> {
        let b = self.bytes.get(self.pos).copied()?;
        self.pos += 1;
        if b == b'\n' {
            self.line += 1;
            self.col = 1;
        } else if !(0x80..0xC0).contains(&b) {
            // Advance column once per UTF-8 character.
            self.col += 1;
        }
        Some(b)
    }

    fn tick(&mut self) -> Result<(), KernelError> {
        self.steps = self.steps.wrapping_add(1);
        if self.steps.is_multiple_of(CANCEL_STEP) && self.ctx.is_cancelled() {
            return Err(cancelled());
        }
        Ok(())
    }

    fn skip_ws(&mut self) -> Result<(), KernelError> {
        while let Some(b) = self.peek() {
            match b {
                b' ' | b'\t' | b'\r' | b'\n' => {
                    self.tick()?;
                    self.advance();
                }
                b'/' => {
                    return Err(self.error("comments are not allowed in JSON."));
                }
                _ => break,
            }
        }
        Ok(())
    }

    fn parse(mut self) -> Result<(Value, usize, Option<String>), KernelError> {
        let mut stack: Vec<JsonFrame> = Vec::new();

        enum Expect {
            Value,
            AfterValue,
            ObjectKeyOrEnd,
            ObjectKey,
            ObjectColon,
        }

        let mut expect = Expect::Value;
        let mut root: Option<Value> = None;

        loop {
            self.tick()?;
            self.skip_ws()?;
            match expect {
                Expect::Value => {
                    let Some(b) = self.peek() else {
                        return Err(self.error("unexpected end of JSON."));
                    };
                    match b {
                        b'[' => {
                            if stack.len() >= MAX_JSON_DEPTH {
                                return Err(err(format!(
                                    "JSON is nested too deeply (maximum {MAX_JSON_DEPTH} levels) at {}.",
                                    self.here()
                                )));
                            }
                            self.advance();
                            self.skip_ws()?;
                            if self.peek() == Some(b']') {
                                self.advance();
                                let val = Value::list(Vec::new());
                                if stack.is_empty() {
                                    root = Some(val);
                                    break;
                                }
                                self.attach(&mut stack, val);
                                expect = Expect::AfterValue;
                            } else {
                                stack.push(JsonFrame::Array(Vec::new()));
                                expect = Expect::Value;
                            }
                        }
                        b'{' => {
                            if stack.len() >= MAX_JSON_DEPTH {
                                return Err(err(format!(
                                    "JSON is nested too deeply (maximum {MAX_JSON_DEPTH} levels) at {}.",
                                    self.here()
                                )));
                            }
                            self.advance();
                            stack.push(JsonFrame::Object { map: IndexMap::new(), pending_key: None });
                            expect = Expect::ObjectKeyOrEnd;
                        }
                        _ => {
                            let val = self.parse_scalar()?;
                            if stack.is_empty() {
                                root = Some(val);
                                break;
                            }
                            self.attach(&mut stack, val);
                            expect = Expect::AfterValue;
                        }
                    }
                }
                Expect::ObjectKeyOrEnd => {
                    if self.peek() == Some(b'}') {
                        self.advance();
                        let Some(JsonFrame::Object { map, .. }) = stack.pop() else {
                            return Err(self.error("unexpected '}'."));
                        };
                        let val = Value::map(map);
                        if stack.is_empty() {
                            root = Some(val);
                            break;
                        }
                        self.attach(&mut stack, val);
                        expect = Expect::AfterValue;
                    } else {
                        expect = Expect::ObjectKey;
                    }
                }
                Expect::ObjectKey => {
                    if self.peek() != Some(b'"') {
                        return match self.peek_char() {
                            None => Err(self.error("expected a property name, found end of JSON.")),
                            Some('}') => Err(self.error("trailing comma before '}'.")),
                            Some('\'') => {
                                Err(self.error("JSON strings must use double quotes, not single quotes."))
                            }
                            Some(ch) => {
                                Err(self.error(format!("expected a quoted property name, found '{ch}'.")))
                            }
                        };
                    }
                    let key = self.parse_string()?;
                    if let Some(JsonFrame::Object { pending_key, .. }) = stack.last_mut() {
                        *pending_key = Some(key);
                    }
                    expect = Expect::ObjectColon;
                }
                Expect::ObjectColon => match self.peek_char() {
                    Some(':') => {
                        self.advance();
                        expect = Expect::Value;
                    }
                    None => return Err(self.error("expected ':' after property name, found end of JSON.")),
                    Some(ch) => {
                        return Err(self.error(format!("expected ':' after property name, found '{ch}'.")));
                    }
                },
                Expect::AfterValue => match stack.last() {
                    Some(JsonFrame::Array(_)) => match self.peek_char() {
                        Some(',') => {
                            self.advance();
                            self.skip_ws()?;
                            if self.peek() == Some(b']') {
                                return Err(self.error("trailing comma before ']'."));
                            }
                            expect = Expect::Value;
                        }
                        Some(']') => {
                            self.advance();
                            let Some(JsonFrame::Array(items)) = stack.pop() else {
                                return Err(self.error("unexpected ']'."));
                            };
                            let val = Value::list(items);
                            if stack.is_empty() {
                                root = Some(val);
                                break;
                            }
                            self.attach(&mut stack, val);
                            expect = Expect::AfterValue;
                        }
                        None => return Err(self.error("unclosed '['.")),
                        Some(ch) => {
                            return Err(self.error(format!("expected ',' or ']' in list, found '{ch}'.")));
                        }
                    },
                    Some(JsonFrame::Object { .. }) => match self.peek_char() {
                        Some(',') => {
                            self.advance();
                            expect = Expect::ObjectKey;
                        }
                        Some('}') => {
                            self.advance();
                            let Some(JsonFrame::Object { map, .. }) = stack.pop() else {
                                return Err(self.error("unexpected '}'."));
                            };
                            let val = Value::map(map);
                            if stack.is_empty() {
                                root = Some(val);
                                break;
                            }
                            self.attach(&mut stack, val);
                            expect = Expect::AfterValue;
                        }
                        None => return Err(self.error("unclosed '{'.")),
                        Some(ch) => {
                            return Err(self.error(format!("expected ',' or '}}' in object, found '{ch}'.")));
                        }
                    },
                    None => break,
                },
            }
        }

        self.skip_ws()?;
        if let Some(ch) = self.peek_char() {
            return Err(self.error(format!("unexpected trailing character '{ch}'.")));
        }
        let value = root.ok_or_else(|| self.error("unexpected end of JSON."))?;
        Ok((value, self.duplicate_keys, self.first_duplicate))
    }

    fn attach(&mut self, stack: &mut [JsonFrame], val: Value) {
        match stack.last_mut() {
            Some(JsonFrame::Array(items)) => items.push(val),
            Some(JsonFrame::Object { map, pending_key }) => {
                if let Some(key) = pending_key.take() {
                    if map.contains_key(&key) {
                        self.duplicate_keys += 1;
                        if self.first_duplicate.is_none() {
                            self.first_duplicate = Some(key.clone());
                        }
                    }
                    map.insert(key, val);
                }
            }
            None => {}
        }
    }

    fn parse_scalar(&mut self) -> Result<Value, KernelError> {
        let Some(b) = self.peek() else {
            return Err(self.error("unexpected end of JSON."));
        };
        match b {
            b'"' => Ok(Value::str(self.parse_string()?)),
            b't' => self.expect_literal(b"true", Value::Bool(true)),
            b'f' => self.expect_literal(b"false", Value::Bool(false)),
            b'n' => self.expect_literal(b"null", Value::None),
            b'-' | b'0'..=b'9' => self.parse_number(),
            b'N' => Err(self.error("NaN is not valid JSON.")),
            b'I' => Err(self.error("Infinity is not valid JSON.")),
            b'\'' => Err(self.error("JSON strings must use double quotes, not single quotes.")),
            b']' => Err(self.error("unexpected ']' (or trailing comma).")),
            b'}' => Err(self.error("unexpected '}' (or trailing comma).")),
            _ => {
                let ch = self.peek_char().unwrap_or(b as char);
                Err(self.error(format!("unexpected character '{ch}'.")))
            }
        }
    }

    fn expect_literal(&mut self, lit: &[u8], val: Value) -> Result<Value, KernelError> {
        let start_line = self.line;
        let start_col = self.col;
        for &want in lit {
            match self.peek() {
                Some(got) if got == want => {
                    self.advance();
                }
                _ => {
                    let expected = std::str::from_utf8(lit).unwrap_or("");
                    return Err(err(format!(
                        "Invalid JSON at line {start_line}, column {start_col}: expected '{expected}'."
                    )));
                }
            }
        }
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, KernelError> {
        let start_line = self.line;
        let start_col = self.col;
        self.advance(); // opening '"'
        let mut out = String::new();
        while let Some(b) = self.peek() {
            match b {
                b'"' => {
                    self.advance();
                    return Ok(out);
                }
                b'\\' => {
                    self.advance();
                    let Some(esc) = self.advance() else {
                        return Err(self.error("unfinished escape sequence in string."));
                    };
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\x08'),
                        b'f' => out.push('\x0C'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                // High surrogate: must be followed by \uXXXX low surrogate.
                                if self.peek() != Some(b'\\') {
                                    return Err(self.error("unpaired UTF-16 surrogate in string."));
                                }
                                self.advance();
                                if self.peek() != Some(b'u') {
                                    return Err(self.error("unpaired UTF-16 surrogate in string."));
                                }
                                self.advance();
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(self.error("invalid UTF-16 low surrogate in string."));
                                }
                                let combined =
                                    0x10000 + ((u32::from(code) - 0xD800) << 10) + (u32::from(low) - 0xDC00);
                                let ch = char::from_u32(combined)
                                    .ok_or_else(|| self.error("invalid Unicode code point."))?;
                                out.push(ch);
                            } else if (0xDC00..=0xDFFF).contains(&code) {
                                return Err(self.error("unpaired UTF-16 surrogate in string."));
                            } else {
                                let ch = char::from_u32(u32::from(code))
                                    .ok_or_else(|| self.error("invalid Unicode code point."))?;
                                out.push(ch);
                            }
                        }
                        other => {
                            let ch = if other < 0x80 {
                                other as char
                            } else {
                                self.pos -= 1;
                                self.peek_char().unwrap_or(other as char)
                            };
                            return Err(self.error(format!("invalid escape sequence '\\{ch}'.")));
                        }
                    }
                }
                0x00..=0x1F => {
                    return Err(self.error("unescaped control character in string."));
                }
                _ => {
                    // Copy a whole run of plain UTF-8 characters (no `"`, `\`, or control char) at once.
                    let run_start = self.pos;
                    let mut chars_in_run = 0usize;
                    while let Some(rb) = self.peek() {
                        if rb == b'"' || rb == b'\\' || rb < 0x20 {
                            break;
                        }
                        self.pos += 1;
                        if !(0x80..0xC0).contains(&rb) {
                            chars_in_run += 1;
                        }
                        if self.pos - run_start >= CANCEL_STEP {
                            if self.ctx.is_cancelled() {
                                return Err(cancelled());
                            }
                            // Only break on a UTF-8 character boundary.
                            if self.peek().is_none_or(|next| !(0x80..0xC0).contains(&next)) {
                                break;
                            }
                        }
                    }
                    self.col += chars_in_run;
                    out.push_str(&self.text[run_start..self.pos]);
                }
            }
        }
        Err(err(format!("Invalid JSON at line {start_line}, column {start_col}: unclosed string.")))
    }

    fn parse_hex4(&mut self) -> Result<u16, KernelError> {
        let mut val: u16 = 0;
        for _ in 0..4 {
            let Some(b) = self.advance() else {
                return Err(self.error("incomplete \\u escape sequence."));
            };
            let digit = match b {
                b'0'..=b'9' => u16::from(b - b'0'),
                b'a'..=b'f' => u16::from(b - b'a' + 10),
                b'A'..=b'F' => u16::from(b - b'A' + 10),
                _ => return Err(self.error("invalid hex digit in \\u escape sequence.")),
            };
            val = (val << 4) | digit;
        }
        Ok(val)
    }

    fn parse_number(&mut self) -> Result<Value, KernelError> {
        let start = self.pos;
        let start_line = self.line;
        let start_col = self.col;

        if self.peek() == Some(b'-') {
            self.advance();
        }
        match self.peek() {
            Some(b'0') => {
                self.advance();
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(err(format!(
                        "Invalid JSON at line {start_line}, column {start_col}: leading zeros are not allowed."
                    )));
                }
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.advance();
                }
            }
            _ => {
                return Err(err(format!(
                    "Invalid JSON at line {start_line}, column {start_col}: expected a digit."
                )));
            }
        }

        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.advance();
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(err(format!(
                    "Invalid JSON at line {start_line}, column {start_col}: expected a digit after '.'."
                )));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.advance();
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.advance();
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.advance();
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(err(format!(
                    "Invalid JSON at line {start_line}, column {start_col}: expected a digit in exponent."
                )));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.advance();
            }
        }

        let raw = &self.text[start..self.pos];
        if !is_float {
            match raw.parse::<i64>() {
                Ok(i) => Ok(Value::Int(i)),
                Err(_) => Err(err(format!(
                    "Invalid JSON at line {start_line}, column {start_col}: integer '{}' is outside the 64-bit integer range.",
                    short(raw)
                ))),
            }
        } else {
            let f = raw.parse::<f64>().map_err(|_| {
                err(format!(
                    "Invalid JSON at line {start_line}, column {start_col}: invalid number '{}'.",
                    short(raw)
                ))
            })?;
            if !f.is_finite() {
                return Err(err(format!(
                    "Invalid JSON at line {start_line}, column {start_col}: number '{}' is too large for a 64-bit float.",
                    short(raw)
                )));
            }
            Ok(Value::Float(f))
        }
    }
}

// --- ReadJson -------------------------------------------------------------

struct ReadJsonHooks;
impl Hooks for ReadJsonHooks {
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        if name == "btn_reload" {
            ui.execute();
        }
        Ok(())
    }
}

/// `ReadJson` ("Read JSON"): parse strict RFC 8259 JSON from `text` or a UTF-8 file.
#[derive(Default)]
pub struct ReadJson;
impl Kernel for ReadJson {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Err(cancelled());
        }
        let text_wired = ctx.is_input_wired("text") || !is_missing(inputs, "text");
        let path_str = match get(inputs, "filepath") {
            Value::None => String::new(),
            Value::Str(s) => s.trim().to_string(),
            other => {
                return Err(err(format!("File must be a path, got {}.", type_with_article_for_error(other))));
            }
        };
        let has_path = !path_str.is_empty();

        if text_wired && has_path {
            return Err(err("Provide either text or File, not both."));
        }
        if !text_wired && !has_path {
            ctx.display("status", "Waiting for text or File");
            return out([("data", Value::None)]);
        }

        let owned_text: String;
        let source_text: &str = if has_path {
            let bytes = std::fs::read(&path_str).map_err(|e| err(os_error(&e, &path_str)))?;
            if ctx.is_cancelled() {
                return Err(cancelled());
            }
            let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
            owned_text = String::from_utf8(body.to_vec())
                .map_err(|_| err(format!("Could not decode '{path_str}' as UTF-8.")))?;
            &owned_text
        } else {
            let raw = unwrap_native(get(inputs, "text"));
            let Value::Str(s) = raw else {
                return Err(err(format!("Text must be text, got {}.", type_with_article_for_error(&raw))));
            };
            owned_text = s.strip_prefix('\u{FEFF}').unwrap_or(&s).to_string();
            &owned_text
        };

        if source_text.trim().is_empty() {
            return Err(err("Invalid JSON at line 1, column 1: input is empty."));
        }

        let (data, dup_count, first_dup) = JsonParser::new(source_text, ctx).parse()?;
        let status = if dup_count > 0 {
            let example = first_dup.map(|k| format!(", e.g. '{}'", short(&k))).unwrap_or_default();
            let noun = if dup_count == 1 { "duplicate key" } else { "duplicate keys" };
            format!("Read JSON ({dup_count} {noun}; last value kept{example}).")
        } else {
            "Read JSON".into()
        };
        ctx.display("status", status);
        out([("data", data)])
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(ReadJsonHooks))
    }
}

// --- JSON Serializer (for WriteJson) --------------------------------------

struct JsonWriter<'a> {
    out: String,
    indent: usize,
    sort_keys: bool,
    escape_non_ascii: bool,
    steps: usize,
    ctx: &'a Context,
}

impl<'a> JsonWriter<'a> {
    fn new(indent: usize, sort_keys: bool, escape_non_ascii: bool, ctx: &'a Context) -> Self {
        JsonWriter { out: String::new(), indent, sort_keys, escape_non_ascii, steps: 0, ctx }
    }

    fn tick(&mut self) -> Result<(), KernelError> {
        self.steps = self.steps.wrapping_add(1);
        if self.steps.is_multiple_of(CANCEL_STEP) && self.ctx.is_cancelled() {
            return Err(cancelled());
        }
        Ok(())
    }

    fn place_label(path: &str) -> String {
        if path.is_empty() { "Value".into() } else { short(path) }
    }

    fn child_key_path(parent: &str, key: &str) -> String {
        let simple = !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if simple {
            if parent.is_empty() { key.to_string() } else { format!("{parent}.{key}") }
        } else {
            let escaped = key.replace('\\', "\\\\").replace('"', "\\\"");
            format!("{parent}[\"{escaped}\"]")
        }
    }

    fn write_newline_indent(&mut self, depth: usize) {
        if self.indent > 0 {
            self.out.push('\n');
            for _ in 0..(depth * self.indent) {
                self.out.push(' ');
            }
        }
    }

    fn write_float(&mut self, f: f64, path: &str) -> Result<(), KernelError> {
        if f.is_nan() {
            return Err(err(format!("{} is not a number (NaN).", Self::place_label(path))));
        }
        if f.is_infinite() {
            return Err(err(format!("{} is infinite, which JSON does not allow.", Self::place_label(path))));
        }
        let num = serde_json::Number::from_f64(f)
            .ok_or_else(|| err(format!("{} is not a valid JSON number.", Self::place_label(path))))?;
        self.out.push_str(&num.to_string());
        Ok(())
    }

    fn write_string(&mut self, s: &str) {
        self.out.push('"');
        for ch in s.chars() {
            match ch {
                '"' => self.out.push_str("\\\""),
                '\\' => self.out.push_str("\\\\"),
                '\x08' => self.out.push_str("\\b"),
                '\x0C' => self.out.push_str("\\f"),
                '\n' => self.out.push_str("\\n"),
                '\r' => self.out.push_str("\\r"),
                '\t' => self.out.push_str("\\t"),
                c if (c as u32) < 0x20 => {
                    self.out.push_str(&format!("\\u{:04x}", c as u32));
                }
                c if self.escape_non_ascii && (c as u32) > 0x7F => {
                    let mut buf = [0u16; 2];
                    for unit in c.encode_utf16(&mut buf) {
                        self.out.push_str(&format!("\\u{unit:04x}"));
                    }
                }
                c => self.out.push(c),
            }
        }
        self.out.push('"');
    }

    fn write_value(&mut self, v: &Value, path: &str, depth: usize) -> Result<(), KernelError> {
        self.tick()?;
        if depth > MAX_JSON_DEPTH {
            return Err(err(format!(
                "{} is nested too deeply (maximum {MAX_JSON_DEPTH} levels).",
                Self::place_label(path)
            )));
        }
        match v {
            Value::None => self.out.push_str("null"),
            Value::Bool(b) => self.out.push_str(if *b { "true" } else { "false" }),
            Value::Int(i) => self.out.push_str(&i.to_string()),
            Value::Float(f) => self.write_float(*f, path)?,
            Value::Str(s) => self.write_string(s),
            Value::Bytes(_) => {
                return Err(err(format!("{} is bytes, which JSON does not allow.", Self::place_label(path))));
            }
            Value::List(items) => {
                if items.is_empty() {
                    self.out.push_str("[]");
                    return Ok(());
                }
                self.out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        self.out.push(',');
                    }
                    self.write_newline_indent(depth + 1);
                    let child = format!("{path}[{i}]");
                    self.write_value(item, &child, depth + 1)?;
                }
                self.write_newline_indent(depth);
                self.out.push(']');
            }
            Value::Map(map) => {
                if map.is_empty() {
                    self.out.push_str("{}");
                    return Ok(());
                }
                self.out.push('{');
                if self.sort_keys {
                    let sorted: BTreeMap<&String, &Value> = map.iter().collect();
                    for (i, (k, val)) in sorted.into_iter().enumerate() {
                        if i > 0 {
                            self.out.push(',');
                        }
                        self.write_newline_indent(depth + 1);
                        self.write_string(k);
                        self.out.push_str(if self.indent > 0 { ": " } else { ":" });
                        let child = Self::child_key_path(path, k);
                        self.write_value(val, &child, depth + 1)?;
                    }
                } else {
                    for (i, (k, val)) in map.iter().enumerate() {
                        if i > 0 {
                            self.out.push(',');
                        }
                        self.write_newline_indent(depth + 1);
                        self.write_string(k);
                        self.out.push_str(if self.indent > 0 { ": " } else { ":" });
                        let child = Self::child_key_path(path, k);
                        self.write_value(val, &child, depth + 1)?;
                    }
                }
                self.write_newline_indent(depth);
                self.out.push('}');
            }
            Value::Array(arr) => self.write_array(arr, arr.shape(), &mut 0, true, path, depth)?,
            Value::Opaque(o) => {
                if let Some(table) = o.as_table() {
                    self.write_table(table, path, depth)?;
                } else if let Some(native) = o.to_native()
                    && !matches!(native, Value::Opaque(_))
                {
                    self.write_value(&native, path, depth)?;
                } else {
                    return Err(err(format!(
                        "{} is {}, which JSON does not allow.",
                        Self::place_label(path),
                        py::type_with_article(&Value::Opaque(o.clone()))
                    )));
                }
            }
        }
        Ok(())
    }

    fn write_array(
        &mut self,
        arr: &Array,
        dims: &[usize],
        at: &mut usize,
        top: bool,
        path: &str,
        depth: usize,
    ) -> Result<(), KernelError> {
        self.tick()?;
        if depth > MAX_JSON_DEPTH {
            return Err(err(format!(
                "{} is nested too deeply (maximum {MAX_JSON_DEPTH} levels).",
                Self::place_label(path)
            )));
        }
        match dims.split_first() {
            None => {
                let i = *at;
                *at += 1;
                let elem_size = arr.dtype().size();
                let b = &arr.bytes()[i * elem_size..(i + 1) * elem_size];
                match arr.dtype() {
                    DType::Bool => self.out.push_str(if b[0] != 0 { "true" } else { "false" }),
                    DType::I8 => self.out.push_str(&i8::from_le_bytes([b[0]]).to_string()),
                    DType::I16 => {
                        self.out.push_str(&i16::from_le_bytes([b[0], b[1]]).to_string());
                    }
                    DType::I32 => {
                        self.out.push_str(&i32::from_le_bytes(b.try_into().unwrap_or([0; 4])).to_string());
                    }
                    DType::I64 => {
                        self.out.push_str(&i64::from_le_bytes(b.try_into().unwrap_or([0; 8])).to_string());
                    }
                    DType::U8 => self.out.push_str(&b[0].to_string()),
                    DType::U16 => {
                        self.out.push_str(&u16::from_le_bytes([b[0], b[1]]).to_string());
                    }
                    DType::U32 => {
                        self.out.push_str(&u32::from_le_bytes(b.try_into().unwrap_or([0; 4])).to_string());
                    }
                    DType::U64 => {
                        self.out.push_str(&u64::from_le_bytes(b.try_into().unwrap_or([0; 8])).to_string());
                    }
                    DType::F32 => {
                        let f = f32::from_le_bytes(b.try_into().unwrap_or([0; 4])) as f64;
                        self.write_float(f, path)?;
                    }
                    DType::F64 => {
                        let f = f64::from_le_bytes(b.try_into().unwrap_or([0; 8]));
                        self.write_float(f, path)?;
                    }
                    DType::C64 | DType::C128 => {
                        return Err(err(format!(
                            "{} is a complex number, which JSON does not allow.",
                            Self::place_label(path)
                        )));
                    }
                }
            }
            Some((n, rest)) => {
                if *n == 0 {
                    self.out.push_str("[]");
                    return Ok(());
                }
                let inner: usize = rest.iter().product();
                self.out.push('[');
                for row in 0..*n {
                    if row > 0 {
                        self.out.push(',');
                    }
                    self.write_newline_indent(depth + 1);
                    if top && !arr.is_valid(row) {
                        *at += inner;
                        self.out.push_str("null");
                    } else {
                        let child = format!("{path}[{row}]");
                        self.write_array(arr, rest, at, false, &child, depth + 1)?;
                    }
                }
                self.write_newline_indent(depth);
                self.out.push(']');
            }
        }
        Ok(())
    }

    fn write_table(&mut self, table: &dyn TableSource, path: &str, depth: usize) -> Result<(), KernelError> {
        let rows = table.rows();
        let columns = table.columns();
        let dtypes = table.dtypes();
        if rows == 0 {
            self.out.push_str("[]");
            return Ok(());
        }
        let mut order: Vec<usize> = (0..columns.len()).collect();
        if self.sort_keys {
            order.sort_by(|&a, &b| columns[a].cmp(&columns[b]));
        }
        self.out.push('[');
        for r in 0..rows {
            self.tick()?;
            if r > 0 {
                self.out.push(',');
            }
            self.write_newline_indent(depth + 1);
            if columns.is_empty() {
                self.out.push_str("{}");
                continue;
            }
            self.out.push('{');
            for (pos, &c) in order.iter().enumerate() {
                if pos > 0 {
                    self.out.push(',');
                }
                self.write_newline_indent(depth + 2);
                let col_name = &columns[c];
                self.write_string(col_name);
                self.out.push_str(if self.indent > 0 { ": " } else { ":" });
                let cell = table.cell_text(r, c);
                let dtype = dtypes.get(c).map(String::as_str).unwrap_or("");
                let cell_path = Self::child_key_path(&format!("{path}[{r}]"), col_name);
                if table.is_null(r, c) {
                    self.out.push_str("null");
                } else if dtype.starts_with("Int") || dtype.starts_with("UInt") {
                    if let Ok(i) = cell.parse::<i64>() {
                        self.out.push_str(&i.to_string());
                    } else {
                        self.write_string(&cell);
                    }
                } else if dtype.starts_with("Float") {
                    match cell.parse::<f64>() {
                        Ok(f) => self.write_float(f, &cell_path)?,
                        Err(_) => self.write_string(&cell),
                    }
                } else if dtype == "Boolean" || dtype == "Bool" {
                    match cell.as_str() {
                        "True" | "true" => self.out.push_str("true"),
                        "False" | "false" => self.out.push_str("false"),
                        _ => self.write_string(&cell),
                    }
                } else {
                    self.write_string(&cell);
                }
            }
            self.write_newline_indent(depth + 1);
            self.out.push('}');
        }
        self.write_newline_indent(depth);
        self.out.push(']');
        Ok(())
    }
}

// --- WriteJson ------------------------------------------------------------

#[derive(Default)]
struct WriteJsonState {
    intent: AtomicBool,
    last_saved_path: Mutex<String>,
}

struct WriteJsonHooks(Arc<WriteJsonState>);
impl Hooks for WriteJsonHooks {
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        if name == "btn_save" {
            self.0.intent.store(true, AtomicOrdering::SeqCst);
            ui.display("status", Value::str("Saving..."));
            ui.execute();
        }
        Ok(())
    }
}

/// `WriteJson` ("Write JSON"): serialize data to JSON text and write to file only on Save now.
#[derive(Default)]
pub struct WriteJson(Arc<WriteJsonState>);
impl Kernel for WriteJson {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let intent = self.0.intent.swap(false, AtomicOrdering::SeqCst);
        if ctx.is_cancelled() {
            return Err(cancelled());
        }
        let data_wired = ctx.is_input_wired("data");
        if is_missing(inputs, "data") && !data_wired {
            ctx.display("status", "Waiting for data");
            return out([("text", Value::None), ("saved_path", Value::None)]);
        }
        let indent = py::int_for("Indentation", &get_or(inputs, "indent", Value::Int(2)))
            .map_err(err)?
            .clamp(0, 8) as usize;
        let sort_keys = bool_setting(inputs, "sort_keys", "Sort keys", false)?;
        let escape_non_ascii =
            bool_setting(inputs, "escape_non_ascii", "Escape non-English characters", false)?;

        let mut writer = JsonWriter::new(indent, sort_keys, escape_non_ascii, ctx);
        writer.write_value(get(inputs, "data"), "", 0)?;
        let text = writer.out;

        let path_str = match get(inputs, "filepath") {
            Value::None => String::new(),
            Value::Str(s) => s.trim().to_string(),
            other => {
                return Err(err(format!("File must be a path, got {}.", type_with_article_for_error(other))));
            }
        };

        let prev = self.0.last_saved_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if !intent {
            let status = if path_str.is_empty() {
                format!("Formatted {}", counted(text.chars().count(), "char"))
            } else {
                format!("Formatted {} (press Save now to write file)", counted(text.chars().count(), "char"))
            };
            let saved = if prev.is_empty() { Value::None } else { Value::str(prev) };
            ctx.display("status", status);
            return out([("text", Value::str(text)), ("saved_path", saved)]);
        }

        if path_str.is_empty() {
            return Err(err("Pick a File path before saving."));
        }
        if ctx.is_cancelled() {
            return Err(cancelled());
        }
        let target = Path::new(&path_str);
        write_atomic(target, "json", |file| {
            file.write_all(text.as_bytes()).map_err(|e| os_error(&e, &path_str))
        })
        .map_err(err)?;

        *self.0.last_saved_path.lock().unwrap_or_else(|e| e.into_inner()) = path_str.clone();
        ctx.display("status", format!("Saved {} to file", counted(text.chars().count(), "char")));
        out([("text", Value::str(text)), ("saved_path", Value::str(path_str))])
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(WriteJsonHooks(self.0.clone())))
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![
        entry::<GetItem>("GetItem"),
        entry::<SetItem>("SetItem"),
        entry::<ItemCount>("ItemCount"),
        entry::<SortList>("SortList"),
        entry::<FilterList>("FilterList"),
        entry::<ReverseList>("ReverseList"),
        entry::<SliceList>("SliceList"),
        dynamic_entry::<JoinLists>("JoinLists", json!({"count": JOIN_INITIAL})),
        entry::<UniqueItems>("UniqueItems"),
        dynamic_entry::<MakeDictionary>("MakeDictionary", json!({"count": DICT_INITIAL})),
        entry::<DictionaryKeys>("DictionaryKeys"),
        entry::<ReadJson>("ReadJson"),
        entry::<WriteJson>("WriteJson"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_parser_handles_nested_and_escaped_keys() {
        assert_eq!(
            parse_path("users[0].name").unwrap(),
            vec![PathStep::Key("users".into()), PathStep::Index(0), PathStep::Key("name".into())]
        );
        assert_eq!(parse_path(r"a\.b[-1]").unwrap(), vec![PathStep::Key("a.b".into()), PathStep::Index(-1)]);
        assert_eq!(
            parse_path(r#"["first.name"]['x.y']"#).unwrap(),
            vec![PathStep::Key("first.name".into()), PathStep::Key("x.y".into())]
        );
        assert!(parse_path("users[abc]").is_err());
        assert!(parse_path("users[0").is_err());
        assert!(parse_path("users.").is_err());
        assert!(parse_path(".users").is_err());
        assert!(parse_path("a..b").is_err());
    }

    #[test]
    fn natural_text_ordering_handles_numbers_and_large_digits() {
        assert_eq!(cmp_text_natural("file2", "file10", true), Ordering::Less);
        assert_eq!(cmp_text_natural("file10", "file2", true), Ordering::Greater);
        assert_eq!(
            cmp_text_natural("v999999999999999999999", "v1000000000000000000000", true),
            Ordering::Less
        );
        assert_eq!(cmp_text_natural("Item2", "item10", false), Ordering::Less);
    }
}

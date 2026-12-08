// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The file nodes: keyword search (`weave.library.file_keyword_search`),
//! the folder tree with access modes (`file_tree`), the folder list
//! (`folder_list`) and the permission downselect
//! (`file_permission.nodes.file_permission`), with the access rules of
//! `weave.library.file_access` they emit.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Ui};
use weave_core::value::{Value, ValueMap};

use crate::basic::splitlines;
use crate::paths::PyPath;
use crate::{entry, get, out, py};

// --- access rules (file_access) -------------------------------------------

const MODE_ORDER: [&str; 3] = ["blocked", "read", "read_write"];

fn mode_index(mode: &str) -> usize {
    MODE_ORDER.iter().position(|m| *m == mode).unwrap_or(0)
}

/// `posix(path)`: `Path(str(path)).as_posix()`.
pub fn posix(path: &str) -> String {
    let p = PyPath::new(path).to_string();
    if cfg!(windows) {
        p.replace('\\', "/")
    } else {
        p
    }
}

/// `Path(p).parts` as compared by `relative_to` (case-blind on Windows).
fn parts(path: &str) -> Vec<String> {
    let p = posix(path);
    let mut out = Vec::new();
    let mut rest = p.as_str();
    // The anchor (`C:/`, `//server/share/`, `/`) is one part.
    let anchor_len = if cfg!(windows) && p.len() >= 2 && p.as_bytes()[1] == b':' {
        if p[2..].starts_with('/') {
            3
        } else {
            2
        }
    } else if p.starts_with('/') {
        1
    } else {
        0
    };
    if anchor_len > 0 {
        out.push(p[..anchor_len].to_string());
        rest = &p[anchor_len..];
    }
    out.extend(rest.split('/').filter(|s| !s.is_empty() && *s != ".").map(str::to_string));
    if cfg!(windows) {
        out.iter_mut().for_each(|s| *s = s.to_lowercase());
    }
    out
}

/// `covers(rule, path)`: the rule is the path or an ancestor of it.
fn covers(rule: &str, path: &str) -> bool {
    if rule == path {
        return true;
    }
    let (r, p) = (parts(rule), parts(path));
    p.len() >= r.len() && p[..r.len()] == r[..]
}

type Modes = IndexMap<String, String>;

/// `resolve_mode`: the longest covering rule's mode, else blocked.
fn resolve_mode(modes: &Modes, path: &str) -> String {
    let mut best: Option<(&str, usize)> = None;
    for (key, mode) in modes {
        if covers(key, path) {
            let len = parts(key).len();
            if best.is_none_or(|(_, b)| len > b) {
                best = Some((mode, len));
            }
        }
    }
    best.map(|(m, _)| m.to_string()).unwrap_or_else(|| "blocked".into())
}

fn min_mode(a: &str, b: &str) -> String {
    MODE_ORDER[mode_index(a).min(mode_index(b))].to_string()
}

/// A rule's `path`, if it is a dict with a truthy one.
fn rule_path(e: &Value) -> Option<(String, &ValueMap)> {
    match e {
        Value::Map(m) => m.get("path").filter(|p| py::truthy(p)).map(|p| (py::str(p), &**m)),
        _ => None,
    }
}

/// `modes_of(entries)`.
fn modes_of(entries: &[Value]) -> Modes {
    let mut out = Modes::new();
    for e in entries {
        let Some((path, m)) = rule_path(e) else { continue };
        let mode = m.get("mode").cloned().unwrap_or_else(|| Value::str("read"));
        if let Some(mode) = mode.as_str().filter(|m| MODE_ORDER.contains(m)) {
            out.insert(posix(&path), mode.to_string());
        }
    }
    out
}

/// `entries_of(modes)`: the rules as a list, sorted by path.
fn entries_of(modes: &Modes) -> Value {
    let sorted: BTreeMap<&String, &String> = modes.iter().collect();
    Value::list(
        sorted
            .into_iter()
            .map(|(p, m)| {
                let mut e = ValueMap::new();
                e.insert("path".into(), Value::str(p));
                e.insert("mode".into(), Value::str(m));
                Value::Map(Arc::new(e))
            })
            .collect(),
    )
}

/// `scope(roots, ceiling)`: what a `PermissionTree` is shown.
fn scope(roots: &[String], ceiling: Option<&[Value]>) -> Value {
    let mut m = ValueMap::new();
    m.insert(
        "roots".into(),
        Value::list(roots.iter().filter(|r| !r.trim().is_empty()).map(|r| Value::str(posix(r))).collect()),
    );
    m.insert("ceiling".into(), ceiling.map(|c| entries_of(&modes_of(c))).unwrap_or(Value::None));
    Value::Map(Arc::new(m))
}

/// `downselect(ceiling, decisions)`.
fn downselect(ceiling: &[Value], decisions: &[Value]) -> Modes {
    let cap = modes_of(ceiling);
    let mut merged = cap.clone();
    for (path, mode) in modes_of(decisions) {
        let limit = resolve_mode(&cap, &path);
        merged.insert(path, min_mode(&mode, &limit));
    }
    merged
}

/// The items of a list value (anything else: none).
fn items(v: &Value) -> &[Value] {
    match v {
        Value::List(l) => l,
        _ => &[],
    }
}

/// `coerce_path_list`: one path, a list of them or nothing, as stripped
/// non-empty texts.
fn coerce_path_list(v: &Value) -> Vec<String> {
    match v {
        Value::None => Vec::new(),
        Value::Str(_) | Value::Bytes(_) => {
            let t = match v {
                Value::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
                _ => py::str(v),
            };
            let t = t.trim();
            if t.is_empty() {
                Vec::new()
            } else {
                vec![t.to_string()]
            }
        }
        Value::List(l) => l.iter().map(|p| py::str(p).trim().to_string()).filter(|s| !s.is_empty()).collect(),
        other => {
            let t = py::str(other).trim().to_string();
            if t.is_empty() {
                Vec::new()
            } else {
                vec![t]
            }
        }
    }
}

// --- FileSelectorNode -----------------------------------------------------

struct SelectorHooks(Arc<AtomicBool>);
impl Hooks for SelectorHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn on_finished(&self, ui: &mut Ui) -> Result<(), KernelError> {
        ui.set_enabled("root_path", !self.0.load(Ordering::SeqCst));
        Ok(())
    }
    fn wants_finished(&self) -> bool {
        true
    }
}

/// `FileSelectorNode`: paths under one or more folders, each with an
/// access mode; a wired folder list wins over the folder field (which is
/// then disabled).
#[derive(Default)]
pub struct FileSelector {
    upstream: Arc<AtomicBool>,
}
impl Kernel for FileSelector {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return out([("permissions", Value::None), ("selected_files", Value::list(vec![]))]);
        }
        let upstream = coerce_path_list(get(inputs, "root_paths"));
        let roots = if !upstream.is_empty() {
            upstream.clone()
        } else {
            let single = get(inputs, "root_path");
            let single = if py::truthy(single) { py::str(single).trim().to_string() } else { String::new() };
            if single.is_empty() {
                Vec::new()
            } else {
                vec![single]
            }
        };
        self.upstream.store(!upstream.is_empty(), Ordering::SeqCst);
        ctx.display("path_modes", scope(&roots, None));

        let entries: Vec<Value> =
            items(get(inputs, "path_modes")).iter().filter(|e| rule_path(e).is_some()).cloned().collect();
        let permissions = if roots.is_empty() {
            Value::None
        } else {
            let mut m = ValueMap::new();
            m.insert("root".into(), Value::str(&roots[0]));
            m.insert("roots".into(), Value::list(roots.iter().map(Value::str).collect()));
            m.insert("entries".into(), Value::list(entries.clone()));
            Value::Map(Arc::new(m))
        };
        let selected = entries
            .iter()
            .filter_map(|e| {
                let (_, m) = rule_path(e)?;
                (m.get("mode").and_then(Value::as_str) != Some("blocked")).then(|| m["path"].clone())
            })
            .collect();
        out([("permissions", permissions), ("selected_files", Value::list(selected))])
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(SelectorHooks(self.upstream.clone())))
    }
}

/// `FilePermissionNode`: an upstream grant narrowed per path, never raised.
#[derive(Default)]
pub struct FilePermission;
impl Kernel for FilePermission {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let none = || out([("permissions", Value::None), ("selected_paths", Value::list(vec![]))]);
        if ctx.is_cancelled() {
            return none();
        }
        let Value::Map(incoming) = get(inputs, "permissions") else {
            ctx.display("ui_state", scope(&[], Some(&[])));
            return none();
        };
        let text_or_empty = |v: Option<&Value>| match v {
            Some(v) if py::truthy(v) => py::str(v),
            _ => String::new(),
        };
        let root = text_or_empty(incoming.get("root"));
        let mut roots: Vec<String> = incoming
            .get("roots")
            .map(items)
            .unwrap_or(&[])
            .iter()
            .filter(|r| py::truthy(r))
            .map(py::str)
            .collect();
        if roots.is_empty() && !root.is_empty() {
            roots.push(root.clone());
        }
        let granted: Vec<Value> = incoming
            .get("entries")
            .map(items)
            .unwrap_or(&[])
            .iter()
            .filter(|e| rule_path(e).is_some())
            .cloned()
            .collect();
        ctx.display("ui_state", scope(&roots, Some(&granted)));

        let merged = downselect(&granted, items(get(inputs, "ui_state")));
        let mut m = ValueMap::new();
        m.insert("root".into(), Value::str(&root));
        m.insert("roots".into(), Value::list(roots.iter().map(Value::str).collect()));
        m.insert("entries".into(), entries_of(&merged));
        let sorted: BTreeMap<&String, &String> = merged.iter().collect();
        let selected =
            sorted.into_iter().filter(|(_, m)| m.as_str() != "blocked").map(|(p, _)| Value::str(p)).collect();
        out([("permissions", Value::Map(Arc::new(m))), ("selected_paths", Value::list(selected))])
    }
}

/// `FolderListNode`: the folder field's entries, stripped, blanks dropped.
#[derive(Default)]
pub struct FolderList;
impl Kernel for FolderList {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        let folders = items(get(inputs, "folder_paths"))
            .iter()
            .map(|p| py::str(p).trim().to_string())
            .filter(|s| !s.is_empty())
            .map(Value::str)
            .collect();
        out([("folders", Value::list(folders))])
    }
}

// --- FileKeywordSearchNode ------------------------------------------------

/// At most this many status and progress updates a second.
const UPDATE_INTERVAL: Duration = Duration::from_millis(50);

/// `is_text_file`: no NUL in the first KiB (and it reads).
pub fn is_text_file(path: &str) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let mut chunk = [0u8; 1024];
    match f.read(&mut chunk) {
        // Latin-1 decodes anything, so a chunk without NUL is text.
        Ok(n) => !chunk[..n].contains(&0),
        Err(_) => false,
    }
}

/// `truncate_to_words`: at most *limit* characters, not breaking a word.
pub fn truncate_to_words(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut truncated: String = text.chars().take(limit).collect();
    if let Some(i) = truncated.rfind(' ').filter(|i| *i > 0) {
        truncated.truncate(i);
    }
    truncated + " [...]"
}

/// `re.split(r'(?<=[.!?])\s+', text)`.
fn split_sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut prev: Option<char> = None;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c.is_whitespace() && matches!(prev, Some('.' | '!' | '?')) {
            out.push(&text[start..i]);
            let mut end = i + c.len_utf8();
            while let Some(&(j, d)) = chars.peek() {
                if !d.is_whitespace() {
                    break;
                }
                end = j + d.len_utf8();
                chars.next();
            }
            start = end;
            prev = None;
            continue;
        }
        prev = Some(c);
    }
    out.push(&text[start..]);
    out
}

/// `extract_context`: the passages around each hit, each once. Code
/// (short lines) is cut into lines, prose into sentences, two either side.
pub fn extract_context(text: &str, keyword: &str, limit: usize) -> Vec<String> {
    let lines = splitlines(text);
    let needle = keyword.to_lowercase();
    let (units, joiner) = if (text.chars().count() as f64 / lines.len().max(1) as f64) < 120.0 {
        (lines, "\n")
    } else {
        (split_sentences(text), " ")
    };
    let mut blocks: Vec<String> = Vec::new();
    for (i, unit) in units.iter().enumerate() {
        if unit.to_lowercase().contains(&needle) {
            let chunk = units[i.saturating_sub(2)..(i + 3).min(units.len())].join(joiner);
            let block = truncate_to_words(&chunk, limit);
            if !blocks.contains(&block) {
                blocks.push(block);
            }
        }
    }
    blocks
}

/// The text of a file as the search reads it: UTF-8, else Latin-1.
fn read_any(path: &str) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let text = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => e.into_bytes().iter().map(|&b| b as char).collect(),
    };
    Some(if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text })
}

/// `FileKeywordSearchNode`: each file with a hit, mapped to the passages
/// around its hits; progress counts bytes.
#[derive(Default)]
pub struct FileKeywordSearch;
impl Kernel for FileKeywordSearch {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let report = |ctx: &mut Context, msg: String, fraction: f64| {
            ctx.display("status", Value::str(msg));
            ctx.display("progress", Value::Float(fraction.clamp(0.0, 1.0)));
        };
        let empty = || Value::Map(Arc::new(ValueMap::new()));
        let files = items(get(inputs, "files"));
        let raw_kw = get(inputs, "keyword");
        let keyword = if py::truthy(raw_kw) { py::str(raw_kw).trim().to_string() } else { String::new() };
        let raw_limit = get(inputs, "char_limit");
        let limit = if py::truthy(raw_limit) { py::int(raw_limit).map_err(KernelError::new)? } else { 2000 };
        let limit = usize::try_from(limit).unwrap_or(0);

        if files.is_empty() || keyword.is_empty() {
            report(ctx, "No files or keyword provided.".into(), 0.0);
            return out([("results", empty())]);
        }
        report(ctx, "Calculating workload...".into(), 0.0);
        let mut total_bytes = 0u64;
        let mut valid = Vec::new();
        for f in files {
            let path = PyPath::of(f).to_string();
            if let Ok(meta) = std::fs::metadata(&path) {
                if meta.is_file() {
                    total_bytes += meta.len();
                    valid.push(path);
                }
            }
        }
        if valid.is_empty() || total_bytes == 0 {
            report(ctx, "No valid files to search.".into(), 1.0);
            return out([("results", empty())]);
        }

        let mut results = ValueMap::new();
        let total = valid.len();
        let mut processed = 0u64;
        let mut last_emit = Instant::now();
        let needle = keyword.to_lowercase();
        report(ctx, "Starting search...".into(), 0.0);
        for (i, path) in valid.iter().enumerate() {
            if ctx.is_cancelled() {
                report(ctx, "Search cancelled.".into(), 0.0);
                return out([("results", Value::Map(Arc::new(results)))]);
            }
            let Ok(meta) = std::fs::metadata(path) else { continue };
            // A binary file is skipped, but its bytes count as done.
            if is_text_file(path) {
                if let Some(text) = read_any(path) {
                    if text.to_lowercase().contains(&needle) {
                        let contexts = extract_context(&text, &keyword, limit);
                        if !contexts.is_empty() {
                            results.insert(
                                path.clone(),
                                Value::list(contexts.into_iter().map(Value::str).collect()),
                            );
                        }
                    }
                }
            }
            processed += meta.len();
            if last_emit.elapsed() >= UPDATE_INTERVAL || i == total - 1 {
                report(
                    ctx,
                    format!("Searching file {}/{total}...", i + 1),
                    processed as f64 / total_bytes as f64,
                );
                last_emit = Instant::now();
            }
        }
        report(ctx, "Search complete.".into(), 1.0);
        out([("results", Value::Map(Arc::new(results)))])
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(ExecuteOn("search_btn")))
    }
}

/// Hooks whose one action runs the node.
pub(crate) struct ExecuteOn(pub &'static str);
impl Hooks for ExecuteOn {
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        if name == self.0 {
            ui.execute();
        }
        Ok(())
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![
        entry::<FileKeywordSearch>("FileKeywordSearchNode"),
        entry::<FileSelector>("FileSelectorNode"),
        entry::<FolderList>("FolderListNode"),
        entry::<FilePermission>("FilePermissionNode"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_is_cut_as_v6_cuts_it() {
        assert_eq!(truncate_to_words("hello big world", 9), "hello [...]");
        assert_eq!(split_sentences("A b. C d!  E? f"), vec!["A b.", "C d!", "E?", "f"]);
        let code = "a\nb\nc\nkey\nd\ne\nf";
        assert_eq!(extract_context(code, "KEY", 100), vec!["b\nc\nkey\nd\ne"]);
    }

    #[test]
    fn a_downselect_never_raises_a_grant() {
        let rule = |p: &str, m: &str| {
            let mut e = ValueMap::new();
            e.insert("path".into(), Value::str(p));
            e.insert("mode".into(), Value::str(m));
            Value::Map(Arc::new(e))
        };
        let granted = [rule("/r", "read"), rule("/r/w", "read_write")];
        let merged = downselect(&granted, &[rule("/r/x", "read_write"), rule("/r/w", "blocked")]);
        assert_eq!(merged.get("/r/x").map(String::as_str), Some("read"));
        assert_eq!(merged.get("/r/w").map(String::as_str), Some("blocked"));
    }
}

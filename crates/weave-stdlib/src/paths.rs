// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The path nodes (`weave.library.paths`, `advanced_paths`) and
//! [`PyPath`], Python's `pathlib.Path` as those nodes used it.
//!
//! A V6 node emitted `pathlib.Path` objects; a native one emits the text
//! `str(path)` gave (`a\b.txt` on Windows), which every path port takes.

use std::sync::Arc;

use serde_json::{json, Value as Json};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Shape, Ui};
use weave_core::value::{Value, ValueMap};

use crate::{declaration, dynamic_entry, entry, get, get_or, out, py, shape};

#[cfg(windows)]
const SEP: char = '\\';
#[cfg(not(windows))]
const SEP: char = '/';

/// A path as `pathlib` parses it: drive, root and parts, with `.` parts
/// and repeated separators dropped (`..` is kept, as pathlib keeps it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PyPath {
    drive: String,
    root: String,
    parts: Vec<String>,
}

impl PyPath {
    pub fn new(text: &str) -> PyPath {
        #[cfg(windows)]
        let text = text.replace('/', "\\");
        #[cfg(not(windows))]
        let text = text.to_string();
        let (drive, rest) = split_drive(&text);
        let (root, rest) = if cfg!(windows) {
            match rest.strip_prefix(SEP) {
                Some(r) => (SEP.to_string(), r),
                None => (String::new(), rest),
            }
        } else if rest.starts_with("//") && !rest.starts_with("///") {
            ("//".to_string(), &rest[2..])
        } else if rest.starts_with('/') {
            ("/".to_string(), rest.trim_start_matches('/'))
        } else {
            (String::new(), rest)
        };
        let parts = rest.split(SEP).filter(|p| !p.is_empty() && *p != ".").map(str::to_string).collect();
        PyPath { drive: drive.to_string(), root, parts }
    }

    /// `Path(str(value))`.
    pub fn of(value: &Value) -> PyPath {
        PyPath::new(&py::str(value))
    }

    pub fn is_absolute(&self) -> bool {
        !self.root.is_empty() && (cfg!(not(windows)) || !self.drive.is_empty())
    }

    /// `path.name`.
    pub fn name(&self) -> &str {
        match self.parts.last() {
            Some(p) => p,
            None => "",
        }
    }

    /// `path.parent`.
    pub fn parent(&self) -> PyPath {
        let mut p = self.clone();
        p.parts.pop();
        p
    }

    /// `path.suffix`.
    pub fn suffix(&self) -> &str {
        let name = self.name();
        match name.rfind('.') {
            Some(i) if i > 0 && i < name.len() - 1 => &name[i..],
            _ => "",
        }
    }

    /// `path.stem`.
    pub fn stem(&self) -> &str {
        let name = self.name();
        &name[..name.len() - self.suffix().len()]
    }

    /// `self / other`.
    pub fn join(&self, other: &str) -> PyPath {
        let o = PyPath::new(other);
        if !o.drive.is_empty() && !o.drive.eq_ignore_ascii_case(&self.drive) {
            return o;
        }
        if !o.root.is_empty() {
            return PyPath { drive: self.drive.clone(), ..o };
        }
        let mut p = self.clone();
        p.parts.extend(o.parts);
        p
    }

    /// `path.is_file()`.
    pub fn is_file(&self) -> bool {
        std::path::Path::new(&self.to_string()).is_file()
    }

    /// `path.resolve()`: absolute, `..` collapsed, links followed where
    /// the path exists.
    pub fn resolve(&self) -> PyPath {
        let text = self.to_string();
        if let Ok(real) = std::fs::canonicalize(&text) {
            let s = real.to_string_lossy().into_owned();
            let s = match s.strip_prefix(r"\\?\UNC\") {
                Some(unc) => format!(r"\\{unc}"),
                None => s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s),
            };
            return PyPath::new(&s);
        }
        let abs = std::path::absolute(&text).map(|p| p.to_string_lossy().into_owned()).unwrap_or(text);
        let mut p = PyPath::new(&abs);
        let mut parts: Vec<String> = Vec::new();
        for part in p.parts.drain(..) {
            if part == ".." {
                parts.pop();
            } else {
                parts.push(part);
            }
        }
        p.parts = parts;
        p
    }
}

impl std::fmt::Display for PyPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let joined = self.parts.join(&SEP.to_string());
        if self.drive.is_empty() && self.root.is_empty() && joined.is_empty() {
            return f.write_str(".");
        }
        write!(f, "{}{}{}", self.drive, self.root, joined)
    }
}

/// The drive of a Windows path (`C:`, `\\server\share`), and the rest.
fn split_drive(text: &str) -> (&str, &str) {
    if !cfg!(windows) {
        return ("", text);
    }
    let b = text.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        return text.split_at(2);
    }
    if let Some(rest) = text.strip_prefix(r"\\") {
        // \\server\share: the drive runs to the separator after the share.
        if let Some(i) = rest.find('\\') {
            let after = &rest[i + 1..];
            let end = after.find('\\').map(|j| 2 + i + 1 + j).unwrap_or(text.len());
            return text.split_at(end);
        }
    }
    ("", text)
}

fn path_value(p: &PyPath) -> Value {
    Value::str(p.to_string())
}

/// `_picked`: the path typed or picked, `None` while the field is empty.
fn picked(v: &Value) -> Value {
    if !py::truthy(v) || py::str(v).trim().is_empty() {
        return Value::None;
    }
    path_value(&PyPath::of(v))
}

/// `FilePathInputNode` and `FolderPathInputNode`.
#[derive(Default)]
pub struct PathInput;
impl Kernel for PathInput {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        out([("path", picked(get(inputs, "internal_path")))])
    }
}

/// Join *folder* and *filename*; an existing file stands for its folder.
fn join(folder: &Value, filename: &Value) -> Value {
    if !py::truthy(folder) || !py::truthy(filename) {
        return Value::None;
    }
    let base = PyPath::of(folder);
    let dir = if base.is_file() { base.parent() } else { base };
    path_value(&dir.join(&py::str(filename)))
}

/// `PathJoinNode`.
#[derive(Default)]
pub struct PathJoin;
impl Kernel for PathJoin {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        out([("path_out", join(get(inputs, "folder"), get(inputs, "filename")))])
    }
}

/// `PathSplitNode`.
#[derive(Default)]
pub struct PathSplit;
impl Kernel for PathSplit {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        let p = get(inputs, "path_in");
        if p.is_none() {
            return out([("folder", Value::None), ("filename", Value::None)]);
        }
        let p = PyPath::of(p);
        out([("folder", path_value(&p.parent())), ("filename", Value::str(p.name()))])
    }
}

/// (filename, stem, extension) as `FileNameResolverNode` gives them.
fn resolve_name(p: &PyPath) -> (Value, Value, Value) {
    let name = if p.name().is_empty() { p.parent().name().to_string() } else { p.name().to_string() };
    let stem = if p.stem().is_empty() { name.clone() } else { p.stem().to_string() };
    (Value::str(name), Value::str(stem), Value::str(p.suffix()))
}

/// `FileNameResolverNode`.
#[derive(Default)]
pub struct FileNameResolver;
impl Kernel for FileNameResolver {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        let p = get(inputs, "path_in");
        if p.is_none() {
            return out([("filename", Value::None), ("stem", Value::None), ("extension", Value::None)]);
        }
        let (name, stem, ext) = resolve_name(&PyPath::of(p));
        out([("filename", name), ("stem", stem), ("extension", ext)])
    }
}

/// `PathResolverNode`.
#[derive(Default)]
pub struct PathResolver;
impl Kernel for PathResolver {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        let p = get(inputs, "path_in");
        let v = if p.is_none() { Value::None } else { path_value(&PyPath::of(p).resolve()) };
        out([("path_out", v)])
    }
}

// --- AdvancedPathNode -----------------------------------------------------

type Ports = &'static [(&'static str, &'static str)];

/// `_MODES`: each mode's (inputs, outputs).
const MODES: [(&str, Ports, Ports); 4] = [
    ("Join", &[("folder", "pathbase"), ("filename", "string")], &[("path_out", "filepath")]),
    ("Split", &[("path_in", "filepath")], &[("folder_out", "dirpath"), ("filename_out", "string")]),
    (
        "Resolve Name",
        &[("path_in", "filepath")],
        &[("filename_out", "string"), ("stem", "string"), ("extension", "string")],
    ),
    ("Resolve Absolute", &[("path_in", "pathbase")], &[("path_out", "pathbase")]),
];

/// `AdvancedPathNode.structure(facts)`.
pub(crate) fn advanced_structure(facts: &Json) -> Json {
    let mode = facts.get("mode").and_then(Json::as_str).unwrap_or("Join");
    let (_, ins, outs) = MODES.iter().find(|m| m.0 == mode).unwrap_or(&MODES[0]);
    let ports = |list: Ports| {
        list.iter().map(|(n, dt)| json!({"datatype": dt, "description": "", "name": n})).collect::<Vec<_>>()
    };
    json!({"controls": [], "inputs": ports(ins), "outputs": ports(outs)})
}

struct AdvancedPathHooks;
impl Hooks for AdvancedPathHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        let mut m = ValueMap::new();
        m.insert("mode".into(), get(values, "mode").clone());
        Ok(Value::Map(Arc::new(m)))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        shape(&declaration("AdvancedPathNode"), &advanced_structure(&facts.to_json().unwrap_or(Json::Null)))
    }
}

/// `AdvancedPathNode`: join, split, resolve the name or resolve to an
/// absolute path, by `mode`.
#[derive(Default)]
pub struct AdvancedPath;
impl Kernel for AdvancedPath {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        let mode = get_or(inputs, "mode", Value::str("Join"));
        let path_in = get(inputs, "path_in");
        match mode.as_str() {
            Some("Join") => out([("path_out", join(get(inputs, "folder"), get(inputs, "filename")))]),
            Some("Split") if py::truthy(path_in) => {
                let p = PyPath::of(path_in);
                out([("folder_out", path_value(&p.parent())), ("filename_out", Value::str(p.name()))])
            }
            Some("Split") => out([("folder_out", Value::None), ("filename_out", Value::None)]),
            Some("Resolve Name") if py::truthy(path_in) => {
                let (name, stem, ext) = resolve_name(&PyPath::of(path_in));
                out([("filename_out", name), ("stem", stem), ("extension", ext)])
            }
            Some("Resolve Name") => {
                out([("filename_out", Value::None), ("stem", Value::None), ("extension", Value::None)])
            }
            Some("Resolve Absolute") if py::truthy(path_in) => {
                out([("path_out", path_value(&PyPath::of(path_in).resolve()))])
            }
            Some("Resolve Absolute") => out([("path_out", Value::None)]),
            _ => Ok(KernelOutput::Map(ValueMap::new())),
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(AdvancedPathHooks))
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![
        entry::<PathInput>("FilePathInputNode"),
        entry::<PathInput>("FolderPathInputNode"),
        entry::<PathJoin>("PathJoinNode"),
        entry::<PathSplit>("PathSplitNode"),
        entry::<FileNameResolver>("FileNameResolverNode"),
        entry::<PathResolver>("PathResolverNode"),
        dynamic_entry::<AdvancedPath>("AdvancedPathNode", json!({"mode": "Join"})),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (input, str, name, suffix, stem, str(parent)) as CPython 3.13 gives them.
    #[cfg(windows)]
    const CASES: &[(&str, &str, &str, &str, &str, &str)] = &[
        ("a/b.txt", r"a\b.txt", "b.txt", ".txt", "b", "a"),
        ("C:/x/", r"C:\x", "x", "", "x", r"C:\"),
        ("C:", "C:", "", "", "", "C:"),
        (r"C:\", r"C:\", "", "", "", r"C:\"),
        ("//srv/share/f.tar.gz", r"\\srv\share\f.tar.gz", "f.tar.gz", ".gz", "f.tar", r"\\srv\share\"),
        ("./a/../b", r"a\..\b", "b", "", "b", r"a\.."),
        ("foo.", "foo.", "foo.", "", "foo.", "."),
        (".bashrc", ".bashrc", ".bashrc", "", ".bashrc", "."),
        ("..", "..", "..", "", "..", "."),
        ("", ".", "", "", "", "."),
    ];

    #[cfg(windows)]
    #[test]
    fn paths_parse_as_pathlib_parses_them() {
        for (text, s, name, suffix, stem, parent) in CASES {
            let p = PyPath::new(text);
            assert_eq!(
                (p.to_string().as_str(), p.name(), p.suffix(), p.stem(), p.parent().to_string().as_str()),
                (*s, *name, *suffix, *stem, *parent),
                "{text}"
            );
        }
        assert_eq!(PyPath::new("C:/a").join("D:/b").to_string(), r"D:\b");
        assert_eq!(PyPath::new("C:/a").join("/b").to_string(), r"C:\b");
        assert_eq!(PyPath::new("C:/a").join("C:b").to_string(), r"C:\a\b");
        assert_eq!(PyPath::new("a").join("").to_string(), "a");
        assert!(PyPath::new("C:/a").is_absolute() && !PyPath::new("/a").is_absolute());
    }

    #[test]
    fn resolve_collapses_dot_dot() {
        let p = PyPath::new("no_such_dir/x/../y").resolve();
        assert!(p.is_absolute());
        assert!(p.to_string().ends_with(&format!("no_such_dir{SEP}y")), "{p}");
    }
}

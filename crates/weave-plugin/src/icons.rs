// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The node icons a set ships in its `icons/` folder.
//!
//! A plugin's files are not trusted. Each is parsed as XML, checked against a
//! short list of what an icon may hold, and written out again from what was
//! read, so only those elements and attributes ever leave this module. A file
//! that does not pass is left out with a `WL331` warning; the set still loads.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use roxmltree::{Document, Node, ParsingOptions};
use weave_lint::{Finding, Severity};

use crate::manifest::finding;

/// The folder, at a set's top, that holds its icons.
pub const DIR: &str = "icons";
/// The largest icon file read.
pub const MAX_BYTES: u64 = 16 * 1024;
/// The most files of one set's folder that are looked at.
pub const MAX_ICONS: usize = 256;
/// How deep elements may nest, the root counted.
const MAX_DEPTH: usize = 16;
const SVG_NS: &str = "http://www.w3.org/2000/svg";

/// The icons of the set in *set_dir*, by stem (the file name without
/// `.svg`), and a warning for each file left out. *plugin* names the set in
/// the warnings. A set without the folder has neither.
pub fn read(set_dir: &Path, plugin: &str) -> (BTreeMap<String, String>, Vec<Finding>) {
    let mut icons = BTreeMap::new();
    let mut findings = Vec::new();
    let dir = set_dir.join(DIR);
    if dir.symlink_metadata().is_err() {
        return (icons, findings);
    }
    let mut skip = |name: &str, why: String| {
        let location = if name.is_empty() { DIR.to_string() } else { format!("{DIR}/{name}") };
        let message = format!("{location} is not loaded: {why}");
        findings.push(finding("WL331", Severity::Warning, plugin, &location, message));
    };
    let (root, entries) = match open_folder(set_dir, &dir) {
        Ok(found) => found,
        Err(why) => {
            skip("", why);
            return (icons, findings);
        }
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        // `.DS_Store` and its like are nobody's icon.
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    if let Some(first) = names.get(MAX_ICONS) {
        let more = names.len() - MAX_ICONS;
        skip(
            first,
            format!("a plugin may hold {MAX_ICONS} files here; this one and {} more are past that", more - 1),
        );
        names.truncate(MAX_ICONS);
    }
    for name in names {
        match read_one(&root, &dir, &name) {
            Ok((stem, svg)) => {
                icons.insert(stem, svg);
            }
            Err(why) => skip(&name, why),
        }
    }
    (icons, findings)
}

/// The set's real folder, and the entries of its `icons/` if that is a folder
/// inside it.
fn open_folder(set_dir: &Path, dir: &Path) -> Result<(std::path::PathBuf, std::fs::ReadDir), String> {
    let unreadable = |e: std::io::Error| format!("it cannot be read ({e})");
    let root = set_dir.canonicalize().map_err(unreadable)?;
    let real = dir.canonicalize().map_err(unreadable)?;
    if !real.starts_with(&root) {
        return Err("it links to a place outside the plugin folder".into());
    }
    if !real.is_dir() {
        return Err("it is not a folder".into());
    }
    Ok((root, std::fs::read_dir(real).map_err(unreadable)?))
}

/// File *name* of the folder *dir* as `(stem, clean SVG)`.
fn read_one(root: &Path, dir: &Path, name: &str) -> Result<(String, String), String> {
    let stem = name.strip_suffix(".svg").ok_or("it is not an .svg file")?;
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if stem.is_empty() || !stem.chars().all(plain) {
        return Err("its name may only hold a-z, 0-9 and -".into());
    }
    let unreadable = |e: std::io::Error| format!("it cannot be read ({e})");
    let path = dir.join(name).canonicalize().map_err(unreadable)?;
    if !path.starts_with(root) {
        return Err("it links to a place outside the plugin folder".into());
    }
    // Asked before opening: opening a pipe would wait for its writer.
    if !path.metadata().map_err(unreadable)?.is_file() {
        return Err("it is not a plain file".into());
    }
    let mut bytes = Vec::new();
    File::open(&path).and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut bytes)).map_err(unreadable)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!("it is larger than {} KB", MAX_BYTES / 1024));
    }
    let text = String::from_utf8(bytes).map_err(|_| "it is not UTF-8 text")?;
    Ok((stem.to_string(), clean(&text)?))
}

/// *text* written out again, if it is an icon Weave draws; else why not.
pub fn clean(text: &str) -> Result<String, String> {
    let options = ParsingOptions { allow_dtd: false, nodes_limit: 4096, ..ParsingOptions::default() };
    let doc = Document::parse_with_options(text, options).map_err(|e| match e {
        roxmltree::Error::DtdDetected => "it has a DOCTYPE, which is not allowed".to_string(),
        e => format!("it is not an SVG Weave can read ({e})"),
    })?;
    // Comments are dropped; a processing instruction is not one.
    if doc.root().children().any(|n| n.is_pi()) {
        return Err("it has a processing instruction, which is not allowed".into());
    }
    let root = doc.root_element();
    if root.tag_name().name() != "svg" || root.tag_name().namespace() != Some(SVG_NS) {
        return Err(format!("its root is not <svg xmlns=\"{SVG_NS}\">"));
    }
    if root.attribute("viewBox").map(str::trim) != Some("0 0 24 24") {
        return Err("its viewBox is not \"0 0 24 24\"".into());
    }
    let mut out = String::new();
    write(root, 1, &mut out)?;
    Ok(out)
}

/// The attributes element *name* may carry besides the drawing ones; `None`
/// for an element an icon may not hold.
fn geometry(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "svg" => &["viewBox", "width", "height"],
        "g" => &[],
        "path" => &["d"],
        "circle" => &["cx", "cy", "r"],
        "ellipse" => &["cx", "cy", "rx", "ry"],
        "line" => &["x1", "y1", "x2", "y2"],
        "polyline" | "polygon" => &["points"],
        "rect" => &["x", "y", "width", "height", "rx", "ry"],
        _ => return None,
    })
}

/// Element *node*, *depth* deep, checked and written to *out*. Every value
/// that passes holds only letters, digits and a few marks, none of which
/// needs escaping.
fn write(node: Node<'_, '_>, depth: usize, out: &mut String) -> Result<(), String> {
    let name = node.tag_name().name();
    if depth > MAX_DEPTH {
        return Err(format!("its elements nest more than {MAX_DEPTH} deep"));
    }
    let root = depth == 1;
    let own = geometry(name)
        .filter(|_| (name == "svg") == root && node.tag_name().namespace() == Some(SVG_NS))
        .ok_or_else(|| format!("<{name}> is not allowed"))?;
    out.push('<');
    out.push_str(name);
    if root {
        out.push_str(&format!(" xmlns=\"{SVG_NS}\""));
    }
    for attribute in node.attributes() {
        let (key, value) = (attribute.name(), attribute.value());
        if attribute.namespace().is_some() {
            return Err(format!("the attribute {key} of <{name}> has a namespace, which is not allowed"));
        }
        let good = match key {
            "fill" | "stroke" => matches!(value, "none" | "currentColor"),
            "stroke-width" => number(value),
            "stroke-linecap" => matches!(value, "butt" | "round" | "square"),
            "stroke-linejoin" => matches!(value, "miter" | "round" | "bevel"),
            "class" => value.chars().all(|c| c.is_ascii_alphanumeric() || " _-".contains(c)),
            "transform" => transform(value),
            "viewBox" if own.contains(&key) => value.chars().all(|c| c.is_ascii_digit() || c == ' '),
            "d" if own.contains(&key) => numbers_and(value, "MmZzLlHhVvCcSsQqTtAa"),
            _ if own.contains(&key) => numbers_and(value, ""),
            _ => return Err(format!("the attribute {key} of <{name}> is not allowed")),
        };
        if !good {
            let shown: String = value.chars().take(40).collect();
            return Err(format!("the value {shown:?} of {key} on <{name}> is not allowed"));
        }
        out.push_str(&format!(" {key}=\"{value}\""));
    }
    out.push('>');
    for child in node.children() {
        if child.is_element() {
            write(child, depth + 1, out)?;
        } else if child.is_pi() {
            return Err("it has a processing instruction, which is not allowed".into());
        } else if child.is_text() && child.text().is_some_and(|t| !t.trim().is_empty()) {
            return Err(format!("<{name}> holds text, which is not allowed"));
        }
    }
    out.push_str(&format!("</{name}>"));
    Ok(())
}

/// Whether *value* is numbers, their separators and the letters of *also*.
fn numbers_and(value: &str, also: &str) -> bool {
    value.chars().all(|c| c.is_ascii_digit() || " \t\r\n,.+-eE".contains(c) || also.contains(c))
}

/// Whether *value* is one number.
fn number(value: &str) -> bool {
    value.trim().parse::<f64>().is_ok_and(|n| n.is_finite() && n >= 0.0)
}

/// Whether *value* is a list of SVG transforms: `name(numbers)`.
fn transform(value: &str) -> bool {
    let mut rest = value.trim();
    while !rest.is_empty() {
        let Some((name, after)) = rest.split_once('(') else { return false };
        let Some((args, after)) = after.split_once(')') else { return false };
        let known = ["matrix", "translate", "scale", "rotate", "skewX", "skewY"];
        if !known.contains(&name.trim()) || !numbers_and(args, "") {
            return false;
        }
        rest = after.trim_start_matches([',', ' ', '\t', '\r', '\n']);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24""#;

    fn svg(body: &str) -> String {
        format!("{HEAD}>{body}</svg>")
    }

    fn refused(text: &str, why: &str) {
        let got = clean(text).expect_err(text);
        assert!(got.contains(why), "{text}: {got}");
    }

    #[test]
    fn a_tabler_icon_passes_as_it_is() {
        let tabler = include_str!("../../../weave/resources/node_icons/stack-2.svg");
        let out = clean(tabler).unwrap();
        assert!(out.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\""), "{out}");
        assert!(out.contains("<path d=\"M4 12l8 4l8 -4\"></path>"), "{out}");
        assert_eq!(clean(&out).unwrap(), out, "what it writes, it reads");
    }

    #[test]
    fn every_built_in_tabler_outline_icon_passes() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../weave/resources/node_icons");
        let mut failed = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            if text.contains("icons-tabler-outline")
                && let Err(why) = clean(&text)
            {
                failed.push(format!("{}: {why}", path.display()));
            }
        }
        assert!(failed.is_empty(), "{failed:#?}");
    }

    #[test]
    fn every_allowed_shape_and_attribute_passes_and_comments_go() {
        let out = clean(&svg(
            r#"<!-- note --><g transform="translate(1,2) rotate(45 12 12)" class="a b" stroke="currentColor" fill="none" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="bevel">
                 <circle cx="1" cy="2" r="3"/><ellipse cx="1" cy="2" rx="3" ry="4"/>
                 <line x1="1" y1="2" x2="3" y2="4"/><polyline points="1,2 3,4"/>
                 <polygon points="1 2 3 4"/><rect x="1" y="2" width="3" height="4" rx="1" ry="1"/>
               </g>"#,
        ))
        .unwrap();
        for tag in ["<g ", "<circle ", "<ellipse ", "<line ", "<polyline ", "<polygon ", "<rect "] {
            assert!(out.contains(tag), "{tag}: {out}");
        }
        assert!(!out.contains("note"), "{out}");
    }

    #[test]
    fn what_can_run_load_or_show_something_else_is_refused() {
        for element in ["script", "style", "image", "use", "foreignObject", "text", "animate", "set", "a"] {
            refused(&svg(&format!("<{element}/>")), "is not allowed");
        }
        refused(&svg("<svg/>"), "<svg> is not allowed");
        refused(&svg(r#"<path d="M0 0" onclick="x"/>"#), "attribute onclick");
        refused(&format!("{HEAD} onload=\"x\"></svg>"), "attribute onload");
        refused(&svg(r##"<path d="M0 0" href="#a"/>"##), "attribute href");
        refused(
            &format!("{HEAD} xmlns:xlink=\"http://www.w3.org/1999/xlink\"><g xlink:href=\"#a\"/></svg>"),
            "namespace",
        );
        refused(&svg(r##"<path d="M0 0" fill="url(#a)"/>"##), "of fill");
        refused(&svg(r##"<path d="M0 0" stroke="#ff0000"/>"##), "of stroke");
        refused(&svg(r#"<path d="M0 0" fill="red"/>"#), "of fill");
        refused(&svg(r##"<g transform="url(#a)"/>"##), "of transform");
        refused(&svg(r##"<path d="url(#a)"/>"##), "of d");
        refused(&svg(r#"<path d="M0 0" style="fill:red"/>"#), "attribute style");
        refused(&svg(r#"<path d="M0 0" id="a"/>"#), "attribute id");
        refused(&svg(r#"<g class="&#x22;>&#x3c;script"/>"#), "of class");
        refused(&svg("hello"), "holds text");
        refused(&svg("<![CDATA[x]]>"), "holds text");
        refused(&svg("<?php x?>"), "processing instruction");
        refused(&format!("<?xml-stylesheet href=\"a.css\"?>{}", svg("")), "processing instruction");
        refused(&format!("<!DOCTYPE svg>{}", svg("")), "DOCTYPE");
        refused(&format!("<!DOCTYPE svg [<!ENTITY a \"b\">]>{}", svg("<g class=\"&a;\"/>")), "DOCTYPE");
        refused(&svg("<g class=\"&nobody;\"/>"), "can read");
    }

    #[test]
    fn a_wrong_root_or_deep_nesting_is_refused() {
        refused("<html/>", "root");
        refused(r#"<svg viewBox="0 0 24 24"/>"#, "root");
        refused(r#"<svg xmlns="http://www.w3.org/2000/svg"/>"#, "viewBox");
        refused(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"/>"#, "viewBox");
        refused("not xml", "can read");
        let nest = |n: usize| svg(&format!("{}{}", "<g>".repeat(n), "</g>".repeat(n)));
        assert!(clean(&nest(MAX_DEPTH - 1)).is_ok());
        refused(&nest(MAX_DEPTH), "deep");
        // As deep as a file of the size limit can go.
        refused(&nest(2300), "deep");
    }

    #[test]
    fn a_folder_keeps_the_good_files_and_names_each_bad_one() {
        let set = tempfile::tempdir().unwrap();
        assert!(read(set.path(), "a/b").1.is_empty(), "no folder, nothing to say");
        let dir = set.path().join(DIR);
        std::fs::create_dir_all(dir.join("sub.svg")).unwrap();
        std::fs::write(dir.join("good-1.svg"), svg("")).unwrap();
        std::fs::write(dir.join("Bad.svg"), svg("")).unwrap();
        std::fs::write(dir.join("under_score.svg"), svg("")).unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        std::fs::write(dir.join(".DS_Store"), "x").unwrap();
        let padding = " ".repeat(MAX_BYTES as usize);
        std::fs::write(dir.join("big.svg"), svg(&padding)).unwrap();
        std::fs::write(dir.join("script.svg"), svg("<script/>")).unwrap();
        std::fs::write(dir.join("binary.svg"), [0xff, 0xfe, 0x00]).unwrap();
        let (icons, findings) = read(set.path(), "a/b");
        assert_eq!(icons.keys().collect::<Vec<_>>(), ["good-1"]);
        let said: BTreeMap<&str, &str> =
            findings.iter().map(|f| (f.location.as_str(), f.message.as_str())).collect();
        assert_eq!(said.len(), findings.len(), "one finding a file: {findings:?}");
        for (file, why) in [
            ("icons/Bad.svg", "a-z"),
            ("icons/under_score.svg", "a-z"),
            ("icons/notes.txt", "not an .svg"),
            ("icons/sub.svg", "not a plain file"),
            ("icons/big.svg", "larger than 16 KB"),
            ("icons/script.svg", "<script> is not allowed"),
            ("icons/binary.svg", "UTF-8"),
        ] {
            assert!(said[file].contains(file) && said[file].contains(why), "{file}: {said:?}");
        }
        assert_eq!(said.len(), 7, "{said:?}");
        assert!(findings.iter().all(|f| f.rule == "WL331" && f.severity == Severity::Warning));
    }

    #[test]
    fn only_so_many_files_are_looked_at() {
        let set = tempfile::tempdir().unwrap();
        let dir = set.path().join(DIR);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..MAX_ICONS + 3 {
            std::fs::write(dir.join(format!("i{i:04}.svg")), svg("")).unwrap();
        }
        let (icons, findings) = read(set.path(), "a/b");
        assert_eq!(icons.len(), MAX_ICONS);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("i0256.svg") && findings[0].message.contains("2 more"));
    }

    #[test]
    fn a_folder_that_is_a_file_is_reported() {
        let set = tempfile::tempdir().unwrap();
        std::fs::write(set.path().join(DIR), "x").unwrap();
        let (icons, findings) = read(set.path(), "a/b");
        assert!(icons.is_empty());
        assert!(findings[0].message.contains("not a folder"), "{findings:?}");
    }

    /// A link out of the set is not followed. Windows lets few accounts make
    /// one, so there the check runs only where it can.
    #[test]
    fn a_link_that_leaves_the_set_is_refused() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.svg"), svg("")).unwrap();
        let set = tempfile::tempdir().unwrap();
        let dir = set.path().join(DIR);
        std::fs::create_dir_all(&dir).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path().join("secret.svg"), dir.join("secret.svg")).unwrap();
        #[cfg(windows)]
        if std::os::windows::fs::symlink_file(outside.path().join("secret.svg"), dir.join("secret.svg"))
            .is_err()
        {
            return;
        }
        let (icons, findings) = read(set.path(), "a/b");
        assert!(icons.is_empty());
        assert!(findings[0].message.contains("outside"), "{findings:?}");
    }
}

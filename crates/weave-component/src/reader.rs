// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Reading a view. Everything wrong with it is collected, not only the first
//! thing; one fatal problem and there is no view.

use std::collections::BTreeMap;

use serde_json::{Map, Value as J};

use crate::model::*;
use crate::points::{PointList, Span};
use crate::{FORMAT, MAX_BYTES, MAX_DEPTH, MAX_PARTS, MAX_POINT_ROWS, MAX_SHAPES};

type Obj = Map<String, J>;

/// The view in *json*, and what is wrong with it. Without a fatal problem
/// there is a view; the others are for its author.
pub fn read(json: &J) -> (Option<View>, Vec<Problem>) {
    let mut r = Reader::default();
    let view = r.view(json);
    let fatal = r.problems.iter().any(|p| p.fatal);
    (view.filter(|_| !fatal), r.problems)
}

/// The shapes of a drawing a node computed: the shapes of a view with plain
/// numbers only. What cannot be read is left out.
pub(crate) fn read_scene(shapes: &[J]) -> Vec<Shape> {
    let mut r = Reader { scene: true, ..Reader::default() };
    shapes.iter().take(MAX_SHAPES).filter_map(|s| r.shape(s, "shapes", 0)).collect()
}

#[derive(Default)]
struct Reader {
    problems: Vec<Problem>,
    parts: usize,
    shapes: usize,
    lets: Vec<String>,
    ui: BTreeMap<String, J>,
    uses: Vec<Use>,
    /// Inside an `each`, where `item:` means something.
    in_each: bool,
    /// Reading a node's own drawing: numbers only.
    scene: bool,
}

/// The parts and the properties every part may have.
const PARTS: &[&str] = &[
    "column",
    "row",
    "group",
    "section",
    "tabs",
    "label",
    "value",
    "icon",
    "tag",
    "progress",
    "separator",
    "slider",
    "dial",
    "number",
    "checkbox",
    "switch",
    "choice",
    "segmented",
    "text",
    "button",
    "field",
    "draw",
];
const PART_PROPS: &[&str] = &["grow", "align", "when", "enabled", "tooltip", "commit"];
const SHAPES: &[&str] =
    &["line", "polyline", "area", "rect", "ellipse", "arc", "text", "icon", "grid", "each"];
const SHAPE_PROPS: &[&str] = &["stroke", "fill", "width", "dash", "opacity", "when"];

impl Reader {
    /// A problem that makes the view unusable.
    fn fail<T>(&mut self, rule: &'static str, path: &str, message: impl Into<String>) -> Option<T> {
        self.problems.push(Problem { rule, fatal: true, path: path.into(), message: message.into() });
        None
    }

    fn warn(&mut self, rule: &'static str, path: &str, message: impl Into<String>) {
        self.problems.push(Problem { rule, fatal: false, path: path.into(), message: message.into() });
    }

    fn object<'a>(&mut self, v: &'a J, path: &str) -> Option<&'a Obj> {
        match v.as_object() {
            Some(o) => Some(o),
            None => self.fail("WL131", path, "expected an object"),
        }
    }

    /// Say which keys of *o* mean nothing here.
    fn known(&mut self, o: &Obj, keys: &[&str], path: &str) {
        for key in o.keys().filter(|k| !keys.contains(&k.as_str())) {
            self.warn("WL131", path, format!("unknown property {key:?}"));
        }
    }

    fn list<'a>(&mut self, o: &'a Obj, key: &str, path: &str) -> Option<&'a Vec<J>> {
        match o.get(key).and_then(J::as_array) {
            Some(a) => Some(a),
            None => self.fail("WL131", path, format!("{key:?} must be a list")),
        }
    }

    fn string(&mut self, o: &Obj, key: &str, path: &str) -> Option<String> {
        match o.get(key).and_then(J::as_str) {
            Some(s) => Some(s.to_string()),
            None => self.fail("WL131", path, format!("{key:?} must be text")),
        }
    }

    fn number(&mut self, v: &J, path: &str) -> Option<f64> {
        match v.as_f64().filter(|n| n.is_finite()) {
            Some(n) => Some(n),
            None => self.fail("WL131", path, format!("expected a number, got {v}")),
        }
    }

    /// A plain number property, *default* when it is not there.
    fn plain(&mut self, o: &Obj, key: &str, default: f64, path: &str) -> f64 {
        o.get(key).map_or(Some(default), |v| self.number(v, path)).unwrap_or(default)
    }

    fn pair(&mut self, v: Option<&J>, path: &str) -> Option<(f64, f64)> {
        match v.and_then(J::as_array).map(Vec::as_slice) {
            Some([a, b]) => Some((self.number(a, path)?, self.number(b, path)?)),
            _ => self.fail("WL131", path, "expected two numbers"),
        }
    }

    /// The one of *names* that is text at *key*.
    fn word<T: Copy>(&mut self, o: &Obj, key: &str, names: &[(&str, T)], default: T, path: &str) -> T {
        let Some(v) = o.get(key) else { return default };
        match names.iter().find(|(n, _)| v.as_str() == Some(n)) {
            Some((_, t)) => *t,
            None => {
                let all: Vec<&str> = names.iter().map(|(n, _)| *n).collect();
                self.warn("WL131", path, format!("{key} is {v}; it can be {}", all.join(", ")));
                default
            }
        }
    }

    // ── the frame ─────────────────────────────────────────────────────

    fn view(&mut self, json: &J) -> Option<View> {
        if json.to_string().len() > MAX_BYTES {
            return self.fail("WL136", "", format!("the view is larger than {} KB", MAX_BYTES / 1024));
        }
        let o = self.object(json, "")?;
        if o.get("format").and_then(J::as_str) != Some(FORMAT) {
            return self.fail("WL131", "format", format!("the format must be {FORMAT:?}"));
        }
        self.known(o, &["format", "root", "let", "ui", "min_width"], "");
        if let Some(ui) = o.get("ui") {
            self.ui = self.object(ui, "ui")?.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        }
        let mut lets = Vec::new();
        if let Some(v) = o.get("let") {
            for (name, value) in self.lets_of(v)? {
                let path = format!("let.{name}");
                // Named after it is read: a value may only use ones before it.
                let e = self.expr(value, &path, 0);
                self.lets.push(name.clone());
                lets.push((name, e.unwrap_or(Expr::Num(0.0))));
            }
        }
        let min_width = self.plain(o, "min_width", 0.0, "min_width");
        let Some(root) = o.get("root") else {
            return self.fail("WL131", "root", "the view has no root");
        };
        let root = self.part(root, "root", 0)?;
        Some(View {
            root,
            lets,
            ui: std::mem::take(&mut self.ui),
            min_width,
            uses: std::mem::take(&mut self.uses),
        })
    }

    /// The named values, each after the ones it uses. JSON objects have no
    /// order of their own once parsed, so it comes from what they use; a
    /// circle has none.
    fn lets_of<'a>(&mut self, v: &'a J) -> Option<Vec<(String, &'a J)>> {
        fn names(v: &J, out: &mut Vec<String>) {
            match v {
                J::String(s) => out.extend(s.strip_prefix("let:").map(str::to_string)),
                J::Array(a) => a.iter().for_each(|v| names(v, out)),
                J::Object(o) => o.values().for_each(|v| names(v, out)),
                _ => {}
            }
        }
        let mut left: Vec<(String, &J, Vec<String>)> = self
            .object(v, "let")?
            .iter()
            .map(|(k, v)| {
                let mut needs = Vec::new();
                names(v, &mut needs);
                (k.clone(), v, needs)
            })
            .collect();
        let mut out: Vec<(String, &J)> = Vec::new();
        while !left.is_empty() {
            // One that names nothing still to come; an unknown name is not
            // waited for, and is reported where it is read.
            let next = left
                .iter()
                .position(|(_, _, needs)| !needs.iter().any(|n| left.iter().any(|(other, _, _)| other == n)));
            let Some(i) = next else {
                let circle: Vec<&str> = left.iter().map(|(k, _, _)| k.as_str()).collect();
                let message = format!("these values use each other in a circle: {}", circle.join(", "));
                return self.fail("WL136", "let", message);
            };
            let (name, value, _) = left.remove(i);
            out.push((name, value));
        }
        Some(out)
    }

    // ── values ────────────────────────────────────────────────────────

    fn note(&mut self, name: &str, kind: UseKind, typed: bool, path: &str) {
        self.uses.push(Use { name: name.into(), kind, typed, path: path.into() });
    }

    fn reference(&mut self, text: &str, path: &str) -> Option<Ref> {
        if self.scene {
            return self.fail("WL131", path, "a computed drawing has numbers only");
        }
        if let Some(name) = text.strip_prefix("ui:") {
            return Some(Ref::Ui(self.ui_key(name, path)?));
        }
        if let Some(name) = text.strip_prefix("let:") {
            return match self.lets.iter().position(|n| n == name) {
                Some(i) => Some(Ref::Let(i)),
                None => self.fail("WL136", path, format!("there is no value {text:?} here")),
            };
        }
        if text == "item" || text.starts_with("item:") {
            if !self.in_each {
                return self.fail("WL132", path, format!("{text:?} means something only inside \"each\""));
            }
            return Some(Ref::Item(text.strip_prefix("item:").unwrap_or("").into()));
        }
        let (name, display) = match text.strip_prefix("display:") {
            Some(name) => (name, true),
            None => (text, false),
        };
        self.note(name, UseKind::Read, false, path);
        Some(if display { Ref::Display(name.into()) } else { Ref::Control(name.into()) })
    }

    /// View state *name*, which the view has to list.
    fn ui_key(&mut self, name: &str, path: &str) -> Option<String> {
        if name == "place" || self.ui.contains_key(name) {
            return Some(name.into());
        }
        self.fail("WL132", path, format!("\"ui:{name}\" is not listed under \"ui\""))
    }

    /// View state a part writes: `"ui:tab"`, not the read-only place.
    fn ui_target(&mut self, o: &Obj, key: &str, path: &str) -> Option<String> {
        let text = self.string(o, key, path)?;
        match text.strip_prefix("ui:") {
            Some("place") => self.fail("WL132", path, "\"ui:place\" cannot be changed"),
            Some(name) => self.ui_key(name, path),
            None => self.fail("WL132", path, format!("{key:?} must name view state, \"ui:…\"")),
        }
    }

    fn expr(&mut self, v: &J, path: &str, depth: usize) -> Option<Expr> {
        if depth > MAX_DEPTH {
            return self.fail("WL136", path, format!("values nest deeper than {MAX_DEPTH}"));
        }
        match v {
            J::Number(_) => self.number(v, path).map(Expr::Num),
            J::String(s) => self.reference(s, path).map(Expr::Ref),
            J::Object(o) => self.operator(o, path, depth + 1),
            _ => self.fail("WL131", path, format!("expected a number or a value, got {v}")),
        }
    }

    fn operator(&mut self, o: &Obj, path: &str, depth: usize) -> Option<Expr> {
        if let Some(v) = o.get("map") {
            self.known(o, &["map", "from", "to", "scale"], path);
            let v = self.expr(v, path, depth)?;
            let from = self.pair(o.get("from"), &format!("{path}.from"))?;
            let to = self.pair(o.get("to"), &format!("{path}.to"))?;
            let log = self.word(o, "scale", &[("linear", false), ("log", true)], false, path);
            if log && (from.0 <= 0.0 || from.1 <= 0.0) {
                return self.fail("WL131", path, "a logarithmic range must be above 0");
            }
            return Some(Expr::Map { v: Box::new(v), from, to, log });
        }
        let (Some((name, args)), 1) = (o.iter().next(), o.len()) else {
            return self.fail("WL131", path, "a value has one operator");
        };
        let Some(args) = args.as_array() else {
            return self.fail("WL131", path, format!("{name:?} takes a list"));
        };
        let mut read = Vec::with_capacity(args.len());
        for (i, a) in args.iter().enumerate() {
            read.push(self.expr(a, &format!("{path}.{name}[{i}]"), depth)?);
        }
        match name.as_str() {
            "add" => Some(Expr::Add(read)),
            "mul" => Some(Expr::Mul(read)),
            "min" => Some(Expr::Min(read)),
            "max" => Some(Expr::Max(read)),
            "sub" | "div" => match <[Expr; 2]>::try_from(read) {
                Ok([a, b]) if name == "sub" => Some(Expr::Sub(Box::new((a, b)))),
                Ok([a, b]) => Some(Expr::Div(Box::new((a, b)))),
                Err(_) => self.fail("WL131", path, format!("{name:?} takes two values")),
            },
            _ => self.fail("WL131", path, format!("unknown operator {name:?}")),
        }
    }

    fn cond(&mut self, v: &J, path: &str, depth: usize) -> Option<Cond> {
        if depth > MAX_DEPTH {
            return self.fail("WL136", path, format!("conditions nest deeper than {MAX_DEPTH}"));
        }
        let o = self.object(v, path)?;
        for (key, make) in
            [("all", Cond::All as fn(Vec<Cond>) -> Cond), ("any", Cond::Any as fn(Vec<Cond>) -> Cond)]
        {
            if o.contains_key(key) {
                let mut read = Vec::new();
                for (i, c) in self.list(o, key, path)?.iter().enumerate() {
                    read.push(self.cond(c, &format!("{path}.{key}[{i}]"), depth + 1)?);
                }
                return Some(make(read));
            }
        }
        if let Some(c) = o.get("not") {
            return Some(Cond::Not(Box::new(self.cond(c, &format!("{path}.not"), depth + 1)?)));
        }
        self.known(o, &["bind", "is", "in", "above", "below"], path);
        let name = self.string(o, "bind", path)?;
        let of = self.reference(&name, path)?;
        let test = if let Some(v) = o.get("is") {
            Test::Is(v.clone())
        } else if o.contains_key("in") {
            Test::In(self.list(o, "in", path)?.clone())
        } else if let Some(v) = o.get("above") {
            Test::Above(self.number(v, path)?)
        } else if let Some(v) = o.get("below") {
            Test::Below(self.number(v, path)?)
        } else {
            return self.fail("WL131", path, "a condition needs one of is, in, above or below");
        };
        Some(Cond::Test(of, test))
    }

    fn cond_at(&mut self, o: &Obj, key: &str, path: &str) -> Option<Cond> {
        o.get(key).and_then(|v| self.cond(v, &format!("{path}.{key}"), 0))
    }

    fn text(&mut self, v: &J, path: &str) -> Option<Text> {
        let Some(s) = v.as_str() else {
            return self.fail("WL131", path, format!("expected text, got {v}"));
        };
        let mut out: Vec<Seg> = Vec::new();
        let mut lit = String::new();
        let mut rest = s;
        while let Some(i) = rest.find(['{', '}']) {
            lit.push_str(&rest[..i]);
            let brace = &rest[i..=i];
            rest = &rest[i + 1..];
            if let Some(after) = rest.strip_prefix(brace) {
                lit.push_str(brace);
                rest = after;
                continue;
            }
            let end = if brace == "{" { rest.find('}') } else { None };
            let Some(end) = end else {
                return self.fail("WL131", path, format!("a lone {brace:?} in {s:?}; write it twice"));
            };
            let (name, decimals) = match rest[..end].rsplit_once(":.") {
                Some((name, n)) => match n.parse::<usize>() {
                    Ok(n) if n <= 12 => (name, Some(n)),
                    _ => return self.fail("WL131", path, format!("{:?} are no decimals", &rest[..end])),
                },
                None => (&rest[..end], None),
            };
            let of = self.reference(name, path)?;
            if !lit.is_empty() {
                out.push(Seg::Lit(std::mem::take(&mut lit)));
            }
            out.push(Seg::Value(of, decimals));
            rest = &rest[end + 1..];
        }
        lit.push_str(rest);
        if !lit.is_empty() {
            out.push(Seg::Lit(lit));
        }
        Some(Text(out))
    }

    fn text_at(&mut self, o: &Obj, key: &str, path: &str) -> Option<Text> {
        match o.get(key) {
            Some(v) => self.text(v, &format!("{path}.{key}")),
            None => self.fail("WL131", path, format!("{key:?} is missing")),
        }
    }

    // ── parts ─────────────────────────────────────────────────────────

    fn part(&mut self, v: &J, path: &str, depth: usize) -> Option<Part> {
        let o = self.object(v, path)?;
        let named: Vec<&String> = o.keys().filter(|k| PARTS.contains(&k.as_str())).collect();
        let [name] = named[..] else {
            let keys: Vec<&str> = o.keys().map(String::as_str).filter(|k| !PART_PROPS.contains(k)).collect();
            return self.fail("WL131", path, format!("not one known part: {}", keys.join(", ")));
        };
        let id = self.parts;
        self.parts += 1;
        if self.parts == MAX_PARTS + 1 {
            return self.fail("WL136", path, format!("more than {MAX_PARTS} parts"));
        }
        if depth > MAX_DEPTH {
            return self.fail("WL136", path, format!("parts nest deeper than {MAX_DEPTH}"));
        }
        let mut known = vec![name.as_str()];
        known.extend(PART_PROPS);
        self.known(o, &known, path);
        let here = format!("{path}.{name}");
        let kind = self.part_kind(name, &o[name.as_str()], &here, depth)?;
        let commit = self.commit(o, path);
        if commit == Commit::Release
            && !matches!(kind, PartKind::Edit { edit: Edit::Slider | Edit::Dial, .. })
        {
            self.warn("WL131", path, "\"commit\" is for a slider, a dial or a handle");
        }
        Some(Part {
            kind,
            id,
            grow: self.plain(o, "grow", 0.0, path).max(0.0),
            align: self.align(o, "align", path),
            when: self.cond_at(o, "when", path),
            enabled: self.cond_at(o, "enabled", path),
            tooltip: o.get("tooltip").and_then(J::as_str).map(str::to_string),
            commit,
        })
    }

    fn commit(&mut self, o: &Obj, path: &str) -> Commit {
        self.word(o, "commit", &[("live", Commit::Live), ("release", Commit::Release)], Commit::Live, path)
    }

    fn align(&mut self, o: &Obj, key: &str, path: &str) -> Align {
        let names = [("start", Align::Start), ("center", Align::Center), ("end", Align::End)];
        self.word(o, key, &names, Align::Start, path)
    }

    fn parts(&mut self, v: Option<&J>, path: &str, depth: usize) -> Option<Vec<Part>> {
        let Some(items) = v.and_then(J::as_array) else {
            return self.fail("WL131", path, "expected a list of parts");
        };
        // Every part is read, so all that is wrong shows at once.
        let mut out = Vec::with_capacity(items.len());
        for (i, item) in items.iter().enumerate() {
            out.extend(self.part(item, &format!("{path}[{i}]"), depth + 1));
        }
        Some(out)
    }

    fn part_kind(&mut self, name: &str, v: &J, path: &str, depth: usize) -> Option<PartKind> {
        let edit = |edit, kind, typed| Some((edit, kind, typed));
        let edits = match name {
            "slider" => edit(Edit::Slider, UseKind::Number, false),
            "dial" => edit(Edit::Dial, UseKind::Number, false),
            "number" => edit(Edit::Number, UseKind::Number, true),
            "checkbox" => edit(Edit::CheckBox, UseKind::Bool, false),
            "switch" => edit(Edit::Switch, UseKind::Bool, false),
            "choice" => edit(Edit::Choice, UseKind::Choice, false),
            "segmented" => edit(Edit::Segmented, UseKind::Choice, false),
            "text" => edit(Edit::Text, UseKind::Text, true),
            _ => None,
        };
        if let Some((edit, kind, typed)) = edits {
            let o = self.object(v, path)?;
            self.known(o, &["bind"], path);
            let bind = self.string(o, "bind", path)?;
            self.note(&bind, kind, typed, path);
            return Some(PartKind::Edit { edit, bind });
        }
        Some(match name {
            "column" => PartKind::Column(self.parts(Some(v), path, depth)?),
            "row" => PartKind::Row(self.parts(Some(v), path, depth)?),
            "label" => PartKind::Label(self.text(v, path)?),
            "separator" => PartKind::Separator,
            "icon" | "field" => {
                let Some(s) = v.as_str() else {
                    return self.fail("WL131", path, "expected a name");
                };
                if name == "icon" {
                    PartKind::Icon(s.into())
                } else {
                    self.note(s, UseKind::Field, true, path);
                    PartKind::Field(s.into())
                }
            }
            "value" if v.is_string() => PartKind::Value(self.text(v, path)?),
            _ => {
                let o = self.object(v, path)?;
                match name {
                    "value" => {
                        self.known(o, &["text"], path);
                        PartKind::Value(self.text_at(o, "text", path)?)
                    }
                    "group" => {
                        self.known(o, &["title", "children"], path);
                        let title = self.text_at(o, "title", path)?;
                        PartKind::Group { title, children: self.parts(o.get("children"), path, depth)? }
                    }
                    "section" => {
                        self.known(o, &["title", "open", "children"], path);
                        PartKind::Section {
                            title: self.text_at(o, "title", path)?,
                            open: self.ui_target(o, "open", path)?,
                            children: self.parts(o.get("children"), path, depth)?,
                        }
                    }
                    "tabs" => self.tabs(o, path, depth)?,
                    "tag" => {
                        self.known(o, &["text", "tone"], path);
                        let tones = [
                            ("neutral", Tone::Neutral),
                            ("accent", Tone::Accent),
                            ("success", Tone::Success),
                            ("warning", Tone::Warning),
                            ("danger", Tone::Danger),
                        ];
                        let text = self.text_at(o, "text", path)?;
                        PartKind::Tag { text, tone: self.word(o, "tone", &tones, Tone::Neutral, path) }
                    }
                    "progress" => {
                        self.known(o, &["bind", "from", "shape"], path);
                        let value = o.get("bind").cloned().unwrap_or(J::Null);
                        let value = self.expr(&value, path, 0)?;
                        let from = match o.get("from") {
                            Some(v) => self.pair(Some(v), path)?,
                            None => (0.0, 1.0),
                        };
                        let ring = self.word(o, "shape", &[("bar", false), ("ring", true)], false, path);
                        PartKind::Progress { value, from, ring }
                    }
                    "button" => {
                        self.known(o, &["press"], path);
                        let press = self.string(o, "press", path)?;
                        self.note(&press, UseKind::Press, false, path);
                        PartKind::Button { press }
                    }
                    "draw" => PartKind::Draw(Box::new(self.drawing(o, path)?)),
                    _ => return self.fail("WL131", path, format!("unknown part {name:?}")),
                }
            }
        })
    }

    fn tabs(&mut self, o: &Obj, path: &str, depth: usize) -> Option<PartKind> {
        self.known(o, &["bind", "pages"], path);
        let bind = self.ui_target(o, "bind", path)?;
        let mut pages = Vec::new();
        for (i, page) in self.list(o, "pages", path)?.iter().enumerate() {
            let here = format!("{path}.pages[{i}]");
            let p = self.object(page, &here)?;
            self.known(p, &["title", "children"], &here);
            let title = self.text_at(p, "title", &here)?;
            pages.push((title, self.parts(p.get("children"), &here, depth)?));
        }
        if pages.is_empty() {
            return self.fail("WL131", path, "tabs need a page");
        }
        Some(PartKind::Tabs { bind, pages })
    }

    // ── drawings ──────────────────────────────────────────────────────

    fn drawing(&mut self, o: &Obj, path: &str) -> Option<Drawing> {
        self.known(o, &["size", "fit", "label", "shapes", "handles", "scene"], path);
        let size = self.pair(o.get("size"), &format!("{path}.size"))?;
        if size.0 <= 0.0 || size.1 <= 0.0 {
            return self.fail("WL131", path, "a drawing's size must be above 0");
        }
        let label = o.get("label").and_then(J::as_str).unwrap_or_default().to_string();
        if label.is_empty() {
            self.warn("WL137", path, "a drawing needs a \"label\" for people who cannot see it");
        }
        let fit =
            self.word(o, "fit", &[("center", Fit::Center), ("stretch_x", Fit::StretchX)], Fit::Center, path);
        let scene = match o.get("scene").and_then(J::as_str) {
            Some(name) => {
                let name = name.strip_prefix("display:").unwrap_or(name).to_string();
                self.note(&name, UseKind::Read, false, path);
                Some(name)
            }
            None => None,
        };
        let shapes = match o.get("shapes") {
            Some(v) => self.shapes(v, &format!("{path}.shapes"), 0)?,
            None => Vec::new(),
        };
        let mut handles = Vec::new();
        if o.contains_key("handles") {
            for (i, h) in self.list(o, "handles", path)?.iter().enumerate() {
                handles.extend(self.handle(h, &format!("{path}.handles[{i}]")));
            }
        }
        Some(Drawing { size, fit, label, shapes, handles, scene })
    }

    fn shapes(&mut self, v: &J, path: &str, depth: usize) -> Option<Vec<Shape>> {
        let Some(items) = v.as_array() else {
            return self.fail("WL131", path, "expected a list of shapes");
        };
        let mut out = Vec::with_capacity(items.len().min(MAX_SHAPES));
        for (i, s) in items.iter().enumerate() {
            out.extend(self.shape(s, &format!("{path}[{i}]"), depth));
        }
        Some(out)
    }

    fn at(&mut self, v: Option<&J>, path: &str) -> Option<At> {
        match v.and_then(J::as_array).map(Vec::as_slice) {
            Some([x, y]) => Some((self.expr(x, path, 0)?, self.expr(y, path, 0)?)),
            _ => self.fail("WL131", path, "expected a point, [x, y]"),
        }
    }

    fn expr_at(&mut self, o: &Obj, key: &str, default: f64, path: &str) -> Option<Expr> {
        o.get(key).map_or(Some(Expr::Num(default)), |v| self.expr(v, &format!("{path}.{key}"), 0))
    }

    fn colour(&mut self, o: &Obj, key: &str, path: &str) -> Option<Colour> {
        let v = o.get(key)?;
        let names = [
            ("accent", Colour::Accent),
            ("text", Colour::Text),
            ("muted", Colour::Muted),
            ("surface", Colour::Surface),
            ("border", Colour::Border),
            ("success", Colour::Success),
            ("warning", Colour::Warning),
            ("danger", Colour::Danger),
        ];
        let text = v.as_str().unwrap_or_default();
        if let Some((_, c)) = names.iter().find(|(n, _)| *n == text) {
            return Some(*c);
        }
        match text.strip_prefix("series-").and_then(|n| n.parse::<usize>().ok()) {
            Some(n @ 1..=8) => Some(Colour::Series(n - 1)),
            _ => {
                self.warn("WL131", path, format!("{key} is {v}, not a theme colour's name"));
                Some(Colour::Text)
            }
        }
    }

    fn points(&mut self, v: Option<&J>, path: &str) -> Option<Points> {
        if let Some(o) = v.and_then(J::as_object).filter(|o| o.contains_key("each")) {
            self.known(o, &["each", "at"], path);
            let name = self.string(o, "each", path)?;
            let list = self.reference(&name, path)?;
            let outer = std::mem::replace(&mut self.in_each, true);
            let at = self.at(o.get("at"), &format!("{path}.at"));
            self.in_each = outer;
            return Some(Points::Each { list, at: Box::new(at?) });
        }
        if let Some(o) = v.and_then(J::as_object) {
            self.known(o, &["data", "x", "y", "range"], path);
            let name = self.string(o, "data", path)?;
            let data = self.reference(&name, path)?;
            let x = self.pair(o.get("x"), &format!("{path}.x"))?;
            let y = self.pair(o.get("y"), &format!("{path}.y"))?;
            let range = match o.get("range") {
                Some(v) => Some(self.pair(Some(v), &format!("{path}.range"))?),
                None => None,
            };
            return Some(Points::Data { data, x, y, range });
        }
        let Some(items) = v.and_then(J::as_array) else {
            return self.fail("WL131", path, "expected a list of points");
        };
        let mut out = Vec::with_capacity(items.len());
        for (i, p) in items.iter().enumerate() {
            out.push(self.at(Some(p), &format!("{path}[{i}]"))?);
        }
        Some(Points::List(out))
    }

    fn shape(&mut self, v: &J, path: &str, depth: usize) -> Option<Shape> {
        let o = self.object(v, path)?;
        self.shapes += 1;
        if self.shapes == MAX_SHAPES + 1 && !self.scene {
            return self.fail("WL136", path, format!("more than {MAX_SHAPES} shapes"));
        }
        let named: Vec<&String> = o.keys().filter(|k| SHAPES.contains(&k.as_str())).collect();
        let [name] = named[..] else {
            let keys: Vec<&str> = o.keys().map(String::as_str).filter(|k| !SHAPE_PROPS.contains(k)).collect();
            return self.fail("WL131", path, format!("not one known shape: {}", keys.join(", ")));
        };
        let mut known = vec![name.as_str()];
        known.extend(SHAPE_PROPS);
        self.known(o, &known, path);
        let here = format!("{path}.{name}");
        let s = self.object(&o[name.as_str()], &here)?;
        let kind = self.shape_kind(name, s, &here, depth)?;
        let mut dash = Vec::new();
        if o.contains_key("dash") {
            for v in self.list(o, "dash", path)? {
                dash.push(self.number(v, path)?.max(0.0));
            }
        }
        Some(Shape {
            kind,
            style: Style {
                stroke: self.colour(o, "stroke", path),
                fill: self.colour(o, "fill", path),
                width: self.plain(o, "width", 1.0, path).max(0.0),
                // A dash with no length would never end.
                dash: if dash.iter().sum::<f64>() > 0.5 { dash } else { Vec::new() },
                opacity: self.plain(o, "opacity", 1.0, path).clamp(0.0, 1.0),
                when: self.cond_at(o, "when", path),
            },
        })
    }

    fn shape_kind(&mut self, name: &str, s: &Obj, path: &str, depth: usize) -> Option<ShapeKind> {
        let keys: &[&str] = match name {
            "line" => &["from", "to"],
            "polyline" => &["points", "closed"],
            "area" => &["points", "base"],
            "rect" => &["at", "size", "radius"],
            "ellipse" => &["center", "radius"],
            "arc" => &["center", "radius", "start", "sweep"],
            "text" => &["at", "text", "anchor", "size"],
            "icon" => &["at", "name", "size"],
            "grid" => &["x", "y"],
            _ => &["in", "shapes"],
        };
        self.known(s, keys, path);
        Some(match name {
            "line" => {
                ShapeKind::Line { from: self.at(s.get("from"), path)?, to: self.at(s.get("to"), path)? }
            }
            "polyline" => ShapeKind::Polyline {
                points: self.points(s.get("points"), path)?,
                closed: s.get("closed").and_then(J::as_bool).unwrap_or(false),
            },
            "area" => ShapeKind::Area {
                points: self.points(s.get("points"), path)?,
                base: self.expr_at(s, "base", 0.0, path)?,
            },
            "rect" => ShapeKind::Rect {
                at: self.at(s.get("at"), path)?,
                size: self.at(s.get("size"), path)?,
                radius: self.plain(s, "radius", 0.0, path).max(0.0),
            },
            "ellipse" => ShapeKind::Ellipse {
                center: self.at(s.get("center"), path)?,
                radius: self.at(s.get("radius"), path)?,
            },
            "arc" => ShapeKind::Arc {
                center: self.at(s.get("center"), path)?,
                radius: self.expr_at(s, "radius", 0.0, path)?,
                start: self.expr_at(s, "start", 0.0, path)?,
                sweep: self.expr_at(s, "sweep", 360.0, path)?,
            },
            "text" => {
                let sizes = [("small", 10.0), ("normal", 12.0), ("large", 16.0)];
                ShapeKind::Text {
                    at: self.at(s.get("at"), path)?,
                    text: self.text_at(s, "text", path)?,
                    anchor: self.align(s, "anchor", path),
                    size: self.word(s, "size", &sizes, 12.0, path),
                }
            }
            "icon" => ShapeKind::Icon {
                at: self.at(s.get("at"), path)?,
                name: self.string(s, "name", path)?,
                size: self.plain(s, "size", 16.0, path).clamp(1.0, 512.0),
            },
            "grid" => ShapeKind::Grid {
                x: self.plain(s, "x", 0.0, path).max(0.0),
                y: self.plain(s, "y", 0.0, path).max(0.0),
            },
            _ => {
                if depth >= MAX_DEPTH {
                    return self.fail("WL136", path, format!("shapes nest deeper than {MAX_DEPTH}"));
                }
                let name = self.string(s, "in", path)?;
                let list = self.reference(&name, path)?;
                let outer = std::mem::replace(&mut self.in_each, true);
                let shapes = s.get("shapes").cloned().unwrap_or(J::Null);
                let shapes = self.shapes(&shapes, &format!("{path}.shapes"), depth + 1);
                self.in_each = outer;
                ShapeKind::Each { list, shapes: shapes? }
            }
        })
    }

    fn handle(&mut self, v: &J, path: &str) -> Option<Handle> {
        let o = self.object(v, path)?;
        let points = match o.get("points") {
            Some(v) => {
                self.known(o, &["id", "points", "shape", "label", "commit", "when"], path);
                Some(self.point_list(v, &format!("{path}.points"))?)
            }
            None => {
                let known = ["id", "at", "shape", "label", "drag", "on_click", "region", "commit", "when"];
                self.known(o, &known, path);
                None
            }
        };
        let id = self.string(o, "id", path)?;
        let label = o.get("label").and_then(J::as_str).unwrap_or_default().to_string();
        if label.is_empty() {
            self.warn("WL137", path, format!("handle {id:?} needs a \"label\""));
        }
        let region = match o.get("region") {
            Some(v) => Some(self.region(v, &format!("{path}.region"))?),
            None => None,
        };
        let at = match (o.get("at"), &region) {
            // Each point has its own.
            _ if points.is_some() => (Expr::Num(0.0), Expr::Num(0.0)),
            (Some(v), _) => self.at(Some(v), &format!("{path}.at"))?,
            // A region is its own place.
            (None, Some(Region::Rect { at, size })) => {
                let mid = |a: &Expr, s: &Expr| {
                    Expr::Add(vec![a.clone(), Expr::Mul(vec![s.clone(), Expr::Num(0.5)])])
                };
                (mid(&at.0, &size.0), mid(&at.1, &size.1))
            }
            (None, Some(Region::Ellipse { center, .. })) => center.clone(),
            (None, Some(Region::Points(p))) if !p.is_empty() => p[0].clone(),
            _ => return self.fail("WL131", path, "a handle needs \"at\", a \"region\" or \"points\""),
        };
        let mut drag = Drag::default();
        if let Some(v) = o.get("drag") {
            let d = self.object(v, &format!("{path}.drag"))?;
            self.known(d, &["x", "y"], &format!("{path}.drag"));
            drag.x = self.axis(d.get("x"), &format!("{path}.drag.x"));
            drag.y = self.axis(d.get("y"), &format!("{path}.drag.y"));
        }
        let on_click = match o.get("on_click") {
            Some(v) => Some(self.choose(v, &format!("{path}.on_click"))?),
            None => None,
        };
        let marks = [("dot", Mark::Dot), ("square", Mark::Square), ("diamond", Mark::Diamond)];
        Some(Handle {
            id,
            at,
            mark: self.word(o, "shape", &marks, Mark::Dot, path),
            region,
            label,
            drag,
            points,
            on_click,
            commit: self.commit(o, path),
            when: self.cond_at(o, "when", path),
        })
    }

    /// The points of a graph: the rows of a table control.
    fn point_list(&mut self, v: &J, path: &str) -> Option<PointList> {
        let o = self.object(v, path)?;
        let known = ["in", "x", "y", "sorted", "lock_ends", "add", "remove", "min", "max"];
        self.known(o, &known, path);
        let list = self.string(o, "in", path)?;
        self.note(&list, UseKind::Points, false, path);
        let on = |key: &str, default: bool| o.get(key).and_then(J::as_bool).unwrap_or(default);
        let count = |key: &str| o.get(key).and_then(J::as_u64).map(|n| n as usize);
        let max = count("max").unwrap_or(MAX_POINT_ROWS).min(MAX_POINT_ROWS);
        Some(PointList {
            list,
            x: self.span(o.get("x"), &format!("{path}.x"))?,
            y: self.span(o.get("y"), &format!("{path}.y"))?,
            sorted: on("sorted", true),
            lock_ends: on("lock_ends", false),
            add: on("add", false),
            remove: on("remove", false),
            min: count("min").unwrap_or(0).min(max),
            max,
        })
    }

    fn span(&mut self, v: Option<&J>, path: &str) -> Option<Span> {
        let o = self.object(v.unwrap_or(&J::Null), path)?;
        self.known(o, &["item", "from", "to", "step"], path);
        let item = match o.get("item") {
            Some(J::String(s)) => s.clone(),
            Some(J::Number(n)) if n.is_u64() => n.to_string(),
            _ => return self.fail("WL131", path, "\"item\" is a column's number, or a name"),
        };
        let from = self.pair(o.get("from"), &format!("{path}.from"))?;
        let to = self.pair(o.get("to"), &format!("{path}.to"))?;
        if from.0 == from.1 || to.0 == to.1 {
            return self.fail("WL131", path, "\"from\" and \"to\" each need two different ends");
        }
        let fine = (from.1 - from.0).abs() / 1000.0;
        let step = self.plain(o, "step", fine, path);
        Some(Span { item, from, to, step: if step > 0.0 { step } else { fine } })
    }

    fn axis(&mut self, v: Option<&J>, path: &str) -> Option<Axis> {
        let o = self.object(v?, path)?;
        self.known(o, &["bind", "per"], path);
        let bind = self.string(o, "bind", path)?;
        let per = self.pair(o.get("per"), &format!("{path}.per"))?;
        if per.0 == 0.0 {
            return self.fail("WL131", path, "\"per\" is [distance, change]; the distance cannot be 0");
        }
        self.note(&bind, UseKind::Number, false, path);
        Some(Axis { bind, per })
    }

    fn choose(&mut self, v: &J, path: &str) -> Option<Choose> {
        let o = self.object(v, path)?;
        self.known(o, &["set", "press"], path);
        let mut out = Choose::default();
        if let Some(set) = o.get("set") {
            for (name, value) in self.object(set, path)? {
                self.note(name, UseKind::Set, false, path);
                out.set.push((name.clone(), value.clone()));
            }
        }
        if o.contains_key("press") {
            let press = self.string(o, "press", path)?;
            self.note(&press, UseKind::Press, false, path);
            out.press = Some(press);
        }
        Some(out)
    }

    fn region(&mut self, v: &J, path: &str) -> Option<Region> {
        let o = self.object(v, path)?;
        self.known(o, &["rect", "ellipse", "points"], path);
        if let Some(r) = o.get("rect") {
            let r = self.object(r, path)?;
            Some(Region::Rect { at: self.at(r.get("at"), path)?, size: self.at(r.get("size"), path)? })
        } else if let Some(e) = o.get("ellipse") {
            let e = self.object(e, path)?;
            let (center, radius) = (self.at(e.get("center"), path)?, self.at(e.get("radius"), path)?);
            Some(Region::Ellipse { center, radius })
        } else {
            match self.points(o.get("points"), path)? {
                Points::List(p) => Some(Region::Points(p)),
                Points::Data { .. } | Points::Each { .. } => {
                    self.fail("WL131", path, "a region has points of its own")
                }
            }
        }
    }
}

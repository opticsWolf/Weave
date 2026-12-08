// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A new group's spec (`GroupSpec.to_dict()`), from its members' boxes:
//! Python's `weave.group.model.build_spec` and `weave.group.layout.
//! infer_layout`, so a front end without Python groups as the canvas does.
//!
//! The layout is a recursive guillotine ("X-Y") cut: rectangles whose
//! extents overlap along X are one column, two or more columns are a
//! horizontal split (likewise rows, a vertical split); more panes win,
//! then the wider gap, then columns. Where nothing cuts cleanly the pile
//! is cut at the widest jump between centres. Same input, same spec as
//! Python, to the pane size (Python's `round` -- half to even -- included).

use std::collections::BTreeSet;

use serde_json::{json, Map, Value as J};

/// `GroupSpec`'s dict version.
pub const SPEC_VERSION: i64 = 1;
/// The longest generated title, in characters.
pub const GROUP_TITLE_MAX: usize = 64;

/// A member's box on the canvas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Bounds {
    fn span(&self, horizontal: bool) -> (f64, f64) {
        if horizontal {
            (self.x, self.x + self.w)
        } else {
            (self.y, self.y + self.h)
        }
    }
    fn centre(&self, horizontal: bool) -> f64 {
        let (a, b) = self.span(horizontal);
        (a + b) / 2.0
    }
}

/// A member: its uid, box, title and ports (`(name, is_output)` in the
/// node's order).
#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub uid: String,
    pub bounds: Bounds,
    pub title: String,
    pub ports: Vec<(String, bool)>,
}

/// A wire touching the members: `(src, output, dst, input)`.
pub type Wire = (String, String, String, String);

/// The layout tree.
#[derive(Clone, Debug, PartialEq)]
pub enum Split {
    Leaf(String),
    Split { horizontal: bool, sizes: Vec<i64>, children: Vec<Split> },
}

impl Split {
    pub fn members(&self) -> Vec<String> {
        let mut out = Vec::new();
        fn walk(s: &Split, out: &mut Vec<String>) {
            match s {
                Split::Leaf(m) => out.push(m.clone()),
                Split::Split { children, .. } => children.iter().for_each(|c| walk(c, out)),
            }
        }
        walk(self, &mut out);
        out
    }

    /// `SplitNode.from_dict`: `None` for a shape it does not describe.
    pub fn from_json(v: &J) -> Option<Split> {
        if let Some(m) = v.get("member").and_then(J::as_str) {
            return Some(Split::Leaf(m.to_string()));
        }
        let children: Vec<Split> =
            v.get("children")?.as_array()?.iter().map(Split::from_json).collect::<Option<_>>()?;
        if children.is_empty() {
            return None;
        }
        let horizontal = v.get("orientation").and_then(J::as_str).unwrap_or("h") != "v";
        let mut sizes: Vec<i64> = v
            .get("sizes")
            .and_then(J::as_array)
            .map(|s| s.iter().map(|x| x.as_f64().map_or(1, |f| f.round() as i64).max(1)).collect())
            .unwrap_or_default();
        sizes.resize(children.len(), 1);
        Some(Split::Split { horizontal, sizes, children })
    }

    /// The same tree with each pane's member renamed by *to*.
    pub fn renamed(&self, to: &dyn Fn(&str) -> String) -> Split {
        match self {
            Split::Leaf(m) => Split::Leaf(to(m)),
            Split::Split { horizontal, sizes, children } => Split::Split {
                horizontal: *horizontal,
                sizes: sizes.clone(),
                children: children.iter().map(|c| c.renamed(to)).collect(),
            },
        }
    }

    /// The tree without the panes of members not in *kept*; a split left
    /// with one child becomes that child. `None` when no pane is left.
    pub fn pruned(&self, kept: &[String]) -> Option<Split> {
        match self {
            Split::Leaf(m) => kept.contains(m).then(|| self.clone()),
            Split::Split { horizontal, sizes, children } => {
                let mut left = Vec::new();
                let mut left_sizes = Vec::new();
                for (i, c) in children.iter().enumerate() {
                    if let Some(c) = c.pruned(kept) {
                        left.push(c);
                        left_sizes.push(sizes.get(i).copied().unwrap_or(1));
                    }
                }
                match left.len() {
                    0 => None,
                    1 => left.pop(),
                    _ => Some(Split::Split { horizontal: *horizontal, sizes: left_sizes, children: left }),
                }
            }
        }
    }

    /// The split at *path* (a child index per level), mutably.
    pub fn at_mut(&mut self, path: &[usize]) -> Option<&mut Split> {
        let mut here = self;
        for &i in path {
            match here {
                Split::Split { children, .. } => here = children.get_mut(i)?,
                Split::Leaf(_) => return None,
            }
        }
        Some(here)
    }

    /// Every split's path and orientation, outermost first (the dialog's
    /// Layout tab, Qt's `splits_of`).
    pub fn splits(&self) -> Vec<(Vec<usize>, bool, usize)> {
        let mut out = Vec::new();
        fn walk(s: &Split, path: &mut Vec<usize>, out: &mut Vec<(Vec<usize>, bool, usize)>) {
            if let Split::Split { horizontal, children, .. } = s {
                out.push((path.clone(), *horizontal, children.len()));
                for (i, c) in children.iter().enumerate() {
                    path.push(i);
                    walk(c, path, out);
                    path.pop();
                }
            }
        }
        walk(self, &mut Vec::new(), &mut out);
        out
    }

    pub fn to_json(&self) -> J {
        match self {
            Split::Leaf(m) => json!({"member": m}),
            Split::Split { horizontal, sizes, children } => json!({
                "orientation": if *horizontal { "h" } else { "v" },
                "sizes": sizes,
                "children": children.iter().map(Split::to_json).collect::<Vec<_>>(),
            }),
        }
    }
}

/// Python's `round` (half to even), as an integer.
fn py_round(x: f64) -> i64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 {
        let t = x.trunc();
        if (t as i64) % 2 == 0 {
            t as i64
        } else {
            r as i64
        }
    } else {
        r as i64
    }
}

fn cmp(a: f64, b: f64) -> std::cmp::Ordering {
    a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
}

/// `weave.group.layout.infer_layout`: the splitter tree for *boxes* (in
/// the caller's order, which breaks ties).
pub fn infer_layout(boxes: &[(String, Bounds)]) -> Result<Split, String> {
    if boxes.is_empty() {
        return Err("infer_layout needs at least one rectangle".into());
    }
    if let Some((m, b)) = boxes.iter().find(|(_, b)| b.w < 0.0 || b.h < 0.0) {
        return Err(format!("rectangle of {m:?} has a negative size: {b:?}"));
    }
    let ids: Vec<usize> = (0..boxes.len()).collect();
    Ok(layout(&ids, boxes))
}

fn layout(ids: &[usize], boxes: &[(String, Bounds)]) -> Split {
    if ids.len() == 1 {
        return Split::Leaf(boxes[ids[0]].0.clone());
    }
    let (horizontal, groups) = clean_cut(ids, boxes).unwrap_or_else(|| forced_cut(ids, boxes));
    let children = groups.iter().map(|g| layout(g, boxes)).collect();
    let sizes = groups.iter().map(|g| extent(g, boxes, horizontal)).collect();
    flatten(horizontal, children, sizes)
}

fn clusters(ids: &[usize], boxes: &[(String, Bounds)], horizontal: bool) -> (Vec<Vec<usize>>, f64) {
    let position = |i: usize| ids.iter().position(|&x| x == i).unwrap_or(0);
    let mut order = ids.to_vec();
    order.sort_by(|&a, &b| {
        cmp(boxes[a].1.span(horizontal).0, boxes[b].1.span(horizontal).0).then(position(a).cmp(&position(b)))
    });
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut gaps: Vec<f64> = Vec::new();
    let mut end: Option<f64> = None;
    for i in order {
        let (start, stop) = boxes[i].1.span(horizontal);
        match end {
            Some(e) if start < e => {
                groups.last_mut().expect("a group").push(i);
                end = Some(e.max(stop));
            }
            _ => {
                if let Some(e) = end {
                    gaps.push(start - e);
                }
                groups.push(vec![i]);
                end = Some(stop);
            }
        }
    }
    for g in &mut groups {
        g.sort_by_key(|&i| position(i));
    }
    let gap = gaps.iter().copied().fold(None, |m: Option<f64>, g| Some(m.map_or(g, |m| m.min(g))));
    (groups, gap.unwrap_or(0.0))
}

fn clean_cut(ids: &[usize], boxes: &[(String, Bounds)]) -> Option<(bool, Vec<Vec<usize>>)> {
    type Cut = ((usize, f64, i32), bool, Vec<Vec<usize>>);
    let mut best: Option<Cut> = None;
    for (rank, horizontal) in [true, false].into_iter().enumerate() {
        let (groups, gap) = clusters(ids, boxes, horizontal);
        if groups.len() < 2 {
            continue;
        }
        let key = (groups.len(), gap, -(rank as i32));
        let better = match &best {
            None => true,
            Some((k, _, _)) => {
                (key.0, key.1, key.2).partial_cmp(&(k.0, k.1, k.2)) == Some(std::cmp::Ordering::Greater)
            }
        };
        if better {
            best = Some((key, horizontal, groups));
        }
    }
    best.map(|(_, h, g)| (h, g))
}

fn forced_cut(ids: &[usize], boxes: &[(String, Bounds)]) -> (bool, Vec<Vec<usize>>) {
    let spread = |h: bool| {
        let c: Vec<f64> = ids.iter().map(|&i| boxes[i].1.centre(h)).collect();
        c.iter().copied().fold(f64::MIN, f64::max) - c.iter().copied().fold(f64::MAX, f64::min)
    };
    let horizontal = spread(true) >= spread(false);
    let position = |i: usize| ids.iter().position(|&x| x == i).unwrap_or(0);
    let mut order = ids.to_vec();
    order.sort_by(|&a, &b| {
        cmp(boxes[a].1.centre(horizontal), boxes[b].1.centre(horizontal)).then(position(a).cmp(&position(b)))
    });
    let centres: Vec<f64> = order.iter().map(|&i| boxes[i].1.centre(horizontal)).collect();
    let jumps: Vec<f64> = centres.windows(2).map(|w| w[1] - w[0]).collect();
    let widest = jumps.iter().copied().fold(f64::MIN, f64::max);
    let at = jumps.iter().position(|&j| j == widest).unwrap_or(0) + 1;
    (horizontal, vec![order[..at].to_vec(), order[at..].to_vec()])
}

fn extent(group: &[usize], boxes: &[(String, Bounds)], horizontal: bool) -> i64 {
    let starts = group.iter().map(|&i| boxes[i].1.span(horizontal).0).fold(f64::MAX, f64::min);
    let ends = group.iter().map(|&i| boxes[i].1.span(horizontal).1).fold(f64::MIN, f64::max);
    py_round(ends - starts).max(1)
}

fn flatten(horizontal: bool, children: Vec<Split>, sizes: Vec<i64>) -> Split {
    let mut out_children = Vec::new();
    let mut out_sizes = Vec::new();
    for (child, size) in children.into_iter().zip(sizes) {
        match child {
            Split::Split { horizontal: h, sizes: inner, children: grand } if h == horizontal => {
                let total = inner.iter().sum::<i64>().max(1);
                for (g, part) in grand.into_iter().zip(inner) {
                    out_children.push(g);
                    out_sizes.push(py_round(size as f64 * part as f64 / total as f64).max(1));
                }
            }
            other => {
                out_children.push(other);
                out_sizes.push(size);
            }
        }
    }
    Split::Split { horizontal, sizes: out_sizes, children: out_children }
}

/// `group_title`: `Group: A + B + C`, at most *limit* characters, cut at
/// whole names.
pub fn group_title(names: &[String], limit: usize) -> String {
    const PREFIX: &str = "Group: ";
    const JOIN: &str = " + ";
    const MORE: &str = " + …";
    let names: Vec<String> = names
        .iter()
        .map(|n| if n.trim().is_empty() { "Untitled".into() } else { n.trim().to_string() })
        .collect();
    if names.is_empty() {
        return PREFIX.trim_end_matches([':', ' ']).to_string();
    }
    let len = |s: &str| s.chars().count();
    let full = format!("{PREFIX}{}", names.join(JOIN));
    if len(&full) <= limit {
        return full;
    }
    let mut kept = vec![names[0].clone()];
    for name in &names[1..] {
        let mut trial = kept.clone();
        trial.push(name.clone());
        if len(&format!("{PREFIX}{}{MORE}", trial.join(JOIN))) > limit {
            break;
        }
        kept.push(name.clone());
    }
    let more = if kept.len() < names.len() { MORE } else { "" };
    format!("{PREFIX}{}{more}", kept.join(JOIN))
}

/// `infer_ports`: every member port not wired to another member, in
/// member order then port order (an output also feeding the outside stays).
pub fn infer_ports(members: &[&Member], wires: &[Wire]) -> Vec<J> {
    let inside: BTreeSet<&str> = members.iter().map(|m| m.uid.as_str()).collect();
    let mut internal: BTreeSet<(String, String, bool)> = BTreeSet::new();
    let mut outward: BTreeSet<(String, String, bool)> = BTreeSet::new();
    for (src, out, dst, input) in wires {
        if inside.contains(src.as_str()) && inside.contains(dst.as_str()) {
            internal.insert((src.clone(), out.clone(), true));
            internal.insert((dst.clone(), input.clone(), false));
        } else if inside.contains(src.as_str()) {
            outward.insert((src.clone(), out.clone(), true));
        }
    }
    let internal: BTreeSet<_> = internal.difference(&outward).cloned().collect();
    let mut entries = Vec::new();
    let mut order = [0i64, 0i64];
    for m in members {
        for (port, is_output) in &m.ports {
            if internal.contains(&(m.uid.clone(), port.clone(), *is_output)) {
                continue;
            }
            let side = usize::from(*is_output);
            entries.push(json!({"member": m.uid, "port": port, "is_output": is_output,
                                "label": null, "visible": true, "order": order[side]}));
            order[side] += 1;
        }
    }
    entries
}

/// `build_spec`: a new group's spec over *members* (at least two), as
/// `GroupSpec.to_dict()` writes it.
pub fn build_spec(
    uuid: &str,
    members: &[Member],
    wires: &[Wire],
    header_color_index: Option<i64>,
) -> Result<J, String> {
    if members.len() < 2 {
        return Err(format!("a group needs at least two members, not {}", members.len()));
    }
    let boxes: Vec<(String, Bounds)> = members.iter().map(|m| (m.uid.clone(), m.bounds)).collect();
    let layout = infer_layout(&boxes)?;
    let order = layout.members();
    let by_uid = |u: &str| members.iter().find(|m| m.uid == u).expect("a member");
    let ordered: Vec<&Member> = order.iter().map(|u| by_uid(u)).collect();
    let left = ordered.iter().map(|m| m.bounds.x).fold(f64::MAX, f64::min);
    let top = ordered.iter().map(|m| m.bounds.y).fold(f64::MAX, f64::min);
    let right = ordered.iter().map(|m| m.bounds.x + m.bounds.w).fold(f64::MIN, f64::max);
    let bottom = ordered.iter().map(|m| m.bounds.y + m.bounds.h).fold(f64::MIN, f64::max);
    let mut offsets = Map::new();
    for m in &ordered {
        offsets.insert(m.uid.clone(), json!([m.bounds.x - left, m.bounds.y - top]));
    }
    let titles: Vec<String> = ordered.iter().map(|m| m.title.clone()).collect();
    Ok(json!({
        "version": SPEC_VERSION,
        "uuid": uuid,
        "title": group_title(&titles, GROUP_TITLE_MAX),
        "pos": [left, top],
        "size": [right - left, bottom - top],
        "members": order,
        "offsets": offsets,
        "layout": layout.to_json(),
        "ports": infer_ports(&ordered, wires),
        "captions": false,
        "header_color_index": header_color_index,
        "minimized": false,
        "icon": null,
    }))
}

/// One exposed member port (`GroupPortEntry`).
#[derive(Clone, Debug, PartialEq)]
pub struct PortEntry {
    pub member: String,
    pub port: String,
    pub is_output: bool,
    /// `None`: "Member · port".
    pub label: Option<String>,
    pub visible: bool,
    pub order: i64,
}

impl PortEntry {
    pub fn to_json(&self) -> J {
        json!({"member": self.member, "port": self.port, "is_output": self.is_output,
               "label": self.label, "visible": self.visible, "order": self.order})
    }
}

/// A group spec as the canvas draws it (`GroupSpec`): one node standing
/// for its members, laid out in panes.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupSpec {
    pub uid: String,
    pub title: String,
    pub members: Vec<String>,
    /// Each member's place less the group's.
    pub offsets: Vec<(String, (f64, f64))>,
    pub pos: (f64, f64),
    pub size: (f64, f64),
    pub layout: Split,
    pub ports: Vec<PortEntry>,
    pub captions: bool,
    pub minimized: bool,
    /// The middle stage of the minimize cycle: the body shows, the port
    /// rows fold into the header's summary ports.
    pub ports_collapsed: bool,
    pub color: Option<i64>,
    /// The spec as read, so a change keeps what this does not know.
    pub raw: J,
}

impl GroupSpec {
    /// The spec in *v*; `None` for one without a layout (a native host's
    /// bare record), which the canvas draws as a frame round its members.
    pub fn parse(v: &J) -> Option<GroupSpec> {
        let pair = |k: &str| Some((v.get(k)?.get(0)?.as_f64()?, v.get(k)?.get(1)?.as_f64()?));
        let members: Vec<String> =
            v.get("members")?.as_array()?.iter().filter_map(|m| m.as_str().map(str::to_string)).collect();
        let layout = Split::from_json(v.get("layout")?)?;
        let offsets = v
            .get("offsets")
            .and_then(J::as_object)
            .map(|o| {
                o.iter()
                    .filter_map(|(k, p)| Some((k.clone(), (p.get(0)?.as_f64()?, p.get(1)?.as_f64()?))))
                    .collect()
            })
            .unwrap_or_default();
        let ports = v
            .get("ports")
            .and_then(J::as_array)
            .map(|ps| {
                ps.iter()
                    .filter_map(|e| {
                        Some(PortEntry {
                            member: e.get("member")?.as_str()?.to_string(),
                            port: e.get("port")?.as_str()?.to_string(),
                            is_output: e.get("is_output")?.as_bool()?,
                            label: e.get("label").and_then(J::as_str).map(str::to_string),
                            visible: e.get("visible").and_then(J::as_bool).unwrap_or(true),
                            order: e.get("order").and_then(J::as_i64).unwrap_or(0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(GroupSpec {
            uid: v.get("uuid")?.as_str()?.to_string(),
            title: v.get("title").and_then(J::as_str).unwrap_or("Group").to_string(),
            members,
            offsets,
            pos: pair("pos").unwrap_or_default(),
            size: pair("size").unwrap_or_default(),
            layout,
            ports,
            captions: v.get("captions").and_then(J::as_bool).unwrap_or(false),
            minimized: v.get("minimized").and_then(J::as_bool).unwrap_or(false),
            ports_collapsed: v.get("ports_collapsed").and_then(J::as_bool).unwrap_or(false),
            color: v.get("header_color_index").and_then(J::as_i64),
            raw: v.clone(),
        })
    }

    /// The spec as `GroupSpec.to_dict()` writes it, what this changed in.
    pub fn to_json(&self) -> J {
        let mut out = self.raw.clone();
        let mut offsets = Map::new();
        for (m, (x, y)) in &self.offsets {
            offsets.insert(m.clone(), json!([x, y]));
        }
        let fields = json!({
            "uuid": self.uid,
            "title": self.title,
            "members": self.members,
            "offsets": offsets,
            "pos": [self.pos.0, self.pos.1],
            "size": [self.size.0, self.size.1],
            "layout": self.layout.to_json(),
            "ports": self.ports.iter().map(PortEntry::to_json).collect::<Vec<_>>(),
            "captions": self.captions,
            "minimized": self.minimized,
            "header_color_index": self.color,
        });
        if let (Some(o), Some(f)) = (out.as_object_mut(), fields.as_object()) {
            for (k, v) in f {
                o.insert(k.clone(), v.clone());
            }
        } else {
            out = fields;
        }
        // V6 writes the flag only when it is set.
        if let Some(o) = out.as_object_mut() {
            if self.ports_collapsed {
                o.insert("ports_collapsed".into(), J::Bool(true));
            } else {
                o.remove("ports_collapsed");
            }
        }
        out
    }

    /// A copy of the group as group *uid* over the members *to* names in
    /// place of these (a paste, a duplicate).
    pub fn renamed(&self, uid: &str, to: &dyn Fn(&str) -> String) -> GroupSpec {
        let mut out = self.clone();
        out.uid = uid.to_string();
        out.members = self.members.iter().map(|m| to(m)).collect();
        out.offsets = self.offsets.iter().map(|(m, o)| (to(m), *o)).collect();
        out.layout = self.layout.renamed(to);
        for e in &mut out.ports {
            e.member = to(&e.member);
        }
        out
    }

    /// The group with only the members in *keep*: their ports, offsets and
    /// panes (weave-control's `updated_group_spec`). `None` when fewer than
    /// two are left. Its size is fitted again to the panes left.
    pub fn keeping(&self, keep: &[String]) -> Option<GroupSpec> {
        let kept: Vec<String> = self.members.iter().filter(|m| keep.contains(m)).cloned().collect();
        if kept.len() < 2 {
            return None;
        }
        let mut out = self.clone();
        out.layout = self.layout.pruned(&kept)?;
        out.ports.retain(|e| kept.contains(&e.member));
        out.offsets.retain(|(m, _)| kept.contains(m));
        if kept.len() < self.members.len() {
            out.size = (0.0, 0.0);
        }
        out.members = kept;
        Some(out)
    }

    pub fn offset(&self, member: &str) -> Option<(f64, f64)> {
        self.offsets.iter().find(|(m, _)| m == member).map(|(_, o)| *o)
    }

    /// The visible exposed ports of a side, in their order.
    pub fn side(&self, output: bool) -> Vec<&PortEntry> {
        let mut out: Vec<&PortEntry> =
            self.ports.iter().filter(|e| e.is_output == output && e.visible).collect();
        out.sort_by_key(|e| e.order);
        out
    }

    /// The entry standing for member port (*member*, *port*, *output*).
    pub fn entry(&self, member: &str, port: &str, output: bool) -> Option<&PortEntry> {
        self.ports.iter().find(|e| e.member == member && e.port == port && e.is_output == output)
    }
}

/// Room between two panes, world units (the splitter's handle).
pub const GUTTER: f64 = 6.0;

/// A splitter handle between two panes: the split's *path*, the pane
/// before it (*index*), the axis the split stands on now (`horizontal`:
/// panes side by side, a handle dragged left and right), whether that is
/// not its own (`restacked`), and where it is. `lens` and `least` are each
/// pane's length along that axis and the least it takes, what a drag of
/// the handle shares between its two panes.
#[derive(Clone, Debug, PartialEq)]
pub struct Gutter {
    pub path: Vec<usize>,
    pub index: usize,
    pub horizontal: bool,
    pub restacked: bool,
    pub rect: crate::geometry::Rect,
    pub lens: Vec<f64>,
    pub least: Vec<f64>,
}

impl Gutter {
    /// The split's sizes once the handle is dragged *by* world units: the
    /// two panes beside it share what they had, each kept at its least
    /// (Lace's splitter drag), the others as they are. Sizes are the
    /// panes' lengths, as Qt's `QSplitter.sizes()` are.
    pub fn dragged(&self, by: f64) -> Vec<i64> {
        let i = self.index;
        let mut lens = self.lens.clone();
        let pair = lens[i] + lens[i + 1];
        let (lo, hi) = (self.least[i], pair - self.least[i + 1]);
        if lo <= hi {
            lens[i] = (lens[i] + by).clamp(lo, hi);
            lens[i + 1] = pair - lens[i];
        }
        lens.iter().map(|l| (l.round() as i64).max(1)).collect()
    }
}

/// How far below what a way needs a split may be and still stand so,
/// world units (rounding in sizes saved as whole numbers).
const FIT_SLACK: f64 = 0.5;

/// The narrowest *split* goes: every split stacked, each pane at its
/// least width (a restacking splitter's floor).
pub fn least_width(split: &Split, leaf: &dyn Fn(&str) -> (f64, f64)) -> f64 {
    match split {
        Split::Leaf(m) => leaf(m).0,
        Split::Split { children, .. } => children.iter().map(|c| least_width(c, leaf)).fold(0.0, f64::max),
    }
}

/// Which way a split stands where it is laid out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fit {
    /// Its own way where that fits the width, else the other.
    Preferred,
    /// Whichever way takes the least height at the width.
    Least,
}

/// The height *split*'s children take at width *w* standing side by side
/// (`horizontal`) or stacked, or `None` when they do not fit across *w*
/// that way.
fn height_standing(
    children: &[Split],
    sizes: &[i64],
    horizontal: bool,
    w: f64,
    leaf: &dyn Fn(&str) -> (f64, f64),
    fit: Fit,
) -> Option<f64> {
    let widths: Vec<f64> = children.iter().map(|c| least_width(c, leaf)).collect();
    let gaps = GUTTER * children.len().saturating_sub(1) as f64;
    if horizontal {
        if w + FIT_SLACK < widths.iter().sum::<f64>() + gaps {
            return None;
        }
        let lens = share(w - gaps, &widths, sizes);
        Some(children.iter().zip(&lens).map(|(c, cw)| height(c, *cw, leaf, fit)).fold(0.0, f64::max))
    } else {
        if w + FIT_SLACK < widths.iter().fold(0.0, |a: f64, b| a.max(*b)) {
            return None;
        }
        Some(children.iter().map(|c| height(c, w, leaf, fit)).sum::<f64>() + gaps)
    }
}

/// The height *split* takes at width *w* (at least its [`least_width`]),
/// each split standing as *fit* says.
pub fn height(split: &Split, w: f64, leaf: &dyn Fn(&str) -> (f64, f64), fit: Fit) -> f64 {
    match split {
        Split::Leaf(m) => leaf(m).1,
        Split::Split { horizontal, sizes, children } => {
            let own = height_standing(children, sizes, *horizontal, w, leaf, fit);
            let other = height_standing(children, sizes, !*horizontal, w, leaf, fit);
            match (fit, own, other) {
                (Fit::Least, Some(a), Some(b)) => a.min(b),
                (_, Some(a), _) => a,
                (_, None, Some(b)) => b,
                (_, None, None) => 0.0,
            }
        }
    }
}

/// The least (w, h) a split tree takes, a leaf's from *leaf*.
pub fn natural(split: &Split, leaf: &dyn Fn(&str) -> (f64, f64)) -> (f64, f64) {
    match split {
        Split::Leaf(m) => leaf(m),
        Split::Split { horizontal, children, .. } => {
            let parts: Vec<(f64, f64)> = children.iter().map(|c| natural(c, leaf)).collect();
            let gaps = GUTTER * (parts.len().saturating_sub(1)) as f64;
            if *horizontal {
                (parts.iter().map(|p| p.0).sum::<f64>() + gaps, parts.iter().map(|p| p.1).fold(0.0, f64::max))
            } else {
                (parts.iter().map(|p| p.0).fold(0.0, f64::max), parts.iter().map(|p| p.1).sum::<f64>() + gaps)
            }
        }
    }
}

/// *length* shared among parts of least *least* in the ratio of *sizes*:
/// what a part's share leaves under its least it gets, the rest share
/// what is left (Qt's splitter, its panes kept at their minimum).
fn share(length: f64, least: &[f64], sizes: &[i64]) -> Vec<f64> {
    let n = least.len();
    if least.iter().sum::<f64>() >= length {
        return least.to_vec();
    }
    let mut fixed = vec![false; n];
    loop {
        let left = length - (0..n).filter(|&i| fixed[i]).map(|i| least[i]).sum::<f64>();
        let weight: f64 = (0..n).filter(|&i| !fixed[i]).map(|i| sizes[i].max(1) as f64).sum();
        let out: Vec<f64> = (0..n)
            .map(|i| if fixed[i] { least[i] } else { left * sizes[i].max(1) as f64 / weight.max(1.0) })
            .collect();
        let under: Vec<usize> = (0..n).filter(|&i| !fixed[i] && out[i] < least[i]).collect();
        if under.is_empty() {
            return out;
        }
        for i in under {
            fixed[i] = true;
        }
    }
}

/// Room, world units, a restacked split needs beyond what its own way
/// takes before it turns back, so a resize across the line does not flip
/// it on every step (Weave's `RESTACK_HYSTERESIS`, Lace's
/// `restack_hysteresis`).
pub const RESTACK_HYSTERESIS: f64 = 30.0;

/// The way a split of *children* stands in a *w* × *h* rect: its own
/// (`own`, true for side by side) where that fits, else the other where
/// that does (Weave's restacking splitter: cramped side by side, the
/// panes stack; too short stacked but wide enough, they stand side by
/// side), else its own if it fits across, else stacked. One standing
/// restacked (`held`) takes its own way back only with
/// [`RESTACK_HYSTERESIS`] to spare along its own axis.
fn standing(
    children: &[Split],
    sizes: &[i64],
    own: bool,
    held: bool,
    w: f64,
    h: f64,
    leaf: &dyn Fn(&str) -> (f64, f64),
) -> bool {
    let fits_in = |way: bool, w: f64, h: f64| {
        height_standing(children, sizes, way, w, leaf, Fit::Least).is_some_and(|need| need <= h + FIT_SLACK)
    };
    let fits = |way: bool| fits_in(way, w, h);
    let spare = if held { RESTACK_HYSTERESIS } else { 0.0 };
    let own_fits = if own { fits_in(own, w - spare, h) } else { fits_in(own, w, h - spare) };
    if own_fits {
        own
    } else if fits(!own) {
        !own
    } else if height_standing(children, sizes, own, w, leaf, Fit::Least).is_some() {
        own
    } else {
        false
    }
}

/// *split* placed in *rect*: each member's pane, and the handles between.
/// Each split stands its own way or restacked, as the room it gets allows
/// ([`standing`]).
#[allow(clippy::too_many_arguments)]
pub fn place(
    split: &Split,
    rect: crate::geometry::Rect,
    leaf: &dyn Fn(&str) -> (f64, f64),
    held: &dyn Fn(&[usize]) -> bool,
    path: &mut Vec<usize>,
    panes: &mut Vec<(String, crate::geometry::Rect)>,
    gutters: &mut Vec<Gutter>,
) {
    use crate::geometry::Rect;
    match split {
        Split::Leaf(m) => panes.push((m.clone(), rect)),
        Split::Split { horizontal: own, sizes, children } => {
            let horizontal = standing(children, sizes, *own, held(path), rect.w, rect.h, leaf);
            let least: Vec<f64> = children
                .iter()
                .map(|c| if horizontal { least_width(c, leaf) } else { height(c, rect.w, leaf, Fit::Least) })
                .collect();
            let gaps = GUTTER * (children.len().saturating_sub(1)) as f64;
            let length = if horizontal { rect.w } else { rect.h } - gaps;
            let lens = share(length, &least, sizes);
            let mut at = if horizontal { rect.x } else { rect.y };
            for (i, (c, len)) in children.iter().zip(&lens).enumerate() {
                let r = if horizontal {
                    Rect::new(at, rect.y, *len, rect.h)
                } else {
                    Rect::new(rect.x, at, rect.w, *len)
                };
                path.push(i);
                place(c, r, leaf, held, path, panes, gutters);
                path.pop();
                at += len;
                if i + 1 < children.len() {
                    let g = if horizontal {
                        Rect::new(at, rect.y, GUTTER, rect.h)
                    } else {
                        Rect::new(rect.x, at, rect.w, GUTTER)
                    };
                    gutters.push(Gutter {
                        path: path.clone(),
                        index: i,
                        horizontal,
                        restacked: horizontal != *own,
                        rect: g,
                        lens: lens.clone(),
                        least: least.clone(),
                    });
                    at += GUTTER;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panes_share_the_body_in_their_ratio_but_keep_their_least() {
        use crate::geometry::Rect;
        let split = Split::Split {
            horizontal: true,
            sizes: vec![1, 3],
            children: vec![Split::Leaf("a".into()), Split::Leaf("b".into())],
        };
        let leaf = |m: &str| if m == "a" { (150.0, 40.0) } else { (50.0, 60.0) };
        assert_eq!(natural(&split, &leaf), (206.0, 60.0));
        let (mut panes, mut gutters) = (Vec::new(), Vec::new());
        place(
            &split,
            Rect::new(0.0, 0.0, 406.0, 80.0),
            &leaf,
            &|_: &[usize]| false,
            &mut Vec::new(),
            &mut panes,
            &mut gutters,
        );
        // 400 in 1:3 would give a 100, under its 150: it keeps 150.
        assert_eq!(panes[0], ("a".into(), Rect::new(0.0, 0.0, 150.0, 80.0)));
        assert_eq!(panes[1], ("b".into(), Rect::new(156.0, 0.0, 250.0, 80.0)));
        assert_eq!(gutters.len(), 1);
        assert_eq!(gutters[0].rect, Rect::new(150.0, 0.0, GUTTER, 80.0));
        let back = Split::from_json(&split.to_json()).unwrap();
        assert_eq!(back, split);
    }

    #[test]
    fn cramped_splits_restack_and_handles_share_their_two_panes() {
        use crate::geometry::Rect;
        let pair = |horizontal| Split::Split {
            horizontal,
            sizes: vec![1, 1],
            children: vec![Split::Leaf("a".into()), Split::Leaf("b".into())],
        };
        let leaf = |_: &str| (100.0, 50.0);
        let lay = |s: &Split, w, h| {
            let (mut panes, mut gutters) = (Vec::new(), Vec::new());
            place(
                s,
                Rect::new(0.0, 0.0, w, h),
                &leaf,
                &|_: &[usize]| false,
                &mut Vec::new(),
                &mut panes,
                &mut gutters,
            );
            (panes, gutters)
        };
        // Side by side it needs 206 across; narrower, it can only stack.
        let side = pair(true);
        assert_eq!(least_width(&side, &leaf), 100.0);
        assert_eq!(height(&side, 206.0, &leaf, Fit::Least), 50.0);
        assert_eq!(height(&side, 150.0, &leaf, Fit::Least), 106.0);
        let (panes, gutters) = lay(&side, 300.0, 50.0);
        assert!(!gutters[0].restacked && gutters[0].horizontal);
        assert_eq!(panes[1].1, Rect::new(153.0, 0.0, 147.0, 50.0));
        let (panes, gutters) = lay(&side, 150.0, 106.0);
        assert!(gutters[0].restacked && !gutters[0].horizontal, "cramped: stacked");
        assert_eq!(panes[1].1, Rect::new(0.0, 56.0, 150.0, 50.0));
        // Stacked but too short, and wide enough: side by side.
        let stacked = pair(false);
        let (_, gutters) = lay(&stacked, 300.0, 60.0);
        assert!(gutters[0].restacked && gutters[0].horizontal);
        let (_, gutters) = lay(&stacked, 300.0, 120.0);
        assert!(!gutters[0].restacked, "room: its own way");
        // A drag shares the two panes' room, each kept at its least.
        let (_, gutters) = lay(&side, 306.0, 50.0);
        assert_eq!(gutters[0].dragged(30.0), vec![180, 120]);
        assert_eq!(gutters[0].dragged(-500.0), vec![100, 200]);
        // Restacked, it turns back only with RESTACK_HYSTERESIS to spare.
        let held = |s: &Split, w, h| {
            let (mut panes, mut gutters) = (Vec::new(), Vec::new());
            place(
                s,
                Rect::new(0.0, 0.0, w, h),
                &leaf,
                &|_: &[usize]| true,
                &mut Vec::new(),
                &mut panes,
                &mut gutters,
            );
            gutters[0].restacked
        };
        assert!(held(&side, 206.0 + RESTACK_HYSTERESIS - 1.0, 106.0), "just past the line: still stacked");
        assert!(!held(&side, 206.0 + RESTACK_HYSTERESIS, 106.0), "room to spare: back side by side");
        assert!(held(&stacked, 300.0, 106.0 + RESTACK_HYSTERESIS - 1.0));
        assert!(!held(&stacked, 300.0, 106.0 + RESTACK_HYSTERESIS));
    }

    #[test]
    fn python_rounds_half_to_even() {
        assert_eq!(
            [py_round(0.5), py_round(1.5), py_round(2.5), py_round(-0.5), py_round(2.6)],
            [0, 2, 2, 0, 3]
        );
    }

    #[test]
    fn titles_cut_at_whole_names() {
        let names: Vec<String> = ["Alpha", "Beta", "Gamma"].iter().map(|s| s.to_string()).collect();
        assert_eq!(group_title(&names, 64), "Group: Alpha + Beta + Gamma");
        assert_eq!(group_title(&names, 24), "Group: Alpha + Beta + …");
        assert_eq!(group_title(&[], 64), "Group");
    }
}

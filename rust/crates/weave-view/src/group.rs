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
        "captions": true,
        "header_color_index": header_color_index,
        "minimized": false,
        "icon": null,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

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

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Dock panels and session layouts, as the Qt canvas keeps them
//! (`weave.canvas.commands.panels` and `.layouts`), without the dock.
//!
//! * An **inspector** shows the selected node's form, or the node it is
//!   pinned to; there can be any number ("Inspector", "Inspector (2)", ...,
//!   the lowest free number).
//! * A **mirror** is one node's form in a panel of its own, one per node;
//!   mirroring the node again shows the one it has.
//! * Panels can be hidden (kept, off screen) and shown again, or closed.
//!   A node that goes takes its mirror with it and unpins inspectors.
//! * A **layout** is a named snapshot of the panels and of the dock's
//!   arrangement (`dock`, opaque here: the shell's own dock state). There
//!   are at most [`MAX_LAYOUTS`], one per Ctrl+1...9. Applying one closes
//!   every panel and opens its panels, where they were; it becomes the
//!   active layout, which "Replace" saves over.
//!
//! The JSON form ([`Panels::layouts_json`]) is the Qt file's `"panels"`
//! section's layout keys: `{"layouts": [{"name", "panels"}], "active_layout"}`,
//! with `panels` this module's own (`dynamic`, `static`, `layout`).

use serde_json::{json, Value as J};

/// The most layouts there are; one per Ctrl+1...9.
pub const MAX_LAYOUTS: usize = 9;

/// The title of a new inspector, before its number.
pub const INSPECTOR: &str = "Inspector";

/// What a panel shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelKind {
    /// The selected node, or `pinned`'s.
    Inspector { pinned: Option<String> },
    /// One node, always.
    Mirror { uid: String },
}

/// One dock panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Panel {
    /// Stable for the panel's life: `inspector:N` or `mirror:UID` (the Qt
    /// dock's objectName), what a layout's dock state names it by.
    pub key: String,
    pub title: String,
    pub kind: PanelKind,
    /// Kept, but off screen.
    pub hidden: bool,
    /// The dock section a compiled app (`--target app`) lays this panel out
    /// in (M7.2's layout hint): panels of one section share a pane, sections
    /// sit side by side. `None` is the one default section, and is what
    /// every panel the editor opens has; the JSON leaves the key out then,
    /// so an editor's panels round-trip byte for byte.
    pub section: Option<String>,
    /// Where the panel sits among its section's panels, lowest first;
    /// `None` keeps the order the panels are in.
    pub order: Option<i32>,
}

impl Panel {
    /// The node it shows with *selection* selected, if one.
    pub fn shows<'a>(&'a self, selection: &'a [String]) -> Option<&'a str> {
        match &self.kind {
            PanelKind::Mirror { uid } => Some(uid),
            PanelKind::Inspector { pinned: Some(uid) } => Some(uid),
            PanelKind::Inspector { pinned: None } => match selection {
                [one] => Some(one),
                _ => None,
            },
        }
    }

    fn to_json(&self) -> J {
        let mut e = match &self.kind {
            PanelKind::Inspector { pinned } => {
                let mut e = json!({"title": self.title, "name": self.key, "hidden": self.hidden, "pinned": pinned.is_some()});
                if let Some(uid) = pinned {
                    e["pinned_node_uuid"] = json!(uid);
                }
                e
            }
            PanelKind::Mirror { uid } => {
                json!({"node_uuid": uid, "title": self.title, "hidden": self.hidden})
            }
        };
        // The compiled app's layout hints, only when a panel has them: an
        // editor's panels write exactly the keys they always did.
        if let Some(section) = &self.section {
            e["section"] = json!(section);
        }
        if let Some(order) = self.order {
            e["order"] = json!(order);
        }
        e
    }
}

/// A saved layout: its name, its panels, and the dock arrangement.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub name: String,
    pub panels: Vec<Panel>,
    /// This app's dock arrangement ([`DOCK_KEY`]).
    pub dock: J,
    /// The Qt app's Lace dock layout (`"layout"`), as the file brought it:
    /// written back untouched until the layout is saved over here.
    pub qt_dock: J,
}

impl Layout {
    fn to_json(&self) -> J {
        json!({"name": self.name, "panels": panel_state(&self.panels, &self.dock, &self.qt_dock)})
    }

    fn from_json(v: &J) -> Option<Layout> {
        let name = v["name"].as_str().map(str::trim).filter(|n| !n.is_empty())?.to_string();
        let (panels, dock, qt_dock) = read_panel_state(&v["panels"])?;
        Some(Layout { name, panels, dock, qt_dock })
    }
}

/// The key of this app's dock arrangement in a panel state. The Qt app's
/// Lace dock keeps its own under `"layout"`, a shape this one cannot read
/// (nor it this one's); each app writes its own key and leaves the other's
/// alone.
pub const DOCK_KEY: &str = "gpui_layout";

/// A panel state as the Qt file has it: `dynamic` (inspectors), `static`
/// (mirrors), and the docks' arrangements.
fn panel_state(panels: &[Panel], dock: &J, qt_dock: &J) -> J {
    let (dynamic, stat): (Vec<&Panel>, Vec<&Panel>) =
        panels.iter().partition(|p| matches!(p.kind, PanelKind::Inspector { .. }));
    let mut state = json!({
        "dynamic": dynamic.iter().map(|p| p.to_json()).collect::<Vec<_>>(),
        "static": stat.iter().map(|p| p.to_json()).collect::<Vec<_>>(),
    });
    if !dock.is_null() {
        state[DOCK_KEY] = dock.clone();
    }
    if !qt_dock.is_null() {
        state["layout"] = qt_dock.clone();
    }
    state
}

/// The compiled app's layout hints in one panel's JSON, where it has them.
fn layout_hints(e: &J) -> (Option<String>, Option<i32>) {
    let section = e["section"].as_str().map(String::from);
    let order = e["order"].as_i64().and_then(|n| i32::try_from(n).ok());
    (section, order)
}

/// A panel state's panels, this app's arrangement and the Qt app's.
fn read_panel_state(v: &J) -> Option<(Vec<Panel>, J, J)> {
    {
        let state = v.as_object()?;
        let mut panels = Vec::new();
        for e in state.get("dynamic").and_then(J::as_array).into_iter().flatten() {
            let title = e["title"].as_str().unwrap_or(INSPECTOR).to_string();
            let key = e["name"].as_str().map(String::from).unwrap_or_else(|| format!("inspector:{title}"));
            let pinned = e["pinned_node_uuid"]
                .as_str()
                .filter(|_| e["pinned"].as_bool() != Some(false))
                .map(String::from);
            let (section, order) = layout_hints(e);
            panels.push(Panel {
                key,
                title,
                kind: PanelKind::Inspector { pinned },
                hidden: e["hidden"].as_bool().unwrap_or(false),
                section,
                order,
            });
        }
        for e in state.get("static").and_then(J::as_array).into_iter().flatten() {
            let Some(uid) = e["node_uuid"].as_str() else { continue };
            let (section, order) = layout_hints(e);
            panels.push(Panel {
                key: mirror_key(uid),
                title: e["title"].as_str().unwrap_or(uid).to_string(),
                kind: PanelKind::Mirror { uid: uid.to_string() },
                hidden: e["hidden"].as_bool().unwrap_or(false),
                section,
                order,
            });
        }
        let get = |k: &str| state.get(k).cloned().unwrap_or(J::Null);
        Some((panels, get(DOCK_KEY), get("layout")))
    }
}

/// The key of node *uid*'s mirror.
pub fn mirror_key(uid: &str) -> String {
    format!("mirror:{uid}")
}

/// The open panels and the saved layouts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Panels {
    pub panels: Vec<Panel>,
    pub layouts: Vec<Layout>,
    /// The layout last applied, added or replaced.
    pub active: Option<String>,
}

impl Panels {
    /// Panels with one inspector, as a window opens.
    pub fn with_inspector() -> Panels {
        let mut p = Panels::default();
        p.add_inspector();
        p
    }

    pub fn get(&self, key: &str) -> Option<&Panel> {
        self.panels.iter().find(|p| p.key == key)
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut Panel> {
        self.panels.iter_mut().find(|p| p.key == key)
    }

    /// *base*, numbered as Qt numbers dock titles: the first free of
    /// `base`, `base (2)`, `base (3)`, ...
    pub fn next_title(&self, base: &str) -> String {
        let taken = |t: &str| self.panels.iter().any(|p| p.title == t);
        if !taken(base) {
            return base.to_string();
        }
        (2..).map(|n| format!("{base} ({n})")).find(|t| !taken(t)).expect("a free number")
    }

    /// A new inspector, following the selection; its key.
    pub fn add_inspector(&mut self) -> String {
        let title = self.next_title(INSPECTOR);
        let mut key = format!("inspector:{title}");
        while self.get(&key).is_some() {
            key.push('+');
        }
        self.panels.push(Panel {
            key: key.clone(),
            title,
            kind: PanelKind::Inspector { pinned: None },
            hidden: false,
            section: None,
            order: None,
        });
        key
    }

    /// Node *uid*'s mirror, titled after *title*: shown if it has one
    /// (`false`), else a new one (`true`). Its key either way.
    pub fn mirror(&mut self, uid: &str, title: &str) -> (String, bool) {
        let key = mirror_key(uid);
        if let Some(p) = self.get_mut(&key) {
            p.hidden = false;
            return (key, false);
        }
        let title = self.next_title(title);
        self.panels.push(Panel {
            key: key.clone(),
            title,
            kind: PanelKind::Mirror { uid: uid.to_string() },
            hidden: false,
            section: None,
            order: None,
        });
        (key, true)
    }

    pub fn has_mirror(&self, uid: &str) -> bool {
        self.get(&mirror_key(uid)).is_some()
    }

    /// Close panel *key*; whether there was one.
    pub fn close(&mut self, key: &str) -> bool {
        let n = self.panels.len();
        self.panels.retain(|p| p.key != key);
        self.panels.len() != n
    }

    pub fn set_hidden(&mut self, key: &str, hidden: bool) {
        if let Some(p) = self.get_mut(key) {
            p.hidden = hidden;
        }
    }

    pub fn show_all(&mut self) {
        self.panels.iter_mut().for_each(|p| p.hidden = false);
    }

    pub fn hide_all(&mut self) {
        self.panels.iter_mut().for_each(|p| p.hidden = true);
    }

    pub fn close_all(&mut self) {
        self.panels.clear();
    }

    /// Pin inspector *key* to *uid*, or let it follow the selection again.
    pub fn pin(&mut self, key: &str, uid: Option<String>) {
        if let Some(Panel { kind: PanelKind::Inspector { pinned }, .. }) = self.get_mut(key) {
            *pinned = uid;
        }
    }

    /// Let go of the nodes that are gone: their mirrors close, inspectors
    /// pinned to them follow the selection. Whether anything changed.
    pub fn retain_nodes(&mut self, exists: impl Fn(&str) -> bool) -> bool {
        let before = self.panels.clone();
        self.panels.retain(|p| !matches!(&p.kind, PanelKind::Mirror { uid } if !exists(uid)));
        for p in &mut self.panels {
            if let PanelKind::Inspector { pinned } = &mut p.kind {
                if pinned.as_deref().is_some_and(|u| !exists(u)) {
                    *pinned = None;
                }
            }
        }
        self.panels != before
    }

    // ── Layouts ──────────────────────────────────────────────────────────

    /// The layouts' names, in order (Ctrl+1 is the first).
    pub fn layout_names(&self) -> Vec<String> {
        self.layouts.iter().map(|l| l.name.clone()).collect()
    }

    pub fn layout(&self, name: &str) -> Option<&Layout> {
        self.layouts.iter().find(|l| l.name == name)
    }

    pub fn can_add_layout(&self) -> bool {
        self.layouts.len() < MAX_LAYOUTS
    }

    /// Why *name* can't name a new layout (or one renamed from *ignore*).
    pub fn layout_name_problem(&self, name: &str, ignore: Option<&str>) -> Option<String> {
        let name = name.trim();
        if name.is_empty() {
            return Some("A layout needs a name.".into());
        }
        if Some(name) != ignore && self.layout(name).is_some() {
            return Some(format!("There is already a layout named “{name}”."));
        }
        None
    }

    /// `stem N`, the first N from the layout count up that is free.
    pub fn unused_layout_name(&self, stem: &str) -> String {
        let n = self.layouts.len() + 1;
        (n..).map(|n| format!("{stem} {n}")).find(|t| self.layout(t).is_none()).expect("a free name")
    }

    /// Save the panels, arranged as *dock*, as layout *name*; it becomes
    /// active. `false` when nine are kept or the name is taken.
    pub fn add_layout(&mut self, name: &str, dock: J) -> bool {
        let name = name.trim();
        if !self.can_add_layout() || self.layout_name_problem(name, None).is_some() {
            return false;
        }
        self.layouts.push(Layout {
            name: name.to_string(),
            panels: self.panels.clone(),
            dock,
            qt_dock: J::Null,
        });
        self.active = Some(name.to_string());
        true
    }

    /// Save the panels over layout *name*; it becomes active.
    pub fn replace_layout(&mut self, name: &str, dock: J) -> bool {
        let panels = self.panels.clone();
        let Some(l) = self.layouts.iter_mut().find(|l| l.name == name) else { return false };
        l.panels = panels;
        l.dock = dock;
        // The Qt app's arrangement was of the old panels.
        l.qt_dock = J::Null;
        self.active = Some(name.to_string());
        true
    }

    /// Close every panel and open layout *name*'s, but those whose node
    /// *exists* says is gone (a pinned inspector unpins); the layout to
    /// arrange the dock by.
    pub fn apply_layout(&mut self, name: &str, exists: impl Fn(&str) -> bool) -> Option<Layout> {
        let layout = self.layout(name)?.clone();
        self.panels = layout.panels.clone();
        self.retain_nodes(exists);
        self.active = Some(name.to_string());
        Some(layout)
    }

    /// The layout at *index* (Ctrl+1 is 0).
    pub fn layout_at(&self, index: usize) -> Option<&str> {
        self.layouts.get(index).map(|l| l.name.as_str())
    }

    /// The manage dialog's result: the new list in order, each
    /// `(name, source, is_copy)`, *source* the index of the layout whose
    /// panels it keeps. Bad names and repeats are dropped; the active
    /// layout follows its original (not a copy), renamed or moved.
    pub fn edit_layouts(&mut self, entries: &[(String, usize, bool)]) {
        let old = std::mem::take(&mut self.layouts);
        let active_index = old.iter().position(|l| Some(&l.name) == self.active.as_ref());
        let mut active = None;
        for (name, source, is_copy) in entries.iter().take(MAX_LAYOUTS) {
            let name = name.trim();
            let Some(from) = old.get(*source) else { continue };
            if name.is_empty() || self.layout(name).is_some() {
                continue;
            }
            self.layouts.push(Layout { name: name.to_string(), ..from.clone() });
            if Some(*source) == active_index && !is_copy {
                active = Some(name.to_string());
            }
        }
        self.active = active;
    }

    /// The layouts as the Qt file's `"panels"` section keeps them; empty
    /// without layouts.
    pub fn layouts_json(&self) -> J {
        if self.layouts.is_empty() {
            return json!({});
        }
        json!({
            "layouts": self.layouts.iter().map(Layout::to_json).collect::<Vec<_>>(),
            "active_layout": self.active,
        })
    }

    /// Read layouts from *v* (as [`Self::layouts_json`] writes them),
    /// keeping the well-formed: unique non-empty names, at most nine.
    pub fn read_layouts(&mut self, v: &J) {
        self.layouts.clear();
        for l in v["layouts"].as_array().into_iter().flatten().filter_map(Layout::from_json) {
            if self.layout(&l.name).is_none() && self.layouts.len() < MAX_LAYOUTS {
                self.layouts.push(l);
            }
        }
        self.active = v["active_layout"].as_str().filter(|n| self.layout(n).is_some()).map(String::from);
    }

    /// The graph file's `"panels"` section, the Qt app's shape: the panels
    /// open now (the dock arranged as *dock*), the layouts and the active
    /// one.
    pub fn document_json(&self, dock: J) -> J {
        let mut v = panel_state(&self.panels, &dock, &J::Null);
        if let (Some(v), J::Object(layouts)) = (v.as_object_mut(), self.layouts_json()) {
            v.extend(layouts);
        }
        v
    }

    /// Take a graph file's `"panels"` section (`null` for a file without
    /// one), as the Qt app does: its layouts replace these, and the active
    /// layout's panels, else the panels it saved, replace the open ones,
    /// but those whose node *exists* says is gone. The dock arrangement to
    /// lay them out by; `None` leaves the open panels as they are (a file
    /// without panels).
    pub fn read_document(&mut self, v: &J, exists: impl Fn(&str) -> bool) -> Option<J> {
        self.read_layouts(v);
        if let Some(name) = self.active.clone() {
            return self.apply_layout(&name, exists).map(|l| l.dock);
        }
        let (panels, dock, _) = read_panel_state(v)?;
        self.panels = panels;
        self.retain_nodes(exists);
        Some(dock)
    }
}

/// The Manage Layouts dialog's list as it is edited: what
/// [`Panels::edit_layouts`] takes once it is accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutDraft {
    /// `(name, source, is_copy)`.
    pub entries: Vec<(String, usize, bool)>,
}

impl LayoutDraft {
    pub fn of(panels: &Panels) -> LayoutDraft {
        LayoutDraft {
            entries: panels.layouts.iter().enumerate().map(|(i, l)| (l.name.clone(), i, false)).collect(),
        }
    }

    pub fn rename(&mut self, i: usize, name: &str) {
        if let Some(e) = self.entries.get_mut(i) {
            e.0 = name.to_string();
        }
    }

    /// Move entry *i* one up (`-1`) or down (`1`).
    pub fn shift(&mut self, i: usize, by: isize) {
        let j = i as isize + by;
        if i < self.entries.len() && j >= 0 && (j as usize) < self.entries.len() {
            self.entries.swap(i, j as usize);
        }
    }

    /// A copy of entry *i* after it, named "NAME copy" (numbered when that
    /// is taken); none past nine.
    pub fn duplicate(&mut self, i: usize) {
        let Some((name, source, _)) = self.entries.get(i).cloned() else { return };
        if self.entries.len() >= MAX_LAYOUTS {
            return;
        }
        let taken = |n: &str| self.entries.iter().any(|e| e.0 == n);
        let base = format!("{name} copy");
        let copy = if taken(&base) {
            (2..).map(|n| format!("{base} {n}")).find(|n| !taken(n)).unwrap()
        } else {
            base
        };
        self.entries.insert(i + 1, (copy, source, true));
    }

    pub fn remove(&mut self, i: usize) {
        if i < self.entries.len() {
            self.entries.remove(i);
        }
    }

    /// Why the list can't be kept as it is: an empty or repeated name.
    pub fn problem(&self) -> Option<String> {
        for (i, (name, _, _)) in self.entries.iter().enumerate() {
            let name = name.trim();
            if name.is_empty() {
                return Some("A layout needs a name.".into());
            }
            if self.entries[..i].iter().any(|e| e.0.trim() == name) {
                return Some(format!("There is already a layout named “{name}”."));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspectors_take_the_lowest_free_number() {
        let mut p = Panels::with_inspector();
        let b = p.add_inspector();
        p.add_inspector();
        assert_eq!(
            p.panels.iter().map(|p| p.title.as_str()).collect::<Vec<_>>(),
            ["Inspector", "Inspector (2)", "Inspector (3)"]
        );
        p.close(&b);
        p.add_inspector();
        assert_eq!(p.panels.last().unwrap().title, "Inspector (2)");
    }

    #[test]
    fn a_node_has_one_mirror_and_takes_it_when_it_goes() {
        let mut p = Panels::with_inspector();
        let (k, new) = p.mirror("n1", "Float");
        assert!(new);
        p.set_hidden(&k, true);
        assert_eq!(p.mirror("n1", "Float"), (k.clone(), false));
        assert!(!p.get(&k).unwrap().hidden, "mirroring again shows it");
        p.mirror("n2", "Float");
        assert_eq!(p.get(&mirror_key("n2")).unwrap().title, "Float (2)");
        let i = p.panels[0].key.clone();
        p.pin(&i, Some("n2".into()));
        assert_eq!(p.panels[0].shows(&[]), Some("n2"));
        assert!(p.retain_nodes(|u| u == "n1"));
        assert!(!p.has_mirror("n2"));
        assert_eq!(p.panels[0].kind, PanelKind::Inspector { pinned: None });
        assert_eq!(p.panels[0].shows(&["n1".into()]), Some("n1"));
        assert_eq!(p.panels[0].shows(&["a".into(), "b".into()]), None);
    }

    #[test]
    fn layouts_save_apply_and_round_trip() {
        let mut p = Panels::with_inspector();
        p.mirror("n1", "Float");
        assert!(p.add_layout("Edit", json!({"dock": 1})));
        assert!(!p.add_layout("Edit", J::Null), "names are unique");
        assert_eq!(p.active.as_deref(), Some("Edit"));
        p.close_all();
        p.add_inspector();
        assert!(p.add_layout(&p.unused_layout_name("Layout"), J::Null));
        assert_eq!(p.layout_names(), ["Edit", "Layout 2"]);

        let l = p.apply_layout("Edit", |u| u != "n1").unwrap();
        assert_eq!(l.dock, json!({"dock": 1}));
        assert_eq!(p.panels.len(), 1, "the gone node's mirror is skipped");
        assert_eq!(p.active.as_deref(), Some("Edit"));

        let mut q = Panels::default();
        q.read_layouts(&p.layouts_json());
        assert_eq!(q.layouts, p.layouts);
        assert_eq!(q.active, p.active);
        while p.can_add_layout() {
            let n = p.unused_layout_name("L");
            p.add_layout(&n, J::Null);
        }
        assert_eq!(p.layouts.len(), MAX_LAYOUTS);
    }

    #[test]
    fn a_documents_panels_round_trip_and_keep_the_qt_apps_dock_layout() {
        let mut p = Panels::with_inspector();
        p.mirror("n1", "Float");
        p.add_layout("Edit", json!({"gpui": 1}));
        p.close_all();
        p.active = None;
        let doc = p.document_json(json!({"now": 1}));
        assert_eq!(doc[DOCK_KEY], json!({"now": 1}));
        assert_eq!(doc["static"], json!([]));
        assert_eq!(doc["layouts"][0]["panels"]["static"][0]["node_uuid"], "n1");

        // Without an active layout, the saved panels open.
        let mut q = Panels::with_inspector();
        q.mirror("n2", "Other");
        assert_eq!(q.read_document(&doc, |_| true), Some(json!({"now": 1})));
        assert!(q.panels.is_empty());
        assert_eq!(q.layout_names(), ["Edit"]);

        // With one, its panels; the gone node's mirror stays shut.
        let mut doc = doc;
        doc["active_layout"] = json!("Edit");
        assert_eq!(q.read_document(&doc, |u| u != "n1"), Some(json!({"gpui": 1})));
        assert_eq!(q.panels.len(), 1);

        // A Qt file's Lace layout comes back as it went.
        let qt = json!({"dynamic": [], "static": [], "layouts": [
            {"name": "Qt", "panels": {"dynamic": [], "static": [], "layout": {"lace": true}}}]});
        let mut r = Panels::default();
        assert_eq!(r.read_document(&qt, |_| true), Some(J::Null));
        assert_eq!(r.document_json(J::Null)["layouts"][0]["panels"]["layout"], json!({"lace": true}));
        r.replace_layout("Qt", J::Null);
        assert!(
            r.document_json(J::Null)["layouts"][0]["panels"].get("layout").is_none(),
            "saved over here, it is ours"
        );

        // A file without panels keeps the open ones, and drops the layouts.
        assert_eq!(q.read_document(&J::Null, |_| true), None);
        assert_eq!(q.panels.len(), 1);
        assert!(q.layouts.is_empty());
    }

    #[test]
    fn section_and_order_round_trip_and_stay_out_of_the_json_when_absent() {
        // An editor's panels carry neither: their JSON is the one it always had.
        let mut plain = Panels::with_inspector();
        plain.mirror("n1", "Float");
        assert_eq!(plain.panels[0].section, None);
        assert_eq!(plain.panels[0].order, None);
        let doc = plain.document_json(J::Null);
        assert_eq!(
            doc["dynamic"][0],
            json!({"title": "Inspector", "name": "inspector:Inspector", "hidden": false, "pinned": false})
        );
        assert_eq!(doc["static"][0], json!({"node_uuid": "n1", "title": "Float", "hidden": false}));
        let mut back = Panels::default();
        back.read_document(&doc, |_| true);
        assert_eq!(back.panels, plain.panels, "and read back the same");

        // A compiled app's panels carry the app's layout hints, which the file keeps.
        let mut app = Panels::default();
        app.panels.push(Panel {
            key: mirror_key("n2"),
            title: "Prompt".into(),
            kind: PanelKind::Mirror { uid: "n2".into() },
            hidden: false,
            section: Some("inputs".into()),
            order: Some(2),
        });
        app.panels.push(Panel {
            key: mirror_key("n3"),
            title: "Output".into(),
            kind: PanelKind::Mirror { uid: "n3".into() },
            hidden: false,
            section: Some("outputs".into()),
            order: Some(0),
        });
        let doc = app.document_json(J::Null);
        assert_eq!(doc["static"][0]["section"], json!("inputs"));
        assert_eq!(doc["static"][0]["order"], json!(2));
        assert_eq!(doc["static"][1]["section"], json!("outputs"));
        assert_eq!(doc["static"][1]["order"], json!(0));
        let mut read = Panels::default();
        read.read_document(&doc, |_| true);
        assert_eq!(read.panels, app.panels, "section and order come back");
        // An inspector keeps them too (a layout saved by an app's window).
        let mut with_inspector = Panels::default();
        with_inspector.panels.push(Panel {
            key: "inspector:Inspector".into(),
            title: "Inspector".into(),
            kind: PanelKind::Inspector { pinned: None },
            hidden: false,
            section: Some("side".into()),
            order: Some(7),
        });
        let doc = with_inspector.document_json(J::Null);
        assert_eq!(doc["dynamic"][0]["section"], json!("side"), "the inspector writes its hints");
        let mut read = Panels::default();
        read.read_document(&doc, |_| true);
        assert_eq!(read.panels, with_inspector.panels);
    }

    #[test]
    fn the_manage_draft_renames_moves_copies_and_removes() {
        let mut p = Panels::with_inspector();
        p.add_layout("A", J::Null);
        p.add_layout("B", J::Null);
        p.apply_layout("A", |_| true);
        let mut d = LayoutDraft::of(&p);
        d.duplicate(0);
        d.rename(0, "Alpha");
        d.shift(2, -1);
        assert_eq!(
            d.entries,
            [("Alpha".into(), 0, false), ("B".into(), 1, false), ("A copy".into(), 0, true)]
        );
        d.rename(1, "Alpha");
        assert!(d.problem().is_some());
        d.rename(1, "B");
        d.remove(1);
        p.edit_layouts(&d.entries);
        assert_eq!(p.layout_names(), ["Alpha", "A copy"]);
        assert_eq!(p.active.as_deref(), Some("Alpha"), "the active layout follows its original");
    }
}

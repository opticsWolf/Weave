// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The canvas's commands, by stable id: the one list that menus, a command
//! palette and the keymap all read (gpui-node-graph's typed actions, the
//! idea only). Each finished command is one control-API call, so one undo
//! step; what each does is [`CanvasView`](crate::CanvasView)'s.
//!
//! Keys are in GPUI's keystroke notation (`secondary` is Cmd on macOS and
//! Ctrl elsewhere); a toolkit that reads them maps the notation. They are
//! the Qt canvas's shortcuts where it has one.

/// A canvas command: its id, its label in menus, its default keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub keys: &'static [&'static str],
}

const fn a(id: &'static str, label: &'static str, keys: &'static [&'static str]) -> ActionSpec {
    ActionSpec { id, label, keys }
}

pub const UNDO: &str = "weave.canvas.undo";
pub const REDO: &str = "weave.canvas.redo";
pub const DELETE: &str = "weave.canvas.delete-selection";
pub const DUPLICATE: &str = "weave.canvas.duplicate-selection";
pub const SELECT_ALL: &str = "weave.canvas.select-all";
pub const INVERT_SELECTION: &str = "weave.canvas.invert-selection";
pub const COPY: &str = "weave.canvas.copy";
pub const PASTE: &str = "weave.canvas.paste";
pub const GROUP: &str = "weave.canvas.group-selection";
pub const UNGROUP: &str = "weave.canvas.ungroup-selection";
pub const EVALUATE: &str = "weave.canvas.evaluate";
/// Run the selected nodes once, manual ones too.
pub const RUN: &str = "weave.canvas.run-selection";
pub const FIT: &str = "weave.canvas.fit";
pub const RESET_ZOOM: &str = "weave.canvas.reset-zoom";
pub const ARRANGE: &str = "weave.canvas.arrange";
pub const WIRE_STYLE: &str = "weave.canvas.toggle-wire-style";
pub const CANCEL: &str = "weave.canvas.cancel";
pub const FOCUS: &str = "weave.canvas.focus-selection";
pub const GRID_TYPE: &str = "weave.canvas.cycle-grid";
pub const GRID_SNAP: &str = "weave.canvas.toggle-grid-snap";
pub const ALIGN: &str = "weave.canvas.toggle-align";
/// Apply the Nth session layout (Ctrl+N or Alt+N, N 1...9).
pub const LAYOUT_1: &str = "weave.canvas.layout-1";
pub const LAYOUT_2: &str = "weave.canvas.layout-2";
pub const LAYOUT_3: &str = "weave.canvas.layout-3";
pub const LAYOUT_4: &str = "weave.canvas.layout-4";
pub const LAYOUT_5: &str = "weave.canvas.layout-5";
pub const LAYOUT_6: &str = "weave.canvas.layout-6";
pub const LAYOUT_7: &str = "weave.canvas.layout-7";
pub const LAYOUT_8: &str = "weave.canvas.layout-8";
pub const LAYOUT_9: &str = "weave.canvas.layout-9";
/// The nine, in order.
pub const LAYOUTS: [&str; 9] =
    [LAYOUT_1, LAYOUT_2, LAYOUT_3, LAYOUT_4, LAYOUT_5, LAYOUT_6, LAYOUT_7, LAYOUT_8, LAYOUT_9];

/// Every canvas command, in menu order.
pub const ACTIONS: &[ActionSpec] = &[
    a(UNDO, "Undo", &["secondary-z"]),
    a(REDO, "Redo", &["secondary-shift-z", "secondary-y"]),
    a(COPY, "Copy", &["secondary-c"]),
    a(PASTE, "Paste", &["secondary-v"]),
    a(DUPLICATE, "Duplicate", &["secondary-d"]),
    a(DELETE, "Delete", &["delete", "backspace"]),
    a(SELECT_ALL, "Select All", &["secondary-a"]),
    a(INVERT_SELECTION, "Invert Selection", &["secondary-shift-i"]),
    a(GROUP, "Group", &["secondary-g"]),
    a(UNGROUP, "Ungroup", &["secondary-shift-g"]),
    a(EVALUATE, "Evaluate", &["f5"]),
    a(RUN, "Run Node", &[]),
    a(FIT, "Fit View", &["home"]),
    a(RESET_ZOOM, "Reset Zoom", &["secondary-0"]),
    a(ARRANGE, "Arrange", &["secondary-shift-a"]),
    a(FOCUS, "Focus Selection", &["f"]),
    a(WIRE_STYLE, "Toggle Wire Style", &[]),
    a(GRID_TYPE, "Cycle Grid", &[]),
    a(GRID_SNAP, "Toggle Grid Snapping", &[]),
    a(ALIGN, "Toggle Auto-Align", &[]),
    a(CANCEL, "Cancel", &["escape"]),
    a(LAYOUT_1, "Layout 1", &["secondary-1", "alt-1"]),
    a(LAYOUT_2, "Layout 2", &["secondary-2", "alt-2"]),
    a(LAYOUT_3, "Layout 3", &["secondary-3", "alt-3"]),
    a(LAYOUT_4, "Layout 4", &["secondary-4", "alt-4"]),
    a(LAYOUT_5, "Layout 5", &["secondary-5", "alt-5"]),
    a(LAYOUT_6, "Layout 6", &["secondary-6", "alt-6"]),
    a(LAYOUT_7, "Layout 7", &["secondary-7", "alt-7"]),
    a(LAYOUT_8, "Layout 8", &["secondary-8", "alt-8"]),
    a(LAYOUT_9, "Layout 9", &["secondary-9", "alt-9"]),
];

/// The command with *id*.
pub fn action(id: &str) -> Option<&'static ActionSpec> {
    ACTIONS.iter().find(|a| a.id == id)
}

/// A command's label with *count* selected nodes, as the Qt menus say it
/// ("Delete 3 Nodes"); the plain label for one node or none.
pub fn label_for(id: &str, count: usize) -> String {
    let label = action(id).map_or(id, |a| a.label);
    match id {
        DELETE | DUPLICATE | GROUP if count > 1 => format!("{label} {count} Nodes"),
        RUN if count > 1 => format!("Run {count} Nodes"),
        _ => label.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn ids_and_keys_are_unique() {
        let ids: BTreeSet<_> = ACTIONS.iter().map(|a| a.id).collect();
        assert_eq!(ids.len(), ACTIONS.len());
        let keys: Vec<_> = ACTIONS.iter().flat_map(|a| a.keys.iter()).collect();
        let unique: BTreeSet<_> = keys.iter().collect();
        assert_eq!(unique.len(), keys.len(), "a key bound twice");
        assert!(ACTIONS.iter().all(|a| a.id.starts_with("weave.canvas.")));
    }

    #[test]
    fn labels_count_a_selection() {
        assert_eq!(label_for(DELETE, 3), "Delete 3 Nodes");
        assert_eq!(label_for(DELETE, 1), "Delete");
        assert_eq!(label_for(UNDO, 3), "Undo");
        assert_eq!(action(FIT).unwrap().keys, &["home"]);
    }
}

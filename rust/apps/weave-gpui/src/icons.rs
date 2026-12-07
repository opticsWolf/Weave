// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Node header icons, as Qt's `NodeIconProvider.for_header_pixmap` draws
//! them: the kind's `meta.icon` stem from `weave/resources/node_icons`
//! (embedded by `build.rs`), tinted like the title, its stroke as heavy as
//! the title's weight (1.5 at regular, scaled by weight / 400).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

include!(concat!(env!("OUT_DIR"), "/node_icons.rs"));

/// Qt's `header_icon_default_width`.
const STROKE: f64 = 1.5;

/// The SVG for icon *stem* with its strokes for a title of font *weight*
/// (400 regular, 700 bold); `None` for a stem Weave has no icon for.
pub fn header_icon(stem: &str, weight: u16) -> Option<Rc<[u8]>> {
    /// The SVGs already built, by icon stem and title weight.
    type Cache = RefCell<HashMap<(String, u16), Rc<[u8]>>>;
    thread_local! {
        static CACHE: Cache = RefCell::new(HashMap::new());
    }
    CACHE.with(|c| {
        if let Some(svg) = c.borrow().get(&(stem.to_string(), weight)) {
            return Some(svg.clone());
        }
        let raw = NODE_ICONS.iter().find(|(s, _)| *s == stem)?.1;
        let width = STROKE * f64::from(weight.max(100)) / 400.0;
        let svg: Rc<[u8]> = with_stroke(std::str::from_utf8(raw).ok()?, width).into_bytes().into();
        c.borrow_mut().insert((stem.to_string(), weight), svg.clone());
        Some(svg)
    })
}

/// *svg* with its root `stroke-width` set to *width* (Qt's
/// `inject_stroke_width`).
fn with_stroke(svg: &str, width: f64) -> String {
    let Some(open) = svg.find("<svg") else { return svg.to_string() };
    let end = svg[open..].find('>').map_or(svg.len(), |e| open + e);
    let head = &svg[open..end];
    let attr = format!("stroke-width=\"{width:.3}\"");
    let head = match head.find("stroke-width=\"") {
        Some(i) => {
            let rest = &head[i + 14..];
            let close = rest.find('"').map_or(rest.len(), |c| c + 1);
            format!("{}{attr}{}", &head[..i], &rest[close..])
        }
        None => format!("{head} {attr}"),
    };
    format!("{}{head}{}", &svg[..open], &svg[end..])
}

include!(concat!(env!("OUT_DIR"), "/widget_icons.rs"));
include!(concat!(env!("OUT_DIR"), "/menu_icons.rs"));
include!("button_icons.rs");

/// A control's icon (`weave/resources/widget_icons`, Qt's `WidgetIconProvider`).
pub fn widget_icon(stem: &str) -> Option<&'static [u8]> {
    WIDGET_ICONS.iter().find(|(s, _)| *s == stem).map(|(_, svg)| *svg)
}

/// The icon and tint Qt's `SyncButton` gives a button labelled *label*
/// (`SEMANTIC_MAP`): (stem, `0xRRGGBB` or none for the label's colour).
pub fn button_icon(label: &str) -> Option<(&'static str, Option<u32>)> {
    BUTTON_ICONS.iter().find(|(l, _, _)| *l == label).map(|(_, stem, tint)| (*stem, *tint))
}

/// The label a path picker's browse button stands for, by `mode` (Qt's
/// `PathPicker.mode_action_map`), and its tooltip.
pub fn browse_action(mode: &str) -> (&'static str, &'static str) {
    match mode {
        "file" => ("Import", "Select File..."),
        "folder" => ("Open", "Select Folder..."),
        "save_file" => ("Save", "Save File As..."),
        "new_folder" => ("Open", "Create New Folder..."),
        _ => ("Open", "Browse..."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_button_icon_is_embedded() {
        for (label, stem, _) in BUTTON_ICONS {
            assert!(widget_icon(stem).is_some(), "{label}: no widget icon {stem}");
        }
        assert_eq!(button_icon("Reload").map(|b| b.0), Some("reload"));
        assert_eq!(button_icon("Save"), Some(("device-floppy", Some(0x4CAF50))));
    }

    #[test]
    fn icons_are_embedded_and_take_the_titles_weight() {
        assert!(NODE_ICONS.len() >= 50, "{}", NODE_ICONS.len());
        let bold = header_icon("decimal", 700).expect("decimal");
        let text = std::str::from_utf8(&bold).unwrap();
        assert!(text.contains("stroke-width=\"2.625\""), "{}", &text[..200]);
        assert_eq!(text.matches("stroke-width").count(), 1);
        assert!(header_icon("no-such-icon", 400).is_none());
    }
}

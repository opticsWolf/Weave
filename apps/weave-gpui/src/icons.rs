// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Node header icons, as Qt's `NodeIconProvider.for_header_pixmap` draws
//! them: the kind's `meta.icon` stem from `weave/resources/node_icons`
//! (embedded by `build.rs`), tinted like the title, its stroke as heavy as
//! the title's weight (1.5 at regular, scaled by weight / 400).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{Image, ImageFormat};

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
include!(concat!(env!("OUT_DIR"), "/plugin_icons.rs"));
include!(concat!(env!("OUT_DIR"), "/plugin_marks.rs"));
include!("button_icons.rs");

/// The first-party plugin that kind *kind* belongs to, by its namespace
/// (`craie.search` is Craie's); its name is its icon's stem.
pub fn plugin_of(kind: &str) -> Option<&'static str> {
    let (plugin, _) = kind.split_once('.')?;
    PLUGIN_ICONS.iter().find(|(s, _)| *s == plugin).map(|(s, _)| *s)
}

/// The first-party plugin that all of *kinds* belong to.
pub fn one_plugin_of<'a>(mut kinds: impl Iterator<Item = &'a str>) -> Option<&'static str> {
    let first = plugin_of(kinds.next()?)?;
    kinds.all(|k| plugin_of(k) == Some(first)).then_some(first)
}

/// A menu row's icon: the node icon *stem*, or the plugin of that name's.
pub fn menu_icon(stem: &str) -> Option<Rc<[u8]>> {
    header_icon(stem, 400)
        .or_else(|| PLUGIN_ICONS.iter().find(|(s, _)| *s == stem).map(|(_, svg)| Rc::from(*svg)))
}

/// The logo of plugin *id* (`opticswolf/craie`) for a light or a *dark*
/// surface, *side* px wide; `None` for a plugin that is not first-party.
pub fn plugin_mark(id: &str, dark: bool, side: u32) -> Option<Arc<Image>> {
    /// The logos already sized, by file stem and side.
    type Cache = RefCell<HashMap<(String, u32), Arc<Image>>>;
    thread_local! {
        static CACHE: Cache = RefCell::new(HashMap::new());
    }
    let name = id.strip_prefix("opticswolf/")?;
    let key = (if dark { format!("{name}-dark") } else { name.to_string() }, side);
    CACHE.with(|c| {
        if let Some(mark) = c.borrow().get(&key) {
            return Some(mark.clone());
        }
        let raw = std::str::from_utf8(PLUGIN_MARKS.iter().find(|(s, _)| *s == key.0)?.1).ok()?;
        // GPUI draws an SVG at its own size, twice over; without one it would
        // draw these 520 px large and shrink the picture roughly.
        let sized = raw.replacen("<svg ", &format!("<svg width=\"{side}\" height=\"{side}\" "), 1);
        let mark = Arc::new(Image::from_bytes(ImageFormat::Svg, sized.into_bytes()));
        c.borrow_mut().insert(key, mark.clone());
        Some(mark)
    })
}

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
    fn every_first_party_plugin_has_an_icon_and_a_logo() {
        for name in ["bobine", "brocart", "craie", "embroider", "silk"] {
            let icon = menu_icon(name).unwrap_or_else(|| panic!("{name}: no icon"));
            let text = std::str::from_utf8(&icon).unwrap();
            assert!(text.contains("viewBox=\"0 0 24 24\"") && text.contains("currentColor"), "{name}");
            assert!(header_icon(name, 400).is_none(), "{name}: a node icon has this name");
            assert_eq!(plugin_of(&format!("{name}.node")), Some(name));
            for dark in [false, true] {
                let mark = plugin_mark(&format!("opticswolf/{name}"), dark, 36).expect(name);
                let text = std::str::from_utf8(mark.bytes()).unwrap();
                assert!(text.starts_with("<svg width=\"36\" height=\"36\" "), "{name}");
                assert!(!text.contains("<rect"), "{name}: the logo has a background");
            }
        }
        assert_eq!((plugin_of("silk"), plugin_of("add"), plugin_of("mine.gain")), (None, None, None));
        assert_eq!(one_plugin_of(["silk.agent", "silk.router"].into_iter()), Some("silk"));
        assert_eq!(one_plugin_of(["silk.agent", "mine.gain"].into_iter()), None);
        assert_eq!(one_plugin_of([].into_iter()), None);
        assert!(plugin_mark("someone/craie", false, 36).is_none(), "another author's plugin");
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

    #[test]
    fn every_stem_the_first_party_plugins_name_resolves() {
        let stems = "folder-code list-search compass radar alert-triangle skull copy refresh \
                     topology-star message-dots history git-pull-request list-check bug brand-github \
                     message-plus list database-import refresh-dot arrows-split file-text database \
                     search markdown";
        for stem in stems.split_whitespace() {
            assert!(header_icon(stem, 400).is_some(), "{stem}: no node icon");
        }
    }

    #[test]
    fn every_node_icon_is_drawn_as_the_others() {
        for (stem, raw) in NODE_ICONS {
            let text = std::str::from_utf8(raw).unwrap();
            let open = text.find("<svg").unwrap_or_else(|| panic!("{stem}: no svg"));
            let root = &text[open..open + text[open..].find('>').unwrap()];
            for attr in ["viewBox=\"0 0 24 24\"", "currentColor", " stroke-width=\"1.5\""] {
                assert!(root.contains(attr), "{stem}: no {attr}");
            }
        }
    }
}

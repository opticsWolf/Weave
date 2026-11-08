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
    thread_local! {
        static CACHE: RefCell<HashMap<(String, u16), Rc<[u8]>>> = RefCell::new(HashMap::new());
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

#[cfg(test)]
mod tests {
    use super::*;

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

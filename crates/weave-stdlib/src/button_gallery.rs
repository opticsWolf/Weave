// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The button galleries: every button [`weave_component::buttons`] knows, with its
//! text (`ButtonGallery`) or as an icon alone (`IconButtonGallery`).
//!
//! The rows follow the category and the search, so a node holds only the
//! buttons it shows.

use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value as Json, json};
use weave_component::buttons::{BUTTONS, Category, ICON_BUTTONS, Look};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Shape, Ui};
use weave_core::value::{Value, ValueMap};

use crate::{declaration, dynamic_entry, get, out, py, shape};

/// The two galleries: class, its buttons, whether they show the icon alone.
const GALLERIES: [(&str, &[Category], bool); 2] =
    [("ButtonGallery", BUTTONS, false), ("IconButtonGallery", ICON_BUTTONS, true)];

/// The category that stands for all of them.
const ALL: &str = "All";

pub(crate) fn is_gallery(kind: &str) -> bool {
    GALLERIES.iter().any(|g| g.0 == kind)
}

/// The control name of the button labelled *label*: "Save As" is `btn_save_as`.
fn button_name(label: &str) -> String {
    let plain = label.to_lowercase().replace(|c: char| !c.is_ascii_alphanumeric(), "_");
    format!("btn_{plain}")
}

/// The buttons of *list* to show, by category: those of *category* whose
/// label or icon contains *search*. If it has none, those of the others.
fn shown(list: &'static [Category], category: &str, search: &str) -> Vec<(&'static str, Vec<&'static Look>)> {
    let search = search.trim().to_lowercase();
    let find = |category: &str| -> Vec<(&'static str, Vec<&'static Look>)> {
        list.iter()
            .filter(|c| category == ALL || c.name == category)
            .map(|c| {
                let hit = |b: &&Look| b.label.to_lowercase().contains(&search) || b.icon.contains(&search);
                (c.name, c.buttons.iter().filter(hit).collect::<Vec<_>>())
            })
            .filter(|(_, buttons)| !buttons.is_empty())
            .collect()
    };
    let here = find(category);
    if here.is_empty() { find(ALL) } else { here }
}

/// The rows of gallery *kind* for *facts*: a heading for each category, and a
/// button for each of its looks.
pub(crate) fn structure(kind: &str, facts: &Json) -> Json {
    let (_, list, icon_only) = *GALLERIES.iter().find(|g| g.0 == kind).expect("a gallery class");
    let text = |key: &str| facts.get(key).and_then(Json::as_str).unwrap_or_default();
    let mut controls = Vec::new();
    for (name, buttons) in shown(list, text("category"), text("search")) {
        controls.push(json!({"kind": "heading", "text": name}));
        for b in buttons {
            let mut row = json!({
                "kind": "action",
                "name": button_name(b.label),
                "label": b.label,
                "description": format!("Icon {}, tone {}.", b.icon, b.tone.name()),
                "datatype": "any",
                "effect": "run",
                "enabled": true,
                "persisted": false,
                "role": "ACTION",
            });
            if icon_only {
                row["icon_only"] = json!(true);
            }
            controls.push(row);
        }
    }
    if controls.is_empty() {
        controls.push(json!({
            "kind": "display",
            "name": "none_found",
            "label": null,
            "description": "No button has this in its name or icon.",
            "datatype": "string",
            "default": "No button matches",
            "muted": true,
            "persisted": false,
            "role": "DISPLAY",
        }));
    }
    json!({"inputs": [], "outputs": [], "controls": controls})
}

/// The label of the button pressed last.
type Pressed = Arc<Mutex<&'static str>>;

struct GalleryHooks<const N: usize>(Pressed);
impl<const N: usize> Hooks for GalleryHooks<N> {
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        let look = GALLERIES[N].1.iter().flat_map(|c| c.buttons).find(|b| button_name(b.label) == name);
        let Some(look) = look else {
            return Err(KernelError::new(format!("There is no button \"{name}\".")));
        };
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = look.label;
        ui.display("status", Value::str(format!("Pressed {}", look.label)));
        ui.execute();
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        let text = |key: &str| match get(values, key) {
            Value::None => String::new(),
            v => py::str(v),
        };
        Ok(Value::from_json(&json!({"category": text("category"), "search": text("search").trim()})))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        let kind = GALLERIES[N].0;
        shape(&declaration(kind), &structure(kind, &facts.to_json().unwrap_or(Json::Null)))
    }
}

/// Gallery `GALLERIES[N]`: gives the label of the button pressed last.
#[derive(Default)]
pub struct Gallery<const N: usize> {
    pressed: Pressed,
}
impl<const N: usize> Kernel for Gallery<N> {
    fn compute(&mut self, _: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        let label = *self.pressed.lock().unwrap_or_else(PoisonError::into_inner);
        out([("last_action", Value::str(label))])
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(GalleryHooks::<N>(self.pressed.clone())))
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    let first = |list: &[Category]| json!({"category": list[0].name, "search": ""});
    vec![
        dynamic_entry::<Gallery<0>>(GALLERIES[0].0, first(BUTTONS)),
        dynamic_entry::<Gallery<1>>(GALLERIES[1].0, first(ICON_BUTTONS)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(list: &'static [Category], category: &str, search: &str) -> Vec<&'static str> {
        shown(list, category, search).into_iter().flat_map(|(_, b)| b).map(|b| b.label).collect()
    }

    #[test]
    fn the_dropdown_offers_every_category() {
        for (kind, list, _) in GALLERIES {
            let decl = declaration(kind);
            let options = decl.controls[0].options.as_ref().expect("the category's options");
            let offered: Vec<_> = options.iter().map(|o| o.value.as_str().unwrap_or_default()).collect();
            let want: Vec<_> = std::iter::once(ALL).chain(list.iter().map(|c| c.name)).collect();
            assert_eq!(offered, want, "{kind}");
        }
    }

    #[test]
    fn a_category_shows_its_own_buttons_and_all_shows_every_one() {
        assert_eq!(labels(BUTTONS, "Selection & Search", "").len(), 8);
        let every: usize = ICON_BUTTONS.iter().map(|c| c.buttons.len()).sum();
        assert_eq!(labels(ICON_BUTTONS, ALL, "").len(), every);
    }

    #[test]
    fn a_search_looks_in_the_category_first_then_in_the_others() {
        assert_eq!(labels(BUTTONS, "File & System Ops", "SAVE"), ["Save", "Save As"]);
        // By its icon's name.
        assert_eq!(labels(BUTTONS, "File & System Ops", "trash"), ["Discard", "Delete"]);
        // Not in this category, so from the others.
        assert_eq!(labels(BUTTONS, "Editing", "save"), ["Save", "Save As"]);
        assert!(labels(BUTTONS, ALL, "no such button").is_empty());
    }

    #[test]
    fn every_gallery_shape_builds() {
        for (kind, list, _) in GALLERIES {
            for category in std::iter::once(ALL).chain(list.iter().map(|c| c.name)) {
                for search in ["", "a", "no such button"] {
                    let facts = json!({"category": category, "search": search});
                    shape(&declaration(kind), &structure(kind, &facts))
                        .unwrap_or_else(|e| panic!("{kind} {facts}: {}", e.message));
                }
            }
        }
    }

    #[test]
    fn a_press_gives_the_buttons_label() {
        let mut gallery = Gallery::<0>::default();
        let mut ui = Ui::new(ValueMap::new(), ValueMap::new());
        let hooks = gallery.hooks().expect("hooks");
        hooks.on_action("btn_save_as", &mut ui).expect("a known button");
        assert!(hooks.on_action("btn_nothing", &mut ui).is_err());
        let mut ctx = Context::new(Arc::default(), vec!["last_action".into()]);
        match gallery.compute(&ValueMap::new(), &mut ctx).expect("it computes") {
            KernelOutput::Map(m) => assert_eq!(m["last_action"], Value::str("Save As")),
            other => panic!("{other:?}"),
        }
    }
}

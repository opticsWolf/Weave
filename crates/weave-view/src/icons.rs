// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The node icons plugins ship, as the server serves them (`kind.icons`).
//! The server reads and checks the files; a front end never opens a plugin's
//! folder, which may be on another machine.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Value as J, json};

use crate::client::Client;

/// The publishers of Weave's own plugins, whose icons are built into Weave.
const FIRST_PARTY: [&str; 2] = ["weave", "opticswolf"];

/// One plugin set's icons.
#[derive(Debug, Default)]
pub struct SetIcons {
    /// Whether Weave's built-in icon of a name comes before the set's.
    pub first_party: bool,
    /// SVG by stem.
    pub svg: BTreeMap<String, Arc<str>>,
}

/// The loaded plugins' icons, by the kinds that may name them. A set's kinds
/// share one [`SetIcons`], so no kind sees another set's file.
#[derive(Debug, Default)]
pub struct PluginIcons(BTreeMap<String, Arc<SetIcons>>);

impl PluginIcons {
    /// The icons *client* serves. A server from before `kind.icons` refuses
    /// the call, and then there are none.
    pub(crate) fn read<C: Client>(client: &mut C) -> PluginIcons {
        client.call("kind.icons", json!({})).map(|reply| Self::of_reply(&reply)).unwrap_or_default()
    }

    /// The icons a `kind.icons` *reply* holds.
    pub fn of_reply(reply: &J) -> PluginIcons {
        let mut by_kind = BTreeMap::new();
        for set in reply["sets"].as_array().into_iter().flatten() {
            let id = set["set"].as_str().unwrap_or_default();
            let icons = Arc::new(SetIcons {
                first_party: id
                    .split_once('/')
                    .is_some_and(|(publisher, _)| FIRST_PARTY.contains(&publisher)),
                svg: set["icons"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter_map(|(stem, svg)| Some((stem.clone(), Arc::from(svg.as_str()?))))
                    .collect(),
            });
            for kind in set["kinds"].as_array().into_iter().flatten().filter_map(J::as_str) {
                by_kind.insert(kind.to_string(), icons.clone());
            }
        }
        PluginIcons(by_kind)
    }

    /// The icons of the set that serves *kind*, if it ships any.
    pub fn of(&self, kind: &str) -> Option<&SetIcons> {
        self.0.get(kind).map(Arc::as_ref)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_sets_with_one_name_keep_their_own_file() {
        let icons = PluginIcons::of_reply(&json!({"sets": [
            {"set": "acme/a", "kinds": ["a.x", "a.y"], "icons": {"star": "<svg a/>"}},
            {"set": "opticswolf/craie", "kinds": ["craie.x"], "icons": {"star": "<svg c/>"}},
        ]}));
        let of = |kind: &str| icons.of(kind).map(|s| (s.svg["star"].to_string(), s.first_party));
        assert_eq!(of("a.x"), Some(("<svg a/>".to_string(), false)));
        assert_eq!(of("a.y"), of("a.x"));
        assert_eq!(of("craie.x"), Some(("<svg c/>".to_string(), true)));
        assert_eq!(of("add"), None);
        assert!(PluginIcons::of_reply(&J::Null).of("a.x").is_none());
    }
}

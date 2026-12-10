// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-dev conform`, with the set's `weave` range read first (N13).
//!
//! Tier 2 (`weave_provider::conform`) opens a set in this process and runs
//! its examples, so it never asks whether a *host* would load the set. A
//! manifest naming `">=0.1, <0.2"` therefore conformed cleanly and was then
//! refused by `plugins.load` with `WL305`. Conformance asks first now, and
//! refuses what a host refuses.

use std::path::Path;

use weave_lint::Finding;
use weave_provider::conform::Options;

/// Tier 2 for one component of the set in *set_dir* (every WASM, library
/// and process component when *component* is `None`), preceded by `WL305`
/// when the set names a Weave that is not this one.
pub fn conform_set(
    set_dir: &Path,
    component: Option<&str>,
    opts: &Options,
    policy: weave_contracts::Policy,
) -> Result<Vec<Finding>, String> {
    let mut out = weave_plugin::FoundSet::read(set_dir, policy)
        .manifest
        .as_ref()
        .map(crate::weave_version_findings)
        .unwrap_or_default();
    if crate::has_errors(&out) {
        // A host refuses an out-of-range set before it starts anything, so
        // running the examples here would prove nothing.
        return Ok(out);
    }
    out.extend(weave_provider::conform::conform_set(set_dir, component, opts, policy)?);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use weave_lint::Severity;

    /// A set manifest naming *range*, the way `scaffold` writes one.
    fn set(dir: &Path, range: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join(weave_plugin::FILE_NAME),
            format!(
                r#"format = "weave-plugin 1.1"

[plugin]
publisher = "acme"
id = "acme"
version = "0.1.0"
weave = "{range}"

[capabilities]
threads = true

[[component]]
id = "acme.graph"
provider = "native"
path = "bin/acme.dll"
contract = "weave-node 1.3"
nodes = ["AcmeGainNode"]
"#
            ),
        )
        .unwrap();
    }

    #[test]
    fn a_set_naming_another_weave_fails_conform_with_wl305() {
        let tmp = std::env::temp_dir().join(format!("weave-dev-conform-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        // What every set used to be written with, and what a host refuses.
        let stale = tmp.join("stale");
        set(&stale, ">=0.1, <0.2");
        let found = conform_set(&stale, None, &Options::default(), weave_contracts::Policy::default())
            .expect("conform reports the refusal instead of failing to run");
        assert!(found.iter().any(|f| f.rule == "WL305" && f.severity == Severity::Error), "{found:?}");

        // The range this binary writes is the one it accepts, so the run gets
        // past the check and on to the set's (unbuilt) component.
        let mine = tmp.join("mine");
        set(&mine, &crate::weave_version_range());
        match conform_set(&mine, None, &Options::default(), weave_contracts::Policy::default()) {
            Ok(found) => assert!(found.iter().all(|f| f.rule != "WL305"), "{found:?}"),
            Err(e) => assert!(!e.contains("WL305"), "{e}"),
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }
}

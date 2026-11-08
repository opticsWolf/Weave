// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Embeds Weave's node header icons (`weave/resources/node_icons`, Tabler,
//! MIT) as `NODE_ICONS`: (stem, SVG) pairs, by stem.

use std::path::Path;

fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../weave/resources/node_icons");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut icons: Vec<(String, String)> = std::fs::read_dir(&dir)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok()?.path().canonicalize().ok())
                .filter(|p| p.extension().is_some_and(|x| x == "svg"))
                .filter_map(|p| Some((p.file_stem()?.to_str()?.to_string(), p.to_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default();
    icons.sort();
    let body: String =
        icons.iter().map(|(stem, path)| format!("    ({stem:?}, include_bytes!({path:?})),\n")).collect();
    let out = Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR")).join("node_icons.rs");
    std::fs::write(out, format!("pub static NODE_ICONS: &[(&str, &[u8])] = &[\n{body}];\n")).expect("written");
}

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Embeds Weave's node header icons (`weave/resources/node_icons`, Tabler,
//! MIT) as `NODE_ICONS`: (stem, SVG) pairs, by stem.
//!
//! On Windows it also gives the app's main thread an 8 MB stack. Windows
//! gives a main thread 1 MB, and a debug build drawing a tall node (Select
//! Files: a history path field over a permission tree) needs more; Rust's
//! test threads get 2 MB, which is why the shell tests never ran out.

use std::path::Path;

/// The main thread's stack on Windows (the default there is 1 MB).
const MAIN_STACK: u32 = 8 * 1024 * 1024;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => println!("cargo:rustc-link-arg-bins=/STACK:{MAIN_STACK}"),
            Ok("gnu") => println!("cargo:rustc-link-arg-bins=-Wl,--stack,{MAIN_STACK}"),
            _ => {}
        }
    }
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

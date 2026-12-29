// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-component`: a build's manifest entry, written by the tool, is one
//! the host loads (P4, "the build tool writes the manifest's contract
//! entry").

mod common;

use std::path::Path;
use std::process::Command;

use common::cguest::{build_c_guest, build_c_guest_major, zig};
use common::*;

fn tool() -> Command {
    Command::new(env!("CARGO_BIN_EXE_weave-component"))
}

#[test]
fn the_entry_for_a_library_names_its_revision_and_kinds() {
    let out =
        tool().arg(demo_library()).args(["--provider", "native", "--id", "demo.kernels"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("[[component]]\nid = \"demo.kernels\"\nprovider = \"native\"\n"), "{text}");
    assert!(text.contains("contract = \"weave-node 2.0\""), "{text}");
    assert!(
        text.contains(r#"nodes = ["DemoCounter", "DemoFail", "DemoGain", "DemoSpin"]"#)
            || ["DemoCounter", "DemoFail", "DemoGain", "DemoSpin"]
                .iter()
                .all(|k| text.contains(&format!("{k:?}"))),
        "{text}"
    );
    assert!(!text.contains("sha256"));
    let pinned = tool().arg(demo_library()).args(["--provider", "native", "--pin"]).output().unwrap();
    let digest = weave_provider::backend::file_digest(&demo_library()).unwrap();
    assert!(String::from_utf8_lossy(&pinned.stdout).contains(&format!("sha256 = \"{digest}\"")));
}

#[test]
fn its_declarations_are_what_the_build_declares_for_tier_one() {
    let out =
        tool().arg(demo_library()).args(["--provider", "native", "--declarations", "-"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("only the declarations, as JSON");
    let decls = doc["declarations"].as_array().unwrap();
    let gain = decls.iter().find(|d| d["kind"] == "DemoGain").expect("DemoGain declared");
    assert_eq!(gain["ports"]["inputs"][0]["name"], "signal");
    assert_eq!(gain["provider"], "native");
    let text = serde_json::to_string(&doc).unwrap();
    let parsed = weave_lint::parse_declarations(&text).unwrap();
    let opts = weave_lint::Options { plugin: "demo".into(), known_types: None, classes: None };
    let findings = weave_lint::lint_all(&parsed, &opts);
    assert!(findings.iter().all(|f| f.severity != weave_lint::Severity::Error), "{findings:?}");
}

#[test]
fn written_into_a_set_it_replaces_the_stale_entry_and_the_set_loads() {
    let root = scratch("component-tool");
    let set = root.join("demo");
    std::fs::create_dir_all(&set).unwrap();
    // A manifest whose component entry is stale: an old revision, a kind
    // the build no longer has, and a second component after it.
    std::fs::write(
        set.join("weave-plugin.toml"),
        "[plugin]\nid = \"demo\"\nversion = \"0.1.0\"\nweave = \">=0.1, <0.2\"\n\n[capabilities]\nthreads = true\n\n\
         [[component]]\nid = \"demo.kernels\"\nprovider = \"native\"\npath = \"bin/old.so\"\ncontract = \"weave-node 1.0\"\n\
         nodes = [\"DemoGone\"]\n\n[[component]]\nid = \"demo.proc\"\nprovider = \"process\"\npath = \"bin/demo-kernels-process\"\n\
         contract = \"weave-node 2.0\"\nnodes = [\"DemoCounter\", \"DemoFail\", \"DemoGain\", \"DemoSpin\"]\n",
    )
    .unwrap();
    let out =
        tool().arg(demo_library()).args(["--provider", "native", "--write"]).arg(&set).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = std::fs::read_to_string(set.join("weave-plugin.toml")).unwrap();
    assert!(!text.contains("DemoGone") && !text.contains("old.so"), "{text}");
    assert_eq!(text.matches("[[component]]").count(), 2, "{text}");
    assert!(text.contains("id = \"demo.proc\""), "the other component is kept");
    assert!(set.join("bin").join(demo_library().file_name().unwrap()).is_file(), "the build is copied in");
    // Only the library component, so the namespaces do not collide.
    let only_lib = text[..text.find("id = \"demo.proc\"").unwrap()]
        .trim_end()
        .trim_end_matches("[[component]]")
        .to_string();
    std::fs::write(set.join("weave-plugin.toml"), only_lib + "\n").unwrap();
    let mut host = host();
    let mut c = weave_provider::Components::default();
    let report = host.load(&[root], &mut c, &mut weave_plugin::Always(true));
    let line = report.get("demo").unwrap();
    assert_eq!(line.outcome, weave_plugin::Outcome::Loaded, "{:?}", report.summary());
    assert_eq!(line.kinds.len(), 4);
}

#[test]
fn a_component_gets_the_revision_it_was_built_against() {
    if zig().is_none() {
        return eprintln!("skipped: no zig");
    }
    let dir = scratch("component-tool-wasm");
    let guests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/guests");
    for (source, major, minor, want) in [
        ("kernels10.c", 1, 0, "weave-node 1.0"),
        ("kernels11.c", 1, 1, "weave-node 1.1"),
        ("kernels11.c", 2, 0, "weave-node 2.0"),
    ] {
        let wasm = dir.join(format!("{minor}-{source}")).with_extension("wasm");
        if major == 1 {
            build_c_guest(&guests.join(source), minor, &wasm);
        } else {
            build_c_guest_major(&guests.join(source), major, minor, &wasm);
        }
        let out = tool().arg(&wasm).args(["--provider", "wasm"]).output().unwrap();
        assert!(out.status.success(), "{source}: {}", String::from_utf8_lossy(&out.stderr));
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.contains(&format!("contract = \"{want}\"")), "{source}: {text}");
    }
    let none = tool().arg(guests.join("kernels10.c")).args(["--provider", "native"]).output().unwrap();
    assert_eq!(none.status.code(), Some(2), "a C source is no library");
}

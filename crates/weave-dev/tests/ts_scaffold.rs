// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The TypeScript scaffold against the SDK it vendors (W3.1, `P1-6`): the
//! `weave_dev::lang` scaffold writes `src/weave_node.ts` from
//! `sdk/ts/src/index.ts`, and the set it writes passes `check` and `conform`
//! without an edit — one runtime, not a copy that drifts.
//!
//! Node 23.6 or later is the gate: an older Node cannot strip the types from
//! the two `.ts` files, so on such a machine the test says what it skipped and
//! returns rather than failing on the Node it was given.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// The `weave-dev` cargo built for these tests: the CLI end to end.
const WEAVE_DEV: &str = env!("CARGO_BIN_EXE_weave-dev");

/// A folder of this test's own, empty at the start and named for it.
fn workspace(label: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join("weave-dev-ts-tests").join(format!("{label}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// The `sdk/ts/src/index.ts` this checkout scaffolds from.
fn sdk_runtime() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/ts/src/index.ts")
}

/// The Node.js the process provider would start (it reads `WEAVE_NODEJS`),
/// and its `(major, minor)` when it runs at all.
fn node_version() -> Option<(u64, u64)> {
    let node = std::env::var_os("WEAVE_NODEJS").unwrap_or_else(|| "node".into());
    let out = Command::new(node).arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut parts = text.trim().trim_start_matches('v').split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().and_then(|m| m.parse().ok()).unwrap_or(0);
    Some((major, minor))
}

/// `weave-dev` over *args*, its standard output and error together: `true`
/// when it exited 0.
fn weave_dev(args: &[&str]) -> (bool, String) {
    let out = Command::new(WEAVE_DEV).args(args).output().expect("weave-dev should start");
    let mut said = String::from_utf8_lossy(&out.stdout).into_owned();
    said.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), said)
}

/// The lines a report prints at error severity.
fn errors_in(report: &str) -> Vec<&str> {
    report.lines().filter(|l| l.starts_with("error ")).collect()
}

#[test]
fn the_typescript_scaffold_checks_and_conforms() {
    let Some((major, minor)) = node_version() else {
        println!("skipping the TypeScript scaffold test: Node.js is not installed (set WEAVE_NODEJS to one)");
        return;
    };
    if (major, minor) < (23, 6) {
        println!(
            "skipping the TypeScript scaffold test: Node {major}.{minor} cannot run .ts (it needs 23.6 or later)"
        );
        return;
    }

    let set = workspace("ts-scaffold").join("demo_ts");
    let dir = set.to_string_lossy().into_owned();
    let (ok, said) = weave_dev(&["scaffold", "ts", &dir]);
    assert!(ok, "weave-dev scaffold ts {dir} failed:\n{said}");

    // The runtime a set carries is the SDK's own module, byte for byte, and
    // the kind is written against the API it exports.
    let vendored = fs::read_to_string(set.join("src/weave_node.ts")).unwrap();
    let sdk = fs::read_to_string(sdk_runtime()).unwrap();
    assert_eq!(vendored, sdk, "src/weave_node.ts is not sdk/ts/src/index.ts");
    let nodes = fs::read_to_string(set.join("src/nodes.ts")).unwrap();
    assert!(nodes.contains("} from \"./weave_node.ts\""), "{nodes}");
    assert!(nodes.contains("kind: \"DemoTs\""), "{nodes}");

    // Tier 1 and 3: the manifest, the declaration, `node --check` on both
    // files (`tsc` too when it is installed).
    let (ok, said) = weave_dev(&["check", &dir]);
    assert!(ok, "weave-dev check {dir} failed:\n{said}");
    assert_eq!(errors_in(&said), Vec::<&str>::new(), "check reported errors:\n{said}");

    // Tier 2: the example, three runs of it, in the harness.
    let (ok, said) = weave_dev(&["conform", &dir]);
    assert!(ok, "weave-dev conform {dir} failed:\n{said}");
    assert_eq!(errors_in(&said), Vec::<&str>::new(), "conform reported errors:\n{said}");

    // A re-scaffold refreshes the vendored runtime (a set picks up the SDK it
    // was built with) and keeps the file the author edits.
    fs::write(set.join("src/weave_node.ts"), "// stale runtime\n").unwrap();
    fs::write(set.join("src/nodes.ts"), "// mine\n").unwrap();
    let (ok, said) = weave_dev(&["scaffold", "ts", &dir]);
    assert!(ok, "the second weave-dev scaffold ts {dir} failed:\n{said}");
    assert_eq!(fs::read_to_string(set.join("src/weave_node.ts")).unwrap(), sdk, "{said}");
    assert_eq!(fs::read_to_string(set.join("src/nodes.ts")).unwrap(), "// mine\n", "{said}");

    let _ = fs::remove_dir_all(set.parent().unwrap());
}

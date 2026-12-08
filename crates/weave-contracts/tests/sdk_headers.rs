// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The SDKs ship copies of a contract's files, and a copy is the contract's
//! bytes: this test fails the moment one drifts, so an SDK can never quietly
//! answer to a header the contract does not have.

use std::path::{Path, PathBuf};

use weave_contracts::revisions;

/// The repository root: this crate's manifest directory is `crates/<crate>`.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/<crate> sits two levels under the root")
        .to_path_buf()
}

/// Where `got` and `want` first differ, as text that names the byte and the line.
fn first_difference(got: &[u8], want: &[u8]) -> Option<String> {
    if got == want {
        return None;
    }
    let at = got.iter().zip(want).position(|(a, b)| a != b).unwrap_or(got.len().min(want.len()));
    let line = want[..at.min(want.len())].iter().filter(|b| **b == b'\n').count() + 1;
    let around = |b: &[u8]| String::from_utf8_lossy(&b[at.min(b.len())..(at + 40).min(b.len())]).into_owned();
    Some(format!(
        "the copies differ at byte {at} (line {line}): the contract has {:?}, the SDK's copy has {:?}; \
         the contract is {} bytes, the copy {}",
        around(want),
        around(got),
        want.len(),
        got.len()
    ))
}

#[test]
fn the_c_sdks_header_is_the_contracts() {
    let contract = root().join("crates/weave-contracts/contracts/weave-node/1.3/weave_node.h");
    let sdk = root().join("sdk/c/include/weave_node.h");
    let want = std::fs::read(&contract).unwrap_or_else(|e| panic!("{}: {e}", contract.display()));
    let got = std::fs::read(&sdk).unwrap_or_else(|e| {
        panic!(
            "{}: {e}\nIt is a copy of {} — copy the contract's file over it, byte for byte.",
            sdk.display(),
            contract.display()
        )
    });
    assert_eq!(
        first_difference(&got, &want),
        None,
        "sdk/c/include/weave_node.h has drifted from {}: copy the contract's file over it, byte for \
         byte, and change the contract instead if the ABI really has to change",
        contract.display()
    );
    // The table embeds that same file, so the two copies answer to one contract.
    let rev = revisions("weave-node")
        .find(|r| r.major == 1 && r.minor == 3)
        .expect("weave-node 1.3 is in the table");
    assert_eq!(
        rev.file("weave_node.h").map(str::as_bytes),
        Some(want.as_slice()),
        "weave-node 1.3's embedded weave_node.h is not the file in its folder"
    );
}

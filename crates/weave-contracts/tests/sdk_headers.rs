// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The SDKs ship copies of a contract's files, and a copy is the contract's
//! bytes: this test fails the moment one drifts, so an SDK can never quietly
//! answer to a header the contract does not have.
//!
//! The second half binds the other direction: `weave-protocol`'s `#[repr(C)]`
//! structs are what the host calls a native library with, so they are pinned
//! to the same header -- its revision constant, its value tags, and each
//! struct's fields in order and at the offset C puts them.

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

/// The contract's header, as text.
fn header_text() -> String {
    let path = root().join("crates/weave-contracts/contracts/weave-node/1.3/weave_node.h");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// What a `#define <name> <value>` in the header says, its value trimmed and
/// any trailing `/* ... */` note dropped.
fn define<'a>(header: &'a str, name: &str) -> &'a str {
    let prefix = format!("#define {name} ");
    let at = header.find(&prefix).unwrap_or_else(|| panic!("weave_node.h has no `{prefix}`"));
    let line = header[at + prefix.len()..].lines().next().expect("a #define has a value");
    line.split("/*").next().unwrap_or_default().trim()
}

/// *body* with every `/* ... */` comment taken out, so a field may be
/// documented in the header without confusing the field count.
fn without_comments(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(open) = rest.find("/*") {
        out.push_str(&rest[..open]);
        match rest[open + 2..].find("*/") {
            Some(close) => rest = &rest[open + 2 + close + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// A C field declaration's name: `WeaveNamed* outputs` names `outputs`, and a
/// callback `void (*status)(void* ctx, WeaveBytes text)` names `status`.
fn field_name(declaration: &str) -> String {
    if let Some(open) = declaration.find("(*") {
        let rest = &declaration[open + 2..];
        let close = rest.find(')').expect("a function pointer closes");
        return rest[..close].trim().to_string();
    }
    declaration.rsplit([' ', '*']).next().unwrap_or_default().trim().to_string()
}

/// The field names of `typedef struct <name> { ... }`, in the header's order.
fn header_fields(header: &str, name: &str) -> Vec<String> {
    let open = format!("typedef struct {name} {{");
    let start = header.find(&open).unwrap_or_else(|| panic!("weave_node.h has no `{open}`"));
    let body = &header[start + open.len()..];
    let end = body.find('}').expect("the block closes");
    without_comments(&body[..end])
        .split(';')
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(field_name)
        .collect()
}

/// Pin one `#[repr(C)]` struct to the header: the same field names in the
/// same order, each at the offset on a 64-bit C target. `offset_of!` also
/// makes this the compiler's check that every name is really a field.
macro_rules! pin_struct {
    ($header:expr, $ty:ty, $c_name:literal, [$(($f:ident, $at:expr)),+ $(,)?]) => {{
        assert_eq!(
            header_fields($header, $c_name),
            vec![$(stringify!($f)),+],
            "weave_node.h's {} fields are not {}'s", $c_name, stringify!($ty)
        );
        assert_eq!(
            vec![$((stringify!($f), std::mem::offset_of!($ty, $f))),+],
            vec![$((stringify!($f), $at)),+],
            "{}'s fields are not at the offsets weave_node.h gives them", stringify!($ty)
        );
    }};
}

#[test]
fn the_c_abi_structs_are_the_headers() {
    use std::mem::{align_of, size_of};

    use weave_protocol::abi;

    let header = header_text();

    // Rule 5 of the header: a library names the revision it was built
    // against, and the host refuses one it does not have.
    assert_eq!(
        define(&header, "WEAVE_NODE_REVISION"),
        format!("{:?}", abi::REVISION),
        "the header's revision and weave-protocol's are not the same contract"
    );

    // `WeaveValue.tag`'s values, by name.
    for (name, tag) in [
        ("WEAVE_NONE", abi::WEAVE_NONE),
        ("WEAVE_BOOL", abi::WEAVE_BOOL),
        ("WEAVE_INT", abi::WEAVE_INT),
        ("WEAVE_FLOAT", abi::WEAVE_FLOAT),
        ("WEAVE_TEXT", abi::WEAVE_TEXT),
        ("WEAVE_JSON", abi::WEAVE_JSON),
        ("WEAVE_ARRAY", abi::WEAVE_ARRAY),
    ] {
        assert_eq!(define(&header, name), format!("{tag}u"), "the header's {name} is not weave-protocol's");
    }

    pin_struct!(&header, abi::WeaveBytes, "WeaveBytes", [(ptr, 0), (len, 8)]);
    pin_struct!(
        &header,
        abi::WeaveValue,
        "WeaveValue",
        [(tag, 0), (integer, 8), (number, 16), (text, 24), (schema, 40), (array, 112),]
    );
    pin_struct!(&header, abi::WeaveNamed, "WeaveNamed", [(name, 0), (value, 16)]);
    pin_struct!(
        &header,
        abi::WeaveHost,
        "WeaveHost",
        [(ctx, 0), (status, 8), (progress, 16), (cancelled, 24), (set_state, 32),]
    );
    pin_struct!(
        &header,
        abi::WeaveHost13,
        "WeaveHost13",
        [(base, 0), (display, 40), (progress_labeled, 48), (stream, 56), (pulse, 64),]
    );
    pin_struct!(
        &header,
        abi::WeaveResult,
        "WeaveResult",
        [(ok, 0), (outputs, 8), (count, 16), (text, 24), (owner, 40),]
    );

    // The sizes those offsets add up to. Only a 64-bit C target has this
    // layout: on any other, the names and order above are still checked and
    // these numbers are not the ones C would use.
    if cfg!(target_pointer_width = "64") {
        for (what, got, want) in [
            ("WeaveBytes", size_of::<abi::WeaveBytes>(), 16),
            ("WeaveValue", size_of::<abi::WeaveValue>(), 192),
            ("WeaveNamed", size_of::<abi::WeaveNamed>(), 208),
            ("WeaveHost", size_of::<abi::WeaveHost>(), 40),
            ("WeaveHost13", size_of::<abi::WeaveHost13>(), 72),
            ("WeaveResult", size_of::<abi::WeaveResult>(), 48),
        ] {
            assert_eq!(got, want, "weave_node.h's {what} is {want} bytes, weave-protocol's is {got}");
        }
        assert_eq!(
            [
                align_of::<abi::WeaveBytes>(),
                align_of::<abi::WeaveValue>(),
                align_of::<abi::WeaveNamed>(),
                align_of::<abi::WeaveHost>(),
                align_of::<abi::WeaveHost13>(),
                align_of::<abi::WeaveResult>(),
            ],
            [8; 6],
            "every struct weave_node.h defines is 8-aligned"
        );
    }
}

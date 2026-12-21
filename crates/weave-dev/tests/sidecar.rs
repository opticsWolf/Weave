// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! M8's pinned sidecar manifest, held to its promises offline
//! (`docs/RUST_MASTER_PLAN.md` Phase 6 M8; `docs/SILK_RUST_PLAN.md` §11).
//!
//! Three layers, all without a network:
//!
//! * the embedded `packaging/sidecars.json` parses and verifies *strictly* —
//!   every row carries the digest its release publishes — and every platform
//!   the plan ships for has `llama-server`, with `okf` on the three platforms
//!   upstream publishes it for;
//! * an install from a `file://` URL, a `--source` file and a real `.tar.gz`
//!   places the binary and its sibling libraries, records a receipt, and is
//!   idempotent; a tampered archive and an unpinned row place nothing at all;
//! * `weave-dev sidecar …` answers in JSON and in exit codes: 0 for a clean
//!   report, 1 for a checksum or verification failure, 2 for a usage error.
//!
//! The fixture bytes are hashed outside this crate (`sha256sum`) and pinned
//! here, so a broken [`weave_dev::sidecar::sha256_file`] cannot agree with
//! itself and pass.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value as J, json};

use weave_dev::sidecar::{
    ArchiveFormat, DEFAULT_MANIFEST_JSON, InstallOptions, InstallReceipt, MANIFEST_FORMAT, PENDING_PIN,
    RECEIPT_FILE, SidecarEntry, SidecarError, SidecarManifest, current_platform, default_backend,
    default_install_root, discover_status, install_sidecar, parse_manifest, sha256_file, verify_manifest,
};

/// A stand-in `llama-server`, and its SHA-256 as `printf … | sha256sum` gives it.
const LLAMA_BYTES: &[u8] = b"MZ fake llama-server for weave-dev sidecar tests\n";
const LLAMA_SHA256: &str = "db72e46bd5f0c1322209ccdfcceae6f5fd46a402d778f5cb79c4915dd342660f";
/// A stand-in `okf`.
const OKF_BYTES: &[u8] = b"MZ fake okf\n";
const OKF_SHA256: &str = "52e0bff52dcee73e061ed9de4ee161cbf3aae12744aa00ed1bc73dd81563fa44";
/// A stand-in shared library shipped beside a backend binary.
const LIB_BYTES: &[u8] = b"fake ggml shared library\n";

/// A folder of this test's own, empty at the start and named for it.
fn workspace(label: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join("weave-sidecar-tests").join(format!("{label}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A `file://` URL for a local path, spelled the way a manifest would.
fn file_url(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    if text.starts_with('/') {
        format!("file://{text}")
    } else {
        // `C:/…` needs the third slash to stay a valid `file:///C:/…`.
        format!("file:///{text}")
    }
}

/// SHA-256 from outside this crate: `sha256sum`, `shasum -a 256` or `certutil`.
///
/// The fixtures are pinned to constants above; this covers archives, whose
/// bytes carry timestamps and so cannot be a constant.
fn external_sha256(path: &Path) -> String {
    /// Whether *text* is exactly 64 lowercase hex characters.
    fn is_hash(text: &str) -> bool {
        text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }
    let attempts: [(&str, &[&str]); 3] =
        [("sha256sum", &[]), ("shasum", &["-a", "256"]), ("certutil", &["-hashfile"])];
    for (program, lead) in attempts {
        let mut command = Command::new(program);
        command.args(lead).arg(path);
        if program == "certutil" {
            command.arg("SHA256");
        }
        let Ok(output) = command.output() else { continue };
        if !output.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&output.stdout).to_lowercase();
        // `sha256sum` and `shasum` print `<hex>  <path>`: the first word is the
        // hash. `certutil` prints prose around a line that is the hash, which
        // older versions space every two characters.
        for word in text.split_whitespace() {
            if is_hash(word) {
                return word.to_string();
            }
        }
        for line in text.lines() {
            let squashed: String = line.chars().filter(|c| !c.is_whitespace()).collect();
            if is_hash(&squashed) {
                return squashed;
            }
        }
    }
    panic!("no external SHA-256 tool (sha256sum, shasum or certutil) to check {}", path.display());
}

/// One manifest row, with only the fields a test cares about spelled out.
fn row(name: &str, backend: &str, platform: &str, url: &str, sha256: &str, format: &str, binary: &str) -> J {
    json!({
        "name": name,
        "release_tag": if name == "okf" { "v0.18.1" } else { "b11361" },
        "backend": backend,
        "platform": platform,
        "url": url,
        "sha256": sha256,
        "archive_format": format,
        "binary": binary,
        "install_subdir": name,
        "license": if name == "okf" { "AGPL-3.0-only" } else { "MIT" },
        "notes": "test row",
    })
}

/// A manifest of *rows*, written to *dir* and returned by path.
fn manifest_file(dir: &Path, rows: Vec<J>) -> PathBuf {
    let path = dir.join("manifest.json");
    let text =
        json!({"format": "weave-sidecar-manifest-1", "updated": "2026-12-06", "sidecars": rows}).to_string();
    fs::write(&path, text).unwrap();
    path
}

/// The status of one sidecar, or a failure naming what was looked for.
fn status_of<'a>(
    statuses: &'a [weave_dev::sidecar::SidecarStatus],
    name: &str,
) -> &'a weave_dev::sidecar::SidecarStatus {
    statuses.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("no status for {name}: {statuses:?}"))
}

/// Whether this machine already names a sidecar in its environment: Silk
/// searches that first, by design, so a suite running there does not also
/// insist its own `--dir` was the one found.
fn named_in_environment(name: &str) -> bool {
    weave_dev::sidecar::env_var_for(name).and_then(std::env::var_os).is_some_and(|value| !value.is_empty())
}

// ── 1. the embedded manifest ─────────────────────────────────────────────

#[test]
fn the_embedded_manifest_verifies_and_covers_every_platform() {
    let manifest = parse_manifest(DEFAULT_MANIFEST_JSON).expect("the embedded manifest parses");
    assert_eq!(manifest.format, MANIFEST_FORMAT);
    assert_eq!(manifest.updated, "2026-12-21");
    let report = verify_manifest(&manifest, true);
    assert!(report.ok, "the embedded manifest verifies strictly: {:?}", report.errors);
    assert_eq!(report.entries, 15, "9 llama-server rows, 3 okf rows and 3 canette rows");
    assert_eq!((report.pinned, report.pending), (15, 0), "every row is pinned: {:?}", report.errors);

    // Every backend the plan ships for, on the platform it ships on. `okf` and
    // `canette` come from one OKFgraph archive, which has no macOS x86_64
    // build upstream, so they are pinned for three platforms.
    let expected: [(&str, &[(&str, &str)]); 4] = [
        (
            "windows-x86_64",
            &[
                ("llama-server", "cuda12"),
                ("llama-server", "vulkan"),
                ("llama-server", "cpu"),
                ("okf", "cli"),
                ("canette", "cli"),
            ],
        ),
        (
            "linux-x86_64",
            &[
                ("llama-server", "cuda12"),
                ("llama-server", "vulkan"),
                ("llama-server", "cpu"),
                ("okf", "cli"),
                ("canette", "cli"),
            ],
        ),
        (
            "macos-aarch64",
            &[("llama-server", "metal"), ("llama-server", "cpu"), ("okf", "cli"), ("canette", "cli")],
        ),
        ("macos-x86_64", &[("llama-server", "cpu")]),
    ];
    for (platform, wanted) in expected {
        for (name, backend) in wanted {
            let entry = manifest
                .entry(name, backend, platform)
                .unwrap_or_else(|| panic!("{name} {backend} on {platform} is pinned"));
            assert_eq!(entry.install_subdir, *name);
            assert_eq!(entry.archive_format, ArchiveFormat::parse(entry.archive_format.as_str()).unwrap());
            assert!(
                entry.url.starts_with("https://github.com/"),
                "{} {} {}: a release URL, got {}",
                entry.name,
                entry.backend,
                entry.platform,
                entry.url
            );
            // Every row carries the digest the release publishes, and the
            // format names the asset the URL points at.
            assert!(!entry.is_pending(), "{name} {backend} {platform}: {}", entry.sha256);
            assert!(
                entry.sha256.len() == 64
                    && entry.sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                "{name} {backend} {platform}: {:?} is not 64 lowercase hex",
                entry.sha256
            );
            assert!(
                entry.url.ends_with(match entry.archive_format {
                    ArchiveFormat::Zip => ".zip",
                    ArchiveFormat::TarGz => ".tar.gz",
                    ArchiveFormat::Raw => "",
                }),
                "{name} {backend} {platform}: {} is not a {:?}",
                entry.url,
                entry.archive_format
            );
        }
        for name in ["okf", "canette"] {
            let rows = manifest.entries_for(platform).iter().filter(|e| e.name == name).count();
            assert_eq!(
                rows,
                usize::from(platform != "macos-x86_64"),
                "{platform}: one {name} row where it ships"
            );
        }
        // `canette` is pinned to the very archive `okf` is: one OKFgraph release.
        if let (Some(okf), Some(canette)) = (
            manifest.entry("okf", default_backend("okf", platform), platform),
            manifest.entry("canette", default_backend("canette", platform), platform),
        ) {
            assert_eq!(
                (&okf.url, &okf.sha256, &okf.release_tag),
                (&canette.url, &canette.sha256, &canette.release_tag)
            );
        }
    }
    // The default backend on each platform is a row that platform has, and no
    // row invents an `okf` for a platform upstream does not publish.
    for platform in ["windows-x86_64", "linux-x86_64", "macos-aarch64", "macos-x86_64"] {
        let backend = default_backend("llama-server", platform);
        assert!(manifest.entry("llama-server", backend, platform).is_some(), "{platform}: {backend}");
        if platform == "macos-x86_64" {
            assert!(manifest.entry("okf", default_backend("okf", platform), platform).is_none());
        } else {
            assert!(manifest.entry("okf", default_backend("okf", platform), platform).is_some());
        }
    }
    // And the install root is the one Silk searches (§11).
    assert!(default_install_root().ends_with(Path::new(".weave").join("silk").join("bin")));
}

// ── 2. verification ──────────────────────────────────────────────────────

#[test]
fn strict_verification_flags_unpinned_rows_and_a_pinned_manifest_passes() {
    // The embedded manifest is fully pinned, so the release gate is clean.
    let embedded = parse_manifest(DEFAULT_MANIFEST_JSON).unwrap();
    let strict = verify_manifest(&embedded, true);
    assert!(strict.ok, "the embedded manifest passes strict verification: {:?}", strict.errors);
    assert_eq!((strict.entries, strict.pinned, strict.pending), (15, 15, 0));
    assert!(strict.errors.is_empty(), "{:?}", strict.errors);

    // The safety invariant keeps a manifest of its own, so it stays covered
    // now that every checked-in row is pinned: a PENDING_PIN row is an error
    // under `--strict`, and an install of it is refused before anything is
    // fetched or written.
    let dir = workspace("strict-pending");
    let unpinned_path = manifest_file(
        &dir,
        vec![row("okf", "cli", "linux-x86_64", "file:///nowhere/okf.tar.gz", PENDING_PIN, "tar.gz", "okf")],
    );
    let unpinned = parse_manifest(&fs::read_to_string(&unpinned_path).unwrap()).unwrap();
    let strict = verify_manifest(&unpinned, true);
    assert!(!strict.ok, "strict verification fails on a PENDING_PIN row");
    assert_eq!((strict.pinned, strict.pending), (0, 1));
    assert_eq!(strict.errors.len(), 1, "{:?}", strict.errors);
    assert!(strict.errors[0].contains(PENDING_PIN), "{:?}", strict.errors);
    // Plain verification reports the row and still passes: `list` and `status`
    // stay usable while a pin is being hunted down.
    let loose = verify_manifest(&unpinned, false);
    assert!(loose.ok, "{:?}", loose.errors);
    assert_eq!((loose.pinned, loose.pending), (0, 1));

    let install_root = dir.join("never");
    let error = install_sidecar(&InstallOptions {
        name: "okf".into(),
        platform: Some("linux-x86_64".into()),
        dir: Some(install_root.clone()),
        manifest: Some(unpinned_path),
        ..InstallOptions::default()
    })
    .unwrap_err();
    assert!(matches!(error, SidecarError::Unpinned { .. }), "{error:?}");
    assert!(!install_root.exists(), "an unpinned row places nothing");
    let _ = fs::remove_dir_all(&dir);

    // A manifest with a real 64-hex pin passes strict verification.
    let pinned = json!({
        "format": MANIFEST_FORMAT,
        "updated": "2026-12-06",
        "sidecars": [row("llama-server", "cpu", "linux-x86_64", "https://example.com/x.tar.gz", LLAMA_SHA256, "tar.gz", "llama-server")],
    })
    .to_string();
    let manifest = parse_manifest(&pinned).unwrap();
    let report = verify_manifest(&manifest, true);
    assert!(report.ok, "{:?}", report.errors);
    assert_eq!((report.pinned, report.pending), (1, 0));

    // Integrity: a duplicate row, a short checksum, an uppercase one, a URL
    // with no scheme and a traversal in the install folder are all errors.
    let broken = json!({
        "format": MANIFEST_FORMAT,
        "updated": "2026-12-06",
        "sidecars": [
            row("llama-server", "cpu", "linux-x86_64", "https://example.com/a.zip", LLAMA_SHA256, "zip", "llama-server"),
            row("llama-server", "cpu", "linux-x86_64", "https://example.com/b.zip", OKF_SHA256, "zip", "llama-server"),
            row("okf", "cli", "linux-x86_64", "ftp://example.com/okf.tar.gz", "abc", "tar.gz", "okf"),
            row("okf", "gpu", "windows-x86_64", "https://example.com/okf.zip", LLAMA_SHA256.to_uppercase().as_str(), "zip", "okf"),
        ],
    })
    .to_string();
    let mut manifest = parse_manifest(&broken).unwrap();
    manifest.sidecars[0].install_subdir = "../escape".into();
    let report = verify_manifest(&manifest, false);
    assert!(!report.ok);
    let errors = report.errors.join("\n");
    for needle in ["duplicate", "is not 64 lowercase hex", "url scheme", "must be one folder name"] {
        assert!(errors.contains(needle), "expected {needle:?} in:\n{errors}");
    }

    // An archive format the schema does not have, and a foreign schema, cannot
    // be read at all: the manifest is the file this build understands, or it
    // is not usable.
    let unknown_format = json!({
        "format": MANIFEST_FORMAT,
        "updated": "2026-12-06",
        "sidecars": [row("okf", "cli", "linux-x86_64", "https://example.com/x.rar", OKF_SHA256, "rar", "okf")],
    })
    .to_string();
    let error = parse_manifest(&unknown_format).unwrap_err();
    assert!(error.contains("unknown variant"), "{error}");
    assert!(
        parse_manifest(r#"{"format": "weave-sidecar-manifest-0", "updated": "x", "sidecars": []}"#)
            .unwrap_err()
            .contains("this build reads")
    );
}

// ── 3. a raw install, and running it again ───────────────────────────────

#[test]
fn a_raw_file_install_places_the_binary_records_a_receipt_and_is_idempotent() {
    let dir = workspace("raw");
    let source = dir.join("llama-server.exe");
    fs::write(&source, LLAMA_BYTES).unwrap();
    let manifest_path = manifest_file(
        &dir,
        vec![row(
            "llama-server",
            "vulkan",
            "windows-x86_64",
            &file_url(&source),
            LLAMA_SHA256,
            "raw",
            "llama-server.exe",
        )],
    );
    let install_root = dir.join("install");
    // No backend: the platform's default (`vulkan` on Windows x86_64) is taken.
    let opts = InstallOptions {
        name: "llama-server".into(),
        platform: Some("windows-x86_64".into()),
        dir: Some(install_root.clone()),
        manifest: Some(manifest_path.clone()),
        ..InstallOptions::default()
    };

    let receipts = install_sidecar(&opts).expect("a pinned raw binary installs");
    assert_eq!(receipts.len(), 1);
    let receipt = &receipts[0];
    let installed = install_root.join("llama-server").join("llama-server.exe");
    assert_eq!(receipt.binary_path, installed);
    assert_eq!(receipt.backend, "vulkan");
    assert_eq!(receipt.archive_sha256, LLAMA_SHA256);
    assert_eq!(receipt.binary_sha256, LLAMA_SHA256);
    assert_eq!(fs::read(&installed).unwrap(), LLAMA_BYTES);

    // The receipt is beside the binary, readable, and agrees with the file.
    let receipt_path = install_root.join("llama-server").join(RECEIPT_FILE);
    let written: InstallReceipt =
        serde_json::from_str(&fs::read_to_string(&receipt_path).expect("a receipt is written")).unwrap();
    assert_eq!(written, *receipt);
    assert_eq!(sha256_file(&installed).unwrap(), LLAMA_SHA256);

    // And discovery finds it, verified, in the folder it was asked about.
    let manifest = parse_manifest(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
    let statuses = discover_status(&manifest, Some(&install_root), "windows-x86_64");
    let status = status_of(&statuses, "llama-server");
    assert!(status.installed, "{status:?}");
    if !named_in_environment("llama-server") {
        assert_eq!(status.found_by.as_deref(), Some("dir"), "{status:?}");
        assert_eq!(status.path.as_deref(), Some(installed.as_path()));
        assert!(status.verified, "the receipt's hash matches the file: {status:?}");
        assert_eq!(status.expected_sha256.as_deref(), Some(LLAMA_SHA256));
        assert_eq!(status.actual_sha256.as_deref(), Some(LLAMA_SHA256));
    }
    // `okf` is not pinned by this manifest, so only a real install of it on
    // this machine would be reported: nothing to assert about it here.

    // A sidecar put there by hand — no receipt — is found and reported, but
    // not trusted: nothing vouches for its bytes.
    let stray = install_root.join("okf").join("okf.exe");
    fs::create_dir_all(stray.parent().unwrap()).unwrap();
    fs::write(&stray, OKF_BYTES).unwrap();
    let statuses = discover_status(&manifest, Some(&install_root), "windows-x86_64");
    let okf = status_of(&statuses, "okf");
    assert!(okf.installed, "{okf:?}");
    if !named_in_environment("okf") {
        assert_eq!(okf.path.as_deref(), Some(stray.as_path()));
        assert!(!okf.verified, "no receipt means no verification: {okf:?}");
        assert!(okf.receipt.is_none());
        assert!(okf.notes.iter().any(|n| n.contains(RECEIPT_FILE)), "{okf:?}");
    }

    // Running it again without --force downloads nothing: the source is gone
    // and the request still answers with the receipt it found.
    let again = InstallOptions { source: Some(dir.join("gone.bin")), ..opts.clone() };
    assert_eq!(install_sidecar(&again).unwrap(), receipts);
    // With --force it does fetch again, and fails loudly because it is gone.
    let forced = InstallOptions { force: true, ..again.clone() };
    match install_sidecar(&forced) {
        Err(SidecarError::Download { .. }) => {}
        other => panic!("--force re-reads the source: {other:?}"),
    }

    // `--source` takes the bytes from a file instead of the entry's URL.
    let other = dir.join("second");
    let by_source = InstallOptions { dir: Some(other.clone()), source: Some(source.clone()), ..opts.clone() };
    let receipts = install_sidecar(&by_source).unwrap();
    assert_eq!(receipts[0].binary_path, other.join("llama-server").join("llama-server.exe"));
    assert_eq!(fs::read(receipts[0].binary_path.as_path()).unwrap(), LLAMA_BYTES);
    let _ = fs::remove_dir_all(&dir);
}

// ── 4. an archive install ────────────────────────────────────────────────

#[test]
fn a_tar_gz_install_extracts_the_nested_binary_and_its_libraries() {
    let dir = workspace("tar");
    // A release-like layout: the binary lives two folders down, beside the
    // backend's shared libraries, with a same-named decoy deeper still.
    let staged = dir.join("staged");
    let bin = staged.join("llama-b11361").join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("llama-server"), LLAMA_BYTES).unwrap();
    fs::write(bin.join("libggml.so.0"), LIB_BYTES).unwrap();
    fs::write(bin.join("ggml.dll"), LIB_BYTES).unwrap();
    fs::write(bin.join("README.md"), b"not a sidecar").unwrap();
    let decoy = staged.join("llama-b11361").join("elsewhere").join("deeper");
    fs::create_dir_all(&decoy).unwrap();
    fs::write(decoy.join("llama-server"), b"the wrong llama-server").unwrap();

    let archive = dir.join("llama-server.tar.gz");
    let status = Command::new("tar")
        .current_dir(&staged)
        .args(["-czf", archive.to_string_lossy().as_ref(), "."])
        .status()
        .expect("tar is how a release is unpacked, so the test needs it");
    assert!(status.success(), "tar -czf failed");
    let archive_sha256 = external_sha256(&archive);

    let manifest_path = manifest_file(
        &dir,
        vec![row(
            "llama-server",
            "vulkan",
            "linux-x86_64",
            &file_url(&archive),
            &archive_sha256,
            "tar.gz",
            "llama-server",
        )],
    );
    let install_root = dir.join("install");
    let receipts = install_sidecar(&InstallOptions {
        name: "llama-server".into(),
        backend: Some("vulkan".into()),
        platform: Some("linux-x86_64".into()),
        dir: Some(install_root.clone()),
        manifest: Some(manifest_path),
        ..InstallOptions::default()
    })
    .expect("a pinned archive installs");

    let receipt = &receipts[0];
    let placed = install_root.join("llama-server");
    // The shallowest match wins, and the libraries beside it come along.
    assert_eq!(fs::read(placed.join("llama-server")).unwrap(), LLAMA_BYTES);
    assert_eq!(fs::read(placed.join("libggml.so.0")).unwrap(), LIB_BYTES);
    assert_eq!(fs::read(placed.join("ggml.dll")).unwrap(), LIB_BYTES);
    assert!(!placed.join("README.md").exists(), "only the binary and its libraries are placed");
    assert_eq!(receipt.archive_sha256, archive_sha256);
    assert_eq!(receipt.binary_sha256, LLAMA_SHA256, "the hash of the file actually placed");
    assert_eq!(sha256_file(&placed.join("llama-server")).unwrap(), LLAMA_SHA256);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(placed.join("llama-server")).unwrap().permissions().mode();
        assert_ne!(mode & 0o111, 0, "an installed binary is executable: {mode:o}");
    }
    let _ = fs::remove_dir_all(&dir);
}

// ── 5. a tampered download ───────────────────────────────────────────────

#[test]
fn a_checksum_mismatch_fails_loudly_and_installs_nothing() {
    let dir = workspace("tamper");
    let archive = dir.join("llama-server.tar.gz");
    let staged = dir.join("staged");
    fs::create_dir_all(&staged).unwrap();
    fs::write(staged.join("llama-server"), LLAMA_BYTES).unwrap();
    let status = Command::new("tar")
        .current_dir(&staged)
        .args(["-czf", archive.to_string_lossy().as_ref(), "llama-server"])
        .status()
        .expect("tar is available");
    assert!(status.success());
    let pinned = external_sha256(&archive);

    let manifest_path = manifest_file(
        &dir,
        vec![row(
            "llama-server",
            "cpu",
            "linux-x86_64",
            &file_url(&archive),
            &pinned,
            "tar.gz",
            "llama-server",
        )],
    );
    // Tamper after the manifest was pinned: the archive is no longer the one
    // the checksum vouches for.
    let mut tampered = fs::read(&archive).unwrap();
    let last = tampered.len() - 1;
    tampered[last] ^= 0xff;
    fs::write(&archive, &tampered).unwrap();
    let actual = external_sha256(&archive);
    assert_ne!(actual, pinned);

    let install_root = dir.join("install");
    let opts = InstallOptions {
        name: "llama-server".into(),
        backend: Some("cpu".into()),
        platform: Some("linux-x86_64".into()),
        dir: Some(install_root.clone()),
        manifest: Some(manifest_path.clone()),
        ..InstallOptions::default()
    };
    match install_sidecar(&opts) {
        Err(SidecarError::ChecksumMismatch { expected, actual: got }) => {
            assert_eq!(expected, pinned);
            assert_eq!(got, actual);
        }
        other => panic!("a tampered archive is a ChecksumMismatch: {other:?}"),
    }
    // Zero installed binary: not the target folder, and not the install root.
    assert!(!install_root.join("llama-server").join("llama-server").exists());
    assert!(!install_root.exists(), "nothing is written before the hash matches");

    // A manifest that simply pins the wrong hash is refused the same way, and
    // the honest manifest still installs: a mismatch does not poison what was
    // already there.
    let wrong = "0".repeat(64);
    let wrong_manifest = manifest_file(
        &dir,
        vec![row(
            "llama-server",
            "cpu",
            "linux-x86_64",
            &file_url(&archive),
            &wrong,
            "tar.gz",
            "llama-server",
        )],
    );
    let refused = InstallOptions { manifest: Some(wrong_manifest), ..opts.clone() };
    assert!(matches!(install_sidecar(&refused), Err(SidecarError::ChecksumMismatch { .. })));
    assert!(!install_root.exists());
    let _ = fs::remove_dir_all(&dir);
}

// ── 6. an unpinned row ───────────────────────────────────────────────────

#[test]
fn an_unpinned_row_is_refused_before_anything_is_fetched() {
    let dir = workspace("pending");
    // The URL does not exist: if the refusal were late, this would be a
    // download error instead.
    let manifest_path = manifest_file(
        &dir,
        vec![row("okf", "cli", "linux-x86_64", "file:///nowhere/okf.tar.gz", PENDING_PIN, "tar.gz", "okf")],
    );
    let install_root = dir.join("install");
    let error = install_sidecar(&InstallOptions {
        name: "okf".into(),
        platform: Some("linux-x86_64".into()),
        dir: Some(install_root.clone()),
        manifest: Some(manifest_path),
        ..InstallOptions::default()
    })
    .unwrap_err();
    assert!(matches!(error, SidecarError::Unpinned { .. }), "{error:?}");
    let message = error.to_string();
    assert!(message.contains(PENDING_PIN), "{message}");
    assert!(message.contains("supply a pinned manifest via --manifest"), "{message}");
    assert_eq!(
        message,
        "sidecar checksum is unpinned (PENDING_PIN); supply a pinned manifest via --manifest or update packaging/sidecars.json"
    );
    assert!(!install_root.exists(), "a refusal makes no folders");

    // `all` refuses too, and refuses before installing the rows that are pinned.
    let pinned = manifest_file(
        &dir,
        vec![
            row(
                "llama-server",
                "vulkan",
                "linux-x86_64",
                "file:///nowhere/llama.tar.gz",
                LLAMA_SHA256,
                "tar.gz",
                "llama-server",
            ),
            row("okf", "cli", "linux-x86_64", "file:///nowhere/okf.tar.gz", PENDING_PIN, "tar.gz", "okf"),
        ],
    );
    let error = install_sidecar(&InstallOptions {
        name: "all".into(),
        platform: Some("linux-x86_64".into()),
        dir: Some(install_root.clone()),
        manifest: Some(pinned),
        ..InstallOptions::default()
    })
    .unwrap_err();
    assert!(matches!(error, SidecarError::Unpinned { .. }), "{error:?}");
    assert!(!install_root.exists());
    let _ = fs::remove_dir_all(&dir);
}

// ── 7. the command line ──────────────────────────────────────────────────

/// Run `weave-dev` with *args* and report its status and both streams.
///
/// A sidecar's environment variables are cleared so a machine that names one
/// does not change what the command under test reports.
fn weave_dev(args: &[&str]) -> (i32, String, String) {
    weave_dev_with(&[], args)
}

/// The same, with *env* set for the child: an empty home and `PATH` make
/// [`discover_status`] deterministic on a machine that has sidecars installed.
fn weave_dev_with(env: &[(&str, &Path)], args: &[&str]) -> (i32, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_weave-dev"));
    command.args(args);
    for (name, value) in env {
        command.env(name, value);
    }
    for variable in ["SILK_LLAMA_SERVER", "SILK_ONNX_SERVE", "SILK_OKF"] {
        command.env_remove(variable);
    }
    let output = command.output().expect("the test binary is beside this test");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn the_cli_lists_verifies_and_reports_status_in_json() {
    // `--help` is a success, and names the command it is about.
    let (code, stdout, _) = weave_dev(&["sidecar", "--help"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("sidecar install <llama-server|okf|all>"), "{stdout}");

    let (code, stdout, stderr) = weave_dev(&["sidecar", "list", "--platform", "windows-x86_64", "--json"]);
    assert_eq!(code, 0, "{stderr}");
    let listed: J = serde_json::from_str(&stdout).expect("list --json is JSON");
    assert_eq!(listed["format"], MANIFEST_FORMAT);
    assert_eq!(listed["platform"], "windows-x86_64");
    assert_eq!(listed["manifest"], "embedded");
    let entries = listed["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 5, "cuda12, vulkan, cpu, okf and canette: {listed}");
    assert!(entries.iter().all(|e| e["platform"] == "windows-x86_64"));
    // Every row is the released archive's digest, never a made-up hash.
    assert!(
        entries.iter().all(|e| {
            let sha = e["sha256"].as_str().unwrap();
            sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }),
        "{listed}"
    );

    let (code, stdout, _) = weave_dev(&["sidecar", "verify", "--json"]);
    assert_eq!(code, 0);
    let verified: J = serde_json::from_str(&stdout).unwrap();
    assert_eq!(verified["ok"], true);
    assert_eq!(verified["entries"], 15);
    assert_eq!(verified["pinned"], 15);
    assert_eq!(verified["pending"], 0);
    assert_eq!(verified["strict"], false);

    // The embedded manifest is pinned, so `--strict` — the gate a release
    // blocks a bundle on — exits 0.
    let (code, stdout, stderr) = weave_dev(&["sidecar", "verify", "--strict", "--json"]);
    assert_eq!(code, 0, "{stderr}");
    let strict: J = serde_json::from_str(&stdout).unwrap();
    assert_eq!(strict["ok"], true);
    assert_eq!(strict["pinned"], 15);
    assert_eq!(strict["pending"], 0);
    assert_eq!(strict["strict"], true);
    assert_eq!(strict["errors"].as_array().unwrap().len(), 0, "{strict}");

    // A manifest of our own holds the strict failure to a PENDING_PIN row:
    // exit 1 naming the row, while plain verification reports it and exits 0.
    let unpinned_dir = workspace("cli-strict-pending");
    let unpinned = manifest_file(
        &unpinned_dir,
        vec![row("okf", "cli", "linux-x86_64", "file:///nowhere/okf.tar.gz", PENDING_PIN, "tar.gz", "okf")],
    );
    let (code, stdout, _) = weave_dev(&[
        "sidecar",
        "verify",
        "--strict",
        "--manifest",
        unpinned.to_string_lossy().as_ref(),
        "--json",
    ]);
    assert_eq!(code, 1, "a PENDING_PIN row fails strict verification");
    let strict: J = serde_json::from_str(&stdout).unwrap();
    assert_eq!(strict["ok"], false);
    assert_eq!(strict["pinned"], 0);
    assert_eq!(strict["pending"], 1);
    assert!(
        strict["errors"].as_array().unwrap().iter().all(|e| e.as_str().unwrap().contains(PENDING_PIN)),
        "{strict}"
    );
    let (code, stdout, _) =
        weave_dev(&["sidecar", "verify", "--manifest", unpinned.to_string_lossy().as_ref(), "--json"]);
    assert_eq!(code, 0, "plain verification reports the pending row and passes");
    let loose: J = serde_json::from_str(&stdout).unwrap();
    assert_eq!(loose["ok"], true);
    assert_eq!(loose["pinned"], 0);
    assert_eq!(loose["pending"], 1);
    let _ = fs::remove_dir_all(&unpinned_dir);

    let dir = workspace("cli-status");
    // An empty home and PATH: nothing is installed anywhere this can see.
    let home = workspace("cli-home");
    let (code, stdout, stderr) = weave_dev_with(
        &[("HOME", &home), ("USERPROFILE", &home), ("PATH", &home)],
        &["sidecar", "status", "--dir", dir.to_string_lossy().as_ref(), "--json"],
    );
    assert_eq!(code, 0, "{stderr}");
    let status: J = serde_json::from_str(&stdout).unwrap();
    assert_eq!(status["format"], "weave-sidecar-status-1");
    assert_eq!(status["platform"], current_platform());
    assert_eq!(status["ok"], true, "an empty folder is not a verification failure");
    let names: Vec<&str> =
        status["sidecars"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"llama-server") && names.contains(&"okf"), "{names:?}");
    let llama = status["sidecars"].as_array().unwrap().iter().find(|s| s["name"] == "llama-server").unwrap();
    assert_eq!(llama["installed"], false);
    assert_eq!(llama["verified"], false);
    assert!(llama["path"].is_null());
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn the_cli_installs_from_a_pinned_manifest_and_holds_its_exit_codes() {
    let dir = workspace("cli-install");
    let source = dir.join("llama-server.exe");
    fs::write(&source, LLAMA_BYTES).unwrap();
    let manifest_path = manifest_file(
        &dir,
        vec![row(
            "llama-server",
            "vulkan",
            "windows-x86_64",
            &file_url(&source),
            LLAMA_SHA256,
            "raw",
            "llama-server.exe",
        )],
    );
    let install_root = dir.join("install");
    let (code, stdout, stderr) = weave_dev(&[
        "sidecar",
        "install",
        "llama-server",
        "--backend",
        "vulkan",
        "--platform",
        "windows-x86_64",
        "--dir",
        install_root.to_string_lossy().as_ref(),
        "--manifest",
        manifest_path.to_string_lossy().as_ref(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let installed: J = serde_json::from_str(&stdout).expect("install --json is JSON");
    assert_eq!(installed["format"], "weave-sidecar-install-1");
    let receipt = &installed["installed"][0];
    assert_eq!(receipt["name"], "llama-server");
    assert_eq!(receipt["backend"], "vulkan");
    assert_eq!(receipt["archive_sha256"], LLAMA_SHA256);
    assert_eq!(receipt["binary_sha256"], LLAMA_SHA256);
    let placed = install_root.join("llama-server").join("llama-server.exe");
    assert_eq!(fs::read(&placed).unwrap(), LLAMA_BYTES);
    assert!(install_root.join("llama-server").join(RECEIPT_FILE).is_file());

    // The same install again is a no-op that still answers 0 with the receipt.
    let (code, stdout, _) = weave_dev(&[
        "sidecar",
        "install",
        "llama-server",
        "--backend",
        "vulkan",
        "--platform",
        "windows-x86_64",
        "--dir",
        install_root.to_string_lossy().as_ref(),
        "--manifest",
        manifest_path.to_string_lossy().as_ref(),
        "--json",
    ]);
    assert_eq!(code, 0);
    assert_eq!(serde_json::from_str::<J>(&stdout).unwrap()["installed"][0]["binary_sha256"], LLAMA_SHA256);

    // Bytes that no longer match the receipt are a verification failure: exit
    // 1 from `status`, `verified: false` in its report.
    fs::write(&placed, b"someone replaced the binary").unwrap();
    let (code, stdout, stderr) = weave_dev(&[
        "sidecar",
        "status",
        "--dir",
        install_root.to_string_lossy().as_ref(),
        "--manifest",
        manifest_path.to_string_lossy().as_ref(),
        "--platform",
        "windows-x86_64",
        "--json",
    ]);
    assert_eq!(code, 1, "a mismatch is exit 1: {stderr}");
    let status: J = serde_json::from_str(&stdout).unwrap();
    assert_eq!(status["ok"], false);
    let llama = status["sidecars"].as_array().unwrap().iter().find(|s| s["name"] == "llama-server").unwrap();
    assert_eq!(llama["installed"], true);
    assert_eq!(llama["verified"], false);
    // Installing again without --force repairs it rather than trusting it.
    let (code, _, stderr) = weave_dev(&[
        "sidecar",
        "install",
        "llama-server",
        "--backend",
        "vulkan",
        "--platform",
        "windows-x86_64",
        "--dir",
        install_root.to_string_lossy().as_ref(),
        "--manifest",
        manifest_path.to_string_lossy().as_ref(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(fs::read(&placed).unwrap(), LLAMA_BYTES, "the pinned bytes are back");

    // An unpinned row is refused before anything is fetched: exit 1, with the
    // actionable message, and nothing created. The embedded manifest is fully
    // pinned, so the row comes from a manifest of this test's own.
    let empty = dir.join("never");
    let unpinned_dir = dir.join("unpinned");
    fs::create_dir_all(&unpinned_dir).unwrap();
    let unpinned = manifest_file(
        &unpinned_dir,
        vec![row(
            "llama-server",
            "vulkan",
            "windows-x86_64",
            "file:///nowhere/llama.zip",
            PENDING_PIN,
            "zip",
            "llama-server.exe",
        )],
    );
    let (code, _, stderr) = weave_dev(&[
        "sidecar",
        "install",
        "llama-server",
        "--dir",
        empty.to_string_lossy().as_ref(),
        "--platform",
        "windows-x86_64",
        "--manifest",
        unpinned.to_string_lossy().as_ref(),
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(
        stderr.contains("unpinned (PENDING_PIN)")
            && stderr.contains("supply a pinned manifest via --manifest"),
        "{stderr}"
    );
    assert!(!empty.exists());

    // `install all` takes every sidecar the manifest pins for the platform.
    let okf_source = dir.join("okf.exe");
    fs::write(&okf_source, OKF_BYTES).unwrap();
    let both = manifest_file(
        &dir,
        vec![
            row(
                "llama-server",
                "vulkan",
                "windows-x86_64",
                &file_url(&source),
                LLAMA_SHA256,
                "raw",
                "llama-server.exe",
            ),
            row("okf", "cli", "windows-x86_64", &file_url(&okf_source), OKF_SHA256, "raw", "okf.exe"),
        ],
    );
    let all_root = dir.join("all");
    let (code, stdout, stderr) = weave_dev(&[
        "sidecar",
        "install",
        "all",
        "--platform",
        "windows-x86_64",
        "--dir",
        all_root.to_string_lossy().as_ref(),
        "--manifest",
        both.to_string_lossy().as_ref(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let installed: J = serde_json::from_str(&stdout).unwrap();
    assert_eq!(installed["installed"].as_array().unwrap().len(), 2, "{installed}");
    assert_eq!(fs::read(all_root.join("okf").join("okf.exe")).unwrap(), OKF_BYTES);
    assert_eq!(fs::read(all_root.join("llama-server").join("llama-server.exe")).unwrap(), LLAMA_BYTES);

    // Usage errors are 2: no subcommand, an unknown one, an unknown sidecar, an
    // unknown backend, a missing positional and an unreadable manifest.
    let unreadable = dir.join("nope.json");
    for args in [
        vec!["sidecar"],
        vec!["sidecar", "bogus"],
        vec!["sidecar", "install", "llamaaa"],
        vec!["sidecar", "install", "llama-server", "--backend", "quantum"],
        vec!["sidecar", "install"],
        vec!["sidecar", "list", "--manifest", unreadable.to_string_lossy().as_ref()],
        vec!["sidecar", "verify", "--bogus"],
    ] {
        let (code, _, stderr) = weave_dev(&args);
        assert_eq!(code, 2, "{args:?} is a usage error, not {code}: {stderr}");
    }
    // A manifest that parses but does not name the sidecar is 2 as well.
    let only_okf = manifest_file(
        &dir,
        vec![row("okf", "cli", "windows-x86_64", &file_url(&source), OKF_SHA256, "raw", "okf.exe")],
    );
    let (code, _, stderr) = weave_dev(&[
        "sidecar",
        "install",
        "llama-server",
        "--manifest",
        only_okf.to_string_lossy().as_ref(),
        "--dir",
        empty.to_string_lossy().as_ref(),
    ]);
    assert_eq!(code, 2, "{stderr}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sidecar_entries_and_manifests_round_trip_through_json() {
    // The public types are what a caller parses and what `--json` prints, so a
    // round trip is part of the contract.
    let manifest: SidecarManifest = parse_manifest(DEFAULT_MANIFEST_JSON).unwrap();
    let text = serde_json::to_string(&manifest).unwrap();
    let back: SidecarManifest = serde_json::from_str(&text).unwrap();
    assert_eq!(back, manifest);
    let entry: &SidecarEntry = &manifest.sidecars[0];
    let entry_text = serde_json::to_string(entry).unwrap();
    assert_eq!(serde_json::from_str::<SidecarEntry>(&entry_text).unwrap(), *entry);
    assert_eq!(manifest.names(), vec!["llama-server", "okf", "canette"]);
}

// ── 8. a row that names a path ───────────────────────────────────────────

#[test]
fn a_row_naming_a_path_outside_the_install_root_is_refused() {
    let dir = workspace("traversal");
    let manifest_path = manifest_file(
        &dir,
        vec![row("okf", "cli", "linux-x86_64", "file:///nowhere/okf.bin", OKF_SHA256, "raw", "okf")],
    );
    let install_root = dir.join("install");
    let mut manifest: J = serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();

    // `install_subdir` is one folder under the root, never `../../…`.
    manifest["sidecars"][0]["install_subdir"] = json!("../escape");
    fs::write(&manifest_path, manifest.to_string()).unwrap();
    let error = install_sidecar(&InstallOptions {
        name: "okf".into(),
        platform: Some("linux-x86_64".into()),
        dir: Some(install_root.clone()),
        manifest: Some(manifest_path.clone()),
        ..InstallOptions::default()
    })
    .unwrap_err();
    assert!(error.is_usage(), "a bad manifest row is the caller's mistake: {error:?}");
    assert!(matches!(&error, SidecarError::UnsafeEntry { field: "install_subdir", .. }), "{error:?}");
    assert!(error.to_string().contains("must be one plain name"), "{error}");
    assert!(!install_root.exists());

    // The binary's name is a file name too.
    manifest["sidecars"][0]["install_subdir"] = json!("okf");
    manifest["sidecars"][0]["binary"] = json!("../../okf");
    fs::write(&manifest_path, manifest.to_string()).unwrap();
    let error = install_sidecar(&InstallOptions {
        name: "okf".into(),
        platform: Some("linux-x86_64".into()),
        dir: Some(install_root.clone()),
        manifest: Some(manifest_path),
        ..InstallOptions::default()
    })
    .unwrap_err();
    assert!(matches!(&error, SidecarError::UnsafeEntry { field: "binary", .. }), "{error:?}");
    assert!(!install_root.exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn backend_auto_install_all_gpu_and_malformed_sha256_are_handled_cleanly() {
    let dir = workspace("auto-and-malformed");
    let llama_src = dir.join("llama.bin");
    let okf_src = dir.join("okf.bin");
    fs::write(&llama_src, b"llama-cuda12-bytes").unwrap();
    fs::write(&okf_src, b"okf-cli-bytes").unwrap();
    let llama_sha = sha256_file(&llama_src).unwrap();
    let okf_sha = sha256_file(&okf_src).unwrap();

    // 1. `--backend auto` resolves to the platform default (`vulkan` on linux-x86_64),
    //    and `install all --backend cuda12` installs both `llama-server (cuda12)` AND `okf (cli)`.
    let manifest_path = manifest_file(
        &dir,
        vec![
            row(
                "llama-server",
                "vulkan",
                "linux-x86_64",
                &file_url(&llama_src),
                &llama_sha,
                "raw",
                "llama-server",
            ),
            row(
                "llama-server",
                "cuda12",
                "linux-x86_64",
                &file_url(&llama_src),
                &llama_sha,
                "raw",
                "llama-server",
            ),
            row("okf", "cli", "linux-x86_64", &file_url(&okf_src), &okf_sha, "raw", "okf"),
        ],
    );
    let auto_root = dir.join("auto-install");
    let receipts = install_sidecar(&InstallOptions {
        name: "llama-server".into(),
        backend: Some("auto".into()),
        platform: Some("linux-x86_64".into()),
        dir: Some(auto_root.clone()),
        manifest: Some(manifest_path.clone()),
        ..InstallOptions::default()
    })
    .expect("--backend auto resolves to default backend");
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].backend, "vulkan");

    let all_root = dir.join("all-cuda-install");
    let receipts = install_sidecar(&InstallOptions {
        name: "all".into(),
        backend: Some("cuda12".into()),
        platform: Some("linux-x86_64".into()),
        dir: Some(all_root.clone()),
        manifest: Some(manifest_path),
        ..InstallOptions::default()
    })
    .expect("install all --backend cuda12 installs llama-server (cuda12) and okf (cli)");
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipts[0].name, "llama-server");
    assert_eq!(receipts[0].backend, "cuda12");
    assert_eq!(receipts[1].name, "okf");
    assert_eq!(receipts[1].backend, "cli");

    // 2. A malformed (non-64-hex, non-PENDING_PIN) checksum fails BEFORE touching disk.
    let bad_manifest = manifest_file(
        &dir,
        vec![row("okf", "cli", "linux-x86_64", "https://invalid.example/okf.bin", "not-a-sha", "raw", "okf")],
    );
    let bad_root = dir.join("bad-install");
    let err = install_sidecar(&InstallOptions {
        name: "okf".into(),
        platform: Some("linux-x86_64".into()),
        dir: Some(bad_root.clone()),
        manifest: Some(bad_manifest),
        ..InstallOptions::default()
    })
    .unwrap_err();
    assert!(matches!(err, SidecarError::Manifest { .. }), "{err:?}");
    assert!(!bad_root.exists());
    let _ = fs::remove_dir_all(&dir);
}

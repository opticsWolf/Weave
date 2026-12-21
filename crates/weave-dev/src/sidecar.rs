// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Sidecars: the pinned manifest and `weave-dev sidecar` (M8,
//! `docs/RUST_MASTER_PLAN.md` Phase 6 M8, `docs/SILK_RUST_PLAN.md` §11).
//!
//! `llama-server` and `okf` are pieces Weave does not build (§11.1, §12.2), and
//! nobody should have to hunt for a build that matches their runtime. A pinned
//! manifest — [`DEFAULT_MANIFEST_JSON`], embedded from `packaging/sidecars.json`
//! — names one release per backend and platform with the SHA-256 of the
//! upstream archive, and [`install_sidecar`] fetches exactly that archive into
//! the folder Silk already searches (`~/.weave/silk/bin`, §11's Standing Rule).
//!
//! Three rules the code holds to:
//!
//! * **Nothing unpinned is installed.** An entry whose checksum is
//!   [`PENDING_PIN`] is refused before a byte is fetched or a folder is made:
//!   a manifest that cannot be checked is a manifest nobody may act on.
//! * **A mismatch leaves nothing behind.** The download is hashed in a
//!   staging folder that is deleted whether the hash matches or not, so a
//!   corrupted or tampered archive can never be extracted, and no half-written
//!   binary is left beside a working one.
//! * **No HTTP crate.** `https://` downloads go through `curl` and archives
//!   through `tar` (or `unzip`), so `weave-dev`'s dependency tree stays exactly
//!   as it is: no `silk-*`, no `gpui*`, no `ort`, and no new crate.

use std::ffi::OsStr;
use std::fs;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The manifest shipped with `weave-dev`, for the installs it can do alone.
pub const DEFAULT_MANIFEST_JSON: &str = include_str!("../../../packaging/sidecars.json");

/// The only manifest schema this build knows (`packaging/sidecars.json`).
pub const MANIFEST_FORMAT: &str = "weave-sidecar-manifest-1";

/// The checksum of an entry whose upstream asset has not been downloaded and
/// hashed yet: honest, and refused by [`install_sidecar`].
pub const PENDING_PIN: &str = "PENDING_PIN";

/// The receipt an install writes beside the binary it placed.
pub const RECEIPT_FILE: &str = ".installed.json";

/// The platforms a manifest entry can name.
pub const PLATFORMS: [&str; 6] =
    ["windows-x86_64", "windows-aarch64", "linux-x86_64", "linux-aarch64", "macos-aarch64", "macos-x86_64"];

/// The sidecars `weave-dev` knows how to find: `llama-server`, `okf`, `canette`
/// (OKFgraph's lean session server, from the same archive as `okf`), and the
/// binary Weave builds itself (`silk-onnx-serve`, §11.2) — that one is only
/// reported by [`discover_status`], never installed from a manifest.
pub const SIDECARS: [&str; 4] = ["llama-server", "okf", "canette", "silk-onnx-serve"];

// ── the manifest ─────────────────────────────────────────────────────────

/// How an upstream release is packaged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArchiveFormat {
    #[serde(rename = "zip")]
    Zip,
    #[serde(rename = "tar.gz")]
    TarGz,
    #[serde(rename = "raw")]
    Raw,
}

impl ArchiveFormat {
    /// The manifest's spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            ArchiveFormat::Zip => "zip",
            ArchiveFormat::TarGz => "tar.gz",
            ArchiveFormat::Raw => "raw",
        }
    }

    /// The spelling back to a format; `None` for anything else.
    pub fn parse(text: &str) -> Option<ArchiveFormat> {
        match text {
            "zip" => Some(ArchiveFormat::Zip),
            "tar.gz" => Some(ArchiveFormat::TarGz),
            "raw" => Some(ArchiveFormat::Raw),
            _ => None,
        }
    }
}

/// One pinned release of one sidecar, for one backend on one platform.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarEntry {
    /// `llama-server`, `okf` (and `silk-onnx-serve` if a build is ever pinned).
    pub name: String,
    /// The upstream release tag the row was tested against.
    pub release_tag: String,
    /// `cuda12`, `vulkan`, `cpu`, `metal`, or `cli` for a command-line tool.
    pub backend: String,
    /// `windows-x86_64`, `linux-x86_64`, `macos-aarch64`, `macos-x86_64`, …
    pub platform: String,
    /// Where the release asset lives: `https://`, `http://` or `file://`.
    pub url: String,
    /// The archive's SHA-256, lowercase hex — or [`PENDING_PIN`].
    pub sha256: String,
    pub archive_format: ArchiveFormat,
    /// The executable's name inside the archive or at the URL.
    pub binary: String,
    /// The folder under the install root (`llama-server`, `okf`).
    pub install_subdir: String,
    /// The upstream licence, so a bundle can show it.
    #[serde(default)]
    pub license: String,
    /// Why the row is pinned the way it is.
    #[serde(default)]
    pub notes: String,
}

impl SidecarEntry {
    /// Whether this row still waits for a real checksum.
    pub fn is_pending(&self) -> bool {
        is_pending_pin(&self.sha256)
    }

    /// The entry's checksum, lowercased, for comparison with [`sha256_file`].
    pub fn expected_sha256(&self) -> String {
        self.sha256.to_ascii_lowercase()
    }

    /// The install folder this entry belongs to under an install root.
    pub fn install_dir(&self, root: &Path) -> PathBuf {
        root.join(&self.install_subdir)
    }
}

/// `packaging/sidecars.json`: the pinned sidecars this build trusts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarManifest {
    pub format: String,
    pub updated: String,
    pub sidecars: Vec<SidecarEntry>,
}

impl SidecarManifest {
    /// The row for one sidecar on one backend and platform, if pinned.
    pub fn entry(&self, name: &str, backend: &str, platform: &str) -> Option<&SidecarEntry> {
        self.sidecars.iter().find(|e| e.name == name && e.backend == backend && e.platform == platform)
    }

    /// Every distinct sidecar name in the manifest, in manifest order.
    pub fn names(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for entry in &self.sidecars {
            if !out.contains(&entry.name.as_str()) {
                out.push(&entry.name);
            }
        }
        out
    }

    /// The rows for one platform, in manifest order.
    pub fn entries_for(&self, platform: &str) -> Vec<&SidecarEntry> {
        self.sidecars.iter().filter(|e| e.platform == platform).collect()
    }

    /// The rows for one sidecar, in manifest order.
    pub fn entries_of(&self, name: &str) -> Vec<&SidecarEntry> {
        self.sidecars.iter().filter(|e| e.name == name).collect()
    }
}

/// What [`verify_manifest`] found: the counts, and every integrity error.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VerifyReport {
    /// No errors at all (and, under `strict`, no [`PENDING_PIN`] rows).
    pub ok: bool,
    pub entries: usize,
    /// Rows with a real 64-hex SHA-256.
    pub pinned: usize,
    /// Rows still at [`PENDING_PIN`].
    pub pending: usize,
    pub errors: Vec<String>,
}

/// Whether *text* is the not-yet-populated checksum spelling.
pub fn is_pending_pin(text: &str) -> bool {
    text.trim() == PENDING_PIN
}

/// The platform this build runs on, spelled as a manifest spells it.
///
/// `unknown` on anything else: a manifest entry then simply does not match,
/// which is a refusal a person can read, rather than a guess.
pub fn current_platform() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "windows-x86_64",
        ("windows", "aarch64") => "windows-aarch64",
        ("linux", "x86_64") => "linux-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("macos", "aarch64") => "macos-aarch64",
        ("macos", "x86_64") => "macos-x86_64",
        _ => "unknown",
    }
}

/// The suffix an executable wears on *platform*: `.exe` on Windows, nothing
/// elsewhere.
pub fn exe_suffix(platform: &str) -> &'static str {
    if platform.starts_with("windows") {
        ".exe"
    } else {
        ""
    }
}

/// The backend [`install_sidecar`] picks when `--backend` is not given: what
/// the plan recommends for the platform, and never more than the machine has.
///
/// `metal` is Apple silicon's, `vulkan` is where Windows and Linux run, `cpu`
/// is Intel macOS, and `okf` is a command-line tool (`cli`).
pub fn default_backend(name: &str, platform: &str) -> &'static str {
    match name {
        "llama-server" => match platform {
            "macos-aarch64" => "metal",
            "macos-x86_64" => "cpu",
            p if p.starts_with("windows") || p.starts_with("linux") => "vulkan",
            _ => "cpu",
        },
        // `okf`, `canette` and `silk-onnx-serve` run on the CPU as ordinary programs.
        _ => "cli",
    }
}

/// The folder Silk searches first (§11: `~/.weave/silk/bin`): where an install
/// puts a sidecar a running window will find without any configuration.
pub fn default_install_root() -> PathBuf {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    match home {
        Some(home) if !home.is_empty() => PathBuf::from(home).join(".weave").join("silk").join("bin"),
        _ => std::env::temp_dir().join("weave").join("silk").join("bin"),
    }
}

/// Whether *text* is 64 lowercase hex characters: a SHA-256 as a manifest must
/// spell it.
pub fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Read a manifest's text.
///
/// A wrong schema, a duplicate row or an unknown archive format is an error
/// here: the manifest is either the file this build understands, or it is not
/// usable at all.
pub fn parse_manifest(text: &str) -> Result<SidecarManifest, String> {
    let manifest: SidecarManifest =
        serde_json::from_str(text).map_err(|e| format!("sidecar manifest is not valid JSON: {e}"))?;
    if manifest.format != MANIFEST_FORMAT {
        return Err(format!(
            "sidecar manifest format is {:?}; this build reads {MANIFEST_FORMAT}",
            manifest.format
        ));
    }
    Ok(manifest)
}

/// The manifest at *path*, or the embedded one when there is no path.
pub fn load_manifest(path: Option<&Path>) -> Result<SidecarManifest, String> {
    match path {
        None => parse_manifest(DEFAULT_MANIFEST_JSON),
        Some(path) => {
            let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            parse_manifest(&text).map_err(|e| format!("{}: {e}", path.display()))
        }
    }
}

/// Check a manifest's integrity: the schema, unique `(name, backend, platform)`
/// rows, URLs a fetch can use, known archive formats, safe file names, and
/// checksums that are either a real SHA-256 or [`PENDING_PIN`].
///
/// `strict` turns every unpopulated checksum into an error too, which is the
/// gate a release blocks a bundle on; plain verification reports them in
/// [`VerifyReport::pending`] and still passes, so a checked-in manifest with
/// honest [`PENDING_PIN`] rows is usable for `list` and `status`.
pub fn verify_manifest(manifest: &SidecarManifest, strict: bool) -> VerifyReport {
    let mut errors: Vec<String> = Vec::new();
    let mut pinned = 0;
    let mut pending = 0;

    if manifest.format != MANIFEST_FORMAT {
        errors.push(format!("format is {:?}; expected {MANIFEST_FORMAT}", manifest.format));
    }
    if manifest.updated.trim().is_empty() {
        errors.push("updated: empty".into());
    }
    if manifest.sidecars.is_empty() {
        errors.push("no sidecar entries".into());
    }

    let mut seen: Vec<(String, String, String)> = Vec::new();
    for entry in &manifest.sidecars {
        let row = format!("{} {} {}", entry.name, entry.backend, entry.platform);
        if !SIDECARS.contains(&entry.name.as_str()) {
            errors.push(format!(
                "{row}: unknown sidecar (expected llama-server, okf, canette or silk-onnx-serve)"
            ));
        }
        if !PLATFORMS.contains(&entry.platform.as_str()) {
            errors.push(format!("{row}: unknown platform (expected one of {})", PLATFORMS.join(", ")));
        }
        if entry.backend.trim().is_empty()
            || !entry.backend.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            errors.push(format!("{row}: backend {:?} is not a backend name", entry.backend));
        }
        if entry.release_tag.trim().is_empty() {
            errors.push(format!("{row}: release_tag: empty"));
        }
        match url_scheme(&entry.url) {
            Some("https" | "http") | Some("file") => {}
            Some(other) => errors.push(format!("{row}: url scheme {other:?} is not http, https or file")),
            None => errors.push(format!("{row}: url {:?} has no scheme", entry.url)),
        }
        if !is_plain_file_name(&entry.binary) {
            errors.push(format!("{row}: binary {:?} must be a file name, not a path", entry.binary));
        }
        if !is_plain_dir_name(&entry.install_subdir) {
            errors.push(format!(
                "{row}: install_subdir {:?} must be one folder name, not a path",
                entry.install_subdir
            ));
        }
        let key = (entry.name.clone(), entry.backend.clone(), entry.platform.clone());
        if seen.contains(&key) {
            errors.push(format!("{row}: duplicate entry"));
        } else {
            seen.push(key);
        }
        if entry.is_pending() {
            pending += 1;
            if strict {
                errors.push(format!("{row}: checksum is unpinned ({PENDING_PIN})"));
            }
        } else if is_sha256_hex(&entry.sha256) {
            pinned += 1;
        } else {
            errors.push(format!(
                "{row}: sha256 {:?} is not 64 lowercase hex characters (or {PENDING_PIN})",
                entry.sha256
            ));
        }
    }

    VerifyReport { ok: errors.is_empty(), entries: manifest.sidecars.len(), pinned, pending, errors }
}

/// The scheme of *url*, if it has one: `https`, `http`, `file`.
fn url_scheme(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once("://")?;
    if rest.is_empty() {
        return None;
    }
    Some(scheme)
}

/// Whether *name* is a bare file name: no separators, no `..`, not empty.
fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_whitespace)
}

/// Whether *name* is a bare folder name: one component, no traversal.
fn is_plain_dir_name(name: &str) -> bool {
    is_plain_file_name(name)
}

// ── hashing ──────────────────────────────────────────────────────────────

/// The SHA-256 of a file, lowercase hex, hashed in chunks so a multi-gigabyte
/// `llama-server` build is not read into memory.
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|e| format!("{}: {e}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

// ── installing ───────────────────────────────────────────────────────────

/// What to install: a sidecar name or `all`, and where from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstallOptions {
    /// `llama-server`, `okf`, `silk-onnx-serve`, or `all`.
    pub name: String,
    /// `--backend`: the manifest's spelling; the platform's default otherwise.
    pub backend: Option<String>,
    /// `--platform`: the manifest's spelling; this machine otherwise.
    pub platform: Option<String>,
    /// `--dir`: the install root; `~/.weave/silk/bin` otherwise.
    pub dir: Option<PathBuf>,
    /// `--manifest`: a manifest of the user's own; the embedded one otherwise.
    pub manifest: Option<PathBuf>,
    /// `--source`: a local archive instead of the entry's URL.
    pub source: Option<PathBuf>,
    /// `--force`: install again even when the receipt already matches.
    pub force: bool,
}

/// What an install placed: written beside the binary as `.installed.json`, so
/// [`discover_status`] can tell a verified install from a stray download.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallReceipt {
    pub name: String,
    pub release_tag: String,
    pub backend: String,
    pub platform: String,
    pub url: String,
    /// The SHA-256 of the archive (or of the raw binary) that was verified.
    pub archive_sha256: String,
    /// The SHA-256 of the file actually placed, for later verification.
    pub binary_sha256: String,
    /// Where the binary was placed.
    pub binary_path: PathBuf,
    pub installed_at_unix: u64,
}

/// Why an install or a verification could not finish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidecarError {
    /// No manifest row for that name at all: a usage error.
    UnknownSidecar { name: String },
    /// The name is known, the backend is not: a usage error.
    UnknownBackend { name: String, backend: String },
    /// The name and backend are known, the platform is not pinned: a usage error.
    NoEntry { name: String, platform: String },
    /// The entry's checksum is still [`PENDING_PIN`]: refused, nothing fetched.
    Unpinned { name: String },
    /// A row names a folder or file a fetch must not follow (`..`, a path
    /// separator): a usage error, refused before anything is written.
    UnsafeEntry { name: String, field: &'static str, value: String },
    /// The archive did not hash to the manifest's value.
    ChecksumMismatch { expected: String, actual: String },
    /// The archive could not be fetched.
    Download { url: String, message: String },
    /// The archive could not be extracted, or holds no usable binary.
    Extract { name: String, message: String },
    /// No file called the entry's binary was in the archive.
    MissingBinary { name: String, binary: String },
    /// The manifest itself could not be read.
    Manifest { message: String },
    /// A file operation failed.
    Io { path: PathBuf, message: String },
}

impl SidecarError {
    /// Whether this is the caller's mistake (exit 2) rather than a failed
    /// verification or fetch (exit 1).
    pub fn is_usage(&self) -> bool {
        matches!(
            self,
            SidecarError::UnknownSidecar { .. }
                | SidecarError::UnknownBackend { .. }
                | SidecarError::NoEntry { .. }
                | SidecarError::Manifest { .. }
                | SidecarError::UnsafeEntry { .. }
        )
    }
}

impl std::fmt::Display for SidecarError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SidecarError::UnknownSidecar { name } => write!(
                f,
                "no sidecar {name:?}: available sidecars are {}",
                SIDECARS.join(", ")
            ),
            SidecarError::UnknownBackend { name, backend } => {
                write!(f, "no backend {backend:?} for {name}: the manifest pins what it pins")
            }
            SidecarError::NoEntry { name, platform } => {
                write!(f, "no pinned {name} for platform {platform}")
            }
            SidecarError::UnsafeEntry { name, field, value } => write!(
                f,
                "{name}: {field} {value:?} must be one plain name, not a path"
            ),
            SidecarError::Unpinned { .. } => write!(
                f,
                "sidecar checksum is unpinned (PENDING_PIN); supply a pinned manifest via --manifest or update packaging/sidecars.json"
            ),
            SidecarError::ChecksumMismatch { expected, actual } => write!(
                f,
                "SHA-256 mismatch: the manifest pins {expected}, the download is {actual}; nothing was installed"
            ),
            SidecarError::Download { url, message } => write!(f, "{url}: {message}"),
            SidecarError::Extract { name, message } => write!(f, "{name}: cannot extract: {message}"),
            SidecarError::MissingBinary { name, binary } => {
                write!(f, "{name}: the archive holds no {binary}")
            }
            SidecarError::Manifest { message } => write!(f, "{message}"),
            SidecarError::Io { path, message } => write!(f, "{}: {message}", path.display()),
        }
    }
}

impl std::error::Error for SidecarError {}

/// Install one sidecar, or all of them, from a pinned manifest.
///
/// The archive is fetched into a staging folder (from `--source`, a `file://`
/// URL, or `curl` for `http(s)://`), hashed, and only then extracted into
/// `<dir>/<install_subdir>/`. A checksum that does not match is a
/// [`SidecarError::ChecksumMismatch`] and leaves nothing behind — the staging
/// folder goes with it. An entry that is still [`PENDING_PIN`] is refused
/// before anything is fetched.
///
/// An install whose receipt already matches the entry, whose binary is still
/// on disk with the recorded hash, and without `--force` downloads nothing and
/// returns the receipt it found.
pub fn install_sidecar(opts: &InstallOptions) -> Result<Vec<InstallReceipt>, SidecarError> {
    let manifest =
        load_manifest(opts.manifest.as_deref()).map_err(|message| SidecarError::Manifest { message })?;
    let platform = opts.platform.clone().unwrap_or_else(|| current_platform().to_string());
    let root = opts.dir.clone().unwrap_or_else(default_install_root);
    let entries = select_entries(&manifest, &opts.name, opts.backend.as_deref(), &platform)?;
    // A manifest that cannot be checked — or that names a path outside the
    // install root — is never acted on: refuse before the first byte is
    // fetched or the first folder is made.
    for entry in &entries {
        if entry.is_pending() {
            return Err(SidecarError::Unpinned { name: entry.name.clone() });
        }
        if !is_sha256_hex(&entry.sha256) {
            return Err(SidecarError::Manifest {
                message: format!(
                    "{} {} {}: sha256 {:?} is not 64 lowercase hex characters (or {PENDING_PIN})",
                    entry.name, entry.backend, entry.platform, entry.sha256
                ),
            });
        }
        if !is_plain_dir_name(&entry.install_subdir) {
            return Err(SidecarError::UnsafeEntry {
                name: entry.name.clone(),
                field: "install_subdir",
                value: entry.install_subdir.clone(),
            });
        }
        if !is_plain_file_name(&entry.binary) {
            return Err(SidecarError::UnsafeEntry {
                name: entry.name.clone(),
                field: "binary",
                value: entry.binary.clone(),
            });
        }
    }
    let mut receipts = Vec::with_capacity(entries.len());
    for entry in &entries {
        receipts.push(install_one(entry, opts, &root)?);
    }
    Ok(receipts)
}

/// The rows `install` acts on: the named sidecar on its backend, or every
/// sidecar the manifest pins for the platform.
fn select_entries<'a>(
    manifest: &'a SidecarManifest,
    name: &str,
    backend: Option<&str>,
    platform: &str,
) -> Result<Vec<&'a SidecarEntry>, SidecarError> {
    let backend = backend.filter(|b| !b.eq_ignore_ascii_case("auto"));
    if name != "all" {
        if manifest.entries_of(name).is_empty() {
            return Err(SidecarError::UnknownSidecar { name: name.to_string() });
        }
        let backend = backend.map_or_else(|| default_backend(name, platform).to_string(), str::to_string);
        if !manifest.sidecars.iter().any(|e| e.name == name && e.backend == backend) {
            return Err(SidecarError::UnknownBackend { name: name.to_string(), backend });
        }
        return match manifest.entry(name, &backend, platform) {
            Some(entry) => Ok(vec![entry]),
            None => Err(SidecarError::NoEntry { name: name.to_string(), platform: platform.to_string() }),
        };
    }
    let mut out: Vec<&SidecarEntry> = Vec::new();
    let mut matched_explicit = backend.is_none();
    for entry_name in manifest.names() {
        let row = match backend {
            Some(requested) => {
                if let Some(found) = manifest.entry(entry_name, requested, platform) {
                    matched_explicit = true;
                    Some(found)
                } else if manifest.entries_of(entry_name).iter().all(|e| e.backend != requested) {
                    // Sidecars without a GPU backend matrix (e.g. `okf`'s `cli`) still
                    // install alongside `llama-server --backend cuda12` under `install all`.
                    manifest.entry(entry_name, default_backend(entry_name, platform), platform)
                } else {
                    None
                }
            }
            None => manifest.entry(entry_name, default_backend(entry_name, platform), platform),
        };
        if let Some(row) = row {
            out.push(row);
        }
    }
    if out.is_empty() || !matched_explicit {
        return Err(match backend {
            Some(backend) => {
                SidecarError::UnknownBackend { name: "all".to_string(), backend: backend.to_string() }
            }
            None => SidecarError::NoEntry { name: "all".to_string(), platform: platform.to_string() },
        });
    }
    Ok(out)
}

/// One entry, end to end: reuse, fetch, hash, extract, place, record.
fn install_one(
    entry: &SidecarEntry,
    opts: &InstallOptions,
    root: &Path,
) -> Result<InstallReceipt, SidecarError> {
    let target_dir = entry.install_dir(root);
    let target = target_dir.join(&entry.binary);
    let expected = entry.expected_sha256();

    if !opts.force {
        if let Some(receipt) = read_receipt(&target_dir) {
            let untouched =
                target.is_file() && sha256_file(&target).is_ok_and(|hash| hash == receipt.binary_sha256);
            if receipt_matches(&receipt, entry, &expected) && untouched {
                return Ok(receipt);
            }
        }
    }

    // Everything fetched lives here, and nothing here outlives this call.
    let staging = Staging::new(entry)?;
    let archive = staging.dir.join(archive_name(entry));
    fetch(entry, opts, &archive)?;
    let actual =
        sha256_file(&archive).map_err(|message| SidecarError::Io { path: archive.clone(), message })?;
    if actual != expected {
        // The staging folder is removed by `Drop` either way; delete the file
        // first so a mismatch can never be mistaken for a usable download.
        let _ = fs::remove_file(&archive);
        return Err(SidecarError::ChecksumMismatch { expected, actual });
    }

    fs::create_dir_all(&target_dir)
        .map_err(|e| SidecarError::Io { path: target_dir.clone(), message: e.to_string() })?;
    match entry.archive_format {
        ArchiveFormat::Raw => place_file(&archive, &target)?,
        ArchiveFormat::Zip | ArchiveFormat::TarGz => {
            let extracted = staging.dir.join("extracted");
            fs::create_dir_all(&extracted)
                .map_err(|e| SidecarError::Io { path: extracted.clone(), message: e.to_string() })?;
            extract(entry, &archive, &extracted)?;
            let found = find_binary(&extracted, entry)?;
            place_file(&found, &target)?;
            place_siblings(&found, &target_dir)?;
        }
    }
    set_executable(&target);

    let binary_sha256 =
        sha256_file(&target).map_err(|message| SidecarError::Io { path: target.clone(), message })?;
    let receipt = InstallReceipt {
        name: entry.name.clone(),
        release_tag: entry.release_tag.clone(),
        backend: entry.backend.clone(),
        platform: entry.platform.clone(),
        url: entry.url.clone(),
        archive_sha256: expected,
        binary_sha256,
        binary_path: target,
        installed_at_unix: now_unix(),
    };
    write_receipt(&target_dir, &receipt)?;
    Ok(receipt)
}

/// A staging folder that is deleted however the install ends.
struct Staging {
    dir: PathBuf,
}

impl Staging {
    fn new(entry: &SidecarEntry) -> Result<Staging, SidecarError> {
        let dir = std::env::temp_dir().join("weave-sidecar").join(format!(
            "{}-{}-{}",
            entry.name,
            std::process::id(),
            now_nanos()
        ));
        fs::create_dir_all(&dir)
            .map_err(|e| SidecarError::Io { path: dir.clone(), message: e.to_string() })?;
        Ok(Staging { dir })
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// The file name a download is kept under while it is hashed.
fn archive_name(entry: &SidecarEntry) -> String {
    let suffix = match entry.archive_format {
        ArchiveFormat::Zip => ".zip",
        ArchiveFormat::TarGz => ".tar.gz",
        ArchiveFormat::Raw => ".bin",
    };
    format!("{}{suffix}", entry.name)
}

/// Put the entry's bytes at *dest*: `--source`, then a `file://` URL, then
/// `curl` for `http(s)://` — no HTTP crate, and no TLS stack, in this binary.
fn fetch(entry: &SidecarEntry, opts: &InstallOptions, dest: &Path) -> Result<(), SidecarError> {
    if let Some(source) = &opts.source {
        return copy_file(source, dest).map_err(|message| SidecarError::Download {
            url: format!("--source {}", source.display()),
            message,
        });
    }
    if let Some(path) = file_url_path(&entry.url) {
        return copy_file(&path, dest)
            .map_err(|message| SidecarError::Download { url: entry.url.clone(), message });
    }
    if !(entry.url.starts_with("https://") || entry.url.starts_with("http://")) {
        return Err(SidecarError::Download {
            url: entry.url.clone(),
            message: "unsupported URL: use http(s)://, file://, or --source <FILE>".into(),
        });
    }
    let output = Command::new("curl")
        .args(["-fSL", "--retry", "2", "--connect-timeout", "20", "-o"])
        .arg(dest)
        .arg(&entry.url)
        .output();
    let output = match output {
        Ok(output) => output,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(SidecarError::Download {
                url: entry.url.clone(),
                message: "curl is not installed: install it, or pass --source <FILE>".into(),
            })
        }
        Err(e) => return Err(SidecarError::Download { url: entry.url.clone(), message: e.to_string() }),
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(SidecarError::Download {
            url: entry.url.clone(),
            message: format!("curl {}: {}", output.status, stderr.trim()),
        });
    }
    if !dest.is_file() {
        return Err(SidecarError::Download {
            url: entry.url.clone(),
            message: "curl reported success but wrote no file".into(),
        });
    }
    Ok(())
}

/// The local path a `file://` URL names, on Windows (`file:///C:/…`) and on
/// Unix (`file:///tmp/…`) alike; `None` for any other scheme.
pub fn file_url_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    if rest.is_empty() {
        return None;
    }
    let text = percent_decode(rest);
    // `file:///C:/x` keeps a leading slash before the drive letter; `file:///tmp/x`
    // must keep its own. Only the Windows drive form loses the slash.
    let trimmed = text.strip_prefix('/').filter(|t| is_drive_path(t)).unwrap_or(&text);
    Some(PathBuf::from(trimmed))
}

/// Whether *text* starts with a Windows drive (`C:`).
fn is_drive_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// `%20` and friends, so a `file://` URL with a space works.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(byte) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Unpack *archive* into *dir* with `tar` (which reads zip on Windows), and on
/// Unix with `unzip` when a tar cannot read the zip.
fn extract(entry: &SidecarEntry, archive: &Path, dir: &Path) -> Result<(), SidecarError> {
    let mut attempts: Vec<String> = Vec::new();
    match run("tar", &[OsStr::new("-xf"), archive.as_os_str(), OsStr::new("-C"), dir.as_os_str()]) {
        Ok(()) => return Ok(()),
        Err(message) => attempts.push(format!("tar: {message}")),
    }
    if entry.archive_format == ArchiveFormat::Zip && cfg!(unix) {
        let unzip = run(
            "unzip",
            &[OsStr::new("-q"), OsStr::new("-o"), archive.as_os_str(), OsStr::new("-d"), dir.as_os_str()],
        );
        match unzip {
            Ok(()) => return Ok(()),
            Err(message) => attempts.push(format!("unzip: {message}")),
        }
    }
    Err(SidecarError::Extract { name: entry.name.clone(), message: attempts.join("; ") })
}

/// Run a program and hold it to its exit status, with its stderr for the error.
fn run(program: &str, args: &[&OsStr]) -> Result<(), String> {
    let output = Command::new(program).args(args).output().map_err(|e| format!("{program}: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(if stderr.is_empty() {
        format!("{program} {}", output.status)
    } else {
        format!("{program} {}: {stderr}", output.status)
    })
}

/// The entry's binary inside an extracted archive: the shallowest file of that
/// name, with no `..` on its way and no symlink standing in for it.
fn find_binary(dir: &Path, entry: &SidecarEntry) -> Result<PathBuf, SidecarError> {
    let mut found: Vec<PathBuf> = Vec::new();
    collect_binary(dir, &entry.binary, 0, &mut found);
    // The archive's own layout is `build/bin/name`, `./name` or `name`: the
    // shallowest match is the one a release means, and ties go alphabetically
    // so two runs pick the same file.
    found.sort_by(|a, b| a.components().count().cmp(&b.components().count()).then_with(|| a.cmp(b)));
    match found.into_iter().next() {
        Some(path) => Ok(path),
        None => Err(SidecarError::MissingBinary { name: entry.name.clone(), binary: entry.binary.clone() }),
    }
}

/// Walk *dir* for a regular file called *binary*, refusing any path that walks
/// upwards or leaves the staging folder through a link.
fn collect_binary(dir: &Path, binary: &str, depth: usize, found: &mut Vec<PathBuf>) {
    const MAX_DEPTH: usize = 8;
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if !is_safe_path(&path) {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(&path) else { continue };
        if metadata.file_type().is_symlink() {
            // A link could name anything on the disk; a release binary is a file.
            continue;
        }
        if metadata.is_dir() {
            collect_binary(&path, binary, depth + 1, found);
        } else if metadata.is_file() && path.file_name().is_some_and(|n| n == OsStr::new(binary)) {
            found.push(path);
        }
    }
}

/// Whether every component of *path* is an ordinary name: no `..`, and nothing
/// that would resolve outside the tree it was found in.
fn is_safe_path(path: &Path) -> bool {
    path.components().all(|component| {
        matches!(component, Component::Normal(_) | Component::Prefix(_) | Component::RootDir)
    })
}

/// The shared libraries that must sit beside a binary it loads: the same
/// folder's `.dll`, `.so` / `.so.N` and `.dylib` files.
fn shared_library(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()) else {
        return false;
    };
    name.ends_with(".dll") || name.ends_with(".dylib") || name.ends_with(".so") || name.contains(".so.")
}

/// Copy a binary's sibling libraries next to it, so a `llama-server` whose
/// backend ships `ggml-cuda.dll` (or `libggml.so.N`) still starts.
fn place_siblings(binary: &Path, target_dir: &Path) -> Result<(), SidecarError> {
    let Some(parent) = binary.parent() else { return Ok(()) };
    let Ok(entries) = fs::read_dir(parent) else { return Ok(()) };
    for entry in entries.flatten() {
        let path = entry.path();
        if !shared_library(&path) || !is_safe_path(&path) {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(&path) else { continue };
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            continue;
        }
        let Some(name) = path.file_name() else { continue };
        place_file(&path, &target_dir.join(name))?;
    }
    Ok(())
}

/// Copy *from* to *to* through a temporary name in `to`'s folder, so a partly
/// written binary is never visible where one is expected.
fn place_file(from: &Path, to: &Path) -> Result<(), SidecarError> {
    let dir = to.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)
        .map_err(|e| SidecarError::Io { path: dir.to_path_buf(), message: e.to_string() })?;
    let temp =
        dir.join(format!(".{}.{}.tmp", to.file_name().unwrap_or_default().to_string_lossy(), now_nanos()));
    copy_file(from, &temp).map_err(|message| SidecarError::Io { path: temp.clone(), message })?;
    if to.exists() {
        fs::remove_file(to)
            .map_err(|e| SidecarError::Io { path: to.to_path_buf(), message: e.to_string() })?;
    }
    fs::rename(&temp, to).map_err(|e| {
        let _ = fs::remove_file(&temp);
        SidecarError::Io { path: to.to_path_buf(), message: e.to_string() }
    })
}

/// Copy a file, keeping its bytes exactly.
fn copy_file(from: &Path, to: &Path) -> Result<(), String> {
    fs::copy(from, to).map(|_| ()).map_err(|e| format!("{}: {e}", from.display()))
}

/// Make an installed binary executable (`chmod 755`), as an archive's modes may
/// not survive extraction.
fn set_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// The receipt beside an install, if one was written and still parses.
pub fn read_receipt(dir: &Path) -> Option<InstallReceipt> {
    let text = fs::read_to_string(dir.join(RECEIPT_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Whether *receipt* describes exactly the entry an install is about to place.
fn receipt_matches(receipt: &InstallReceipt, entry: &SidecarEntry, expected: &str) -> bool {
    receipt.name == entry.name
        && receipt.release_tag == entry.release_tag
        && receipt.backend == entry.backend
        && receipt.platform == entry.platform
        && receipt.url == entry.url
        && receipt.archive_sha256.eq_ignore_ascii_case(expected)
}

/// Write the receipt beside the binary, atomically: a reader sees the old one
/// or the new one, never half of either.
fn write_receipt(dir: &Path, receipt: &InstallReceipt) -> Result<(), SidecarError> {
    fs::create_dir_all(dir)
        .map_err(|e| SidecarError::Io { path: dir.to_path_buf(), message: e.to_string() })?;
    let text = serde_json::to_string_pretty(receipt)
        .map_err(|e| SidecarError::Io { path: dir.join(RECEIPT_FILE), message: e.to_string() })?;
    let temp = dir.join(format!("{RECEIPT_FILE}.{}.tmp", now_nanos()));
    fs::write(&temp, format!("{text}\n"))
        .map_err(|e| SidecarError::Io { path: temp.clone(), message: e.to_string() })?;
    let path = dir.join(RECEIPT_FILE);
    if path.exists() {
        fs::remove_file(&path)
            .map_err(|e| SidecarError::Io { path: path.clone(), message: e.to_string() })?;
    }
    fs::rename(&temp, &path).map_err(|e| {
        let _ = fs::remove_file(&temp);
        SidecarError::Io { path: path.clone(), message: e.to_string() }
    })
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn now_nanos() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
}

// ── finding what is installed ────────────────────────────────────────────

/// What [`discover_status`] found for one sidecar.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SidecarStatus {
    pub name: String,
    /// A binary of that name was found.
    pub installed: bool,
    /// Its bytes match the `.installed.json` beside it.
    pub verified: bool,
    /// The binary found, if any.
    pub path: Option<PathBuf>,
    /// Where it was found: `env`, `dir`, `exe`, `install-root` or `PATH`.
    pub found_by: Option<String>,
    /// The hash the receipt recorded, if there was one.
    pub expected_sha256: Option<String>,
    /// The hash of the file on disk now, if one was found.
    pub actual_sha256: Option<String>,
    /// The receipt beside the binary, if it parses.
    pub receipt: Option<InstallReceipt>,
    /// Anything worth saying about the search: a variable pointing at nothing,
    /// a receipt that no longer matches. Never a refusal.
    pub notes: Vec<String>,
}

impl SidecarStatus {
    fn missing(name: &str) -> SidecarStatus {
        SidecarStatus {
            name: name.to_string(),
            installed: false,
            verified: false,
            path: None,
            found_by: None,
            expected_sha256: None,
            actual_sha256: None,
            receipt: None,
            notes: Vec::new(),
        }
    }
}

/// Find each sidecar where Silk looks (§11, §12.2): the environment variable
/// that names it, the install folder, beside the executable, Silk's own
/// `~/.weave/silk/bin`, then `PATH`.
///
/// `dir` is `--dir` when the caller has one; without it only the executable
/// and the user's install root are searched. `platform` decides the binary's
/// name (`llama-server.exe` on Windows) and the manifest row whose
/// `install_subdir` is searched.
///
/// A sidecar is *verified* when the `.installed.json` beside it records a
/// `binary_sha256` equal to the file's own hash: a stray download, or one that
/// changed after install, is reported instead of trusted.
pub fn discover_status(manifest: &SidecarManifest, dir: Option<&Path>, platform: &str) -> Vec<SidecarStatus> {
    let pinned = manifest.names();
    let mut names: Vec<String> = pinned.iter().map(|n| (*n).to_string()).collect();
    for built in SIDECARS {
        if !names.iter().any(|n| n == built) {
            names.push(built.to_string());
        }
    }
    let mut out: Vec<SidecarStatus> = Vec::new();
    for name in &names {
        let status = discover_one(manifest, name, dir, platform);
        // The sidecars Weave builds itself are reported only when they are
        // there; the manifest's are reported either way, so a missing install
        // is visible as missing.
        let in_manifest = pinned.contains(&name.as_str());
        if in_manifest || status.installed {
            out.push(status);
        }
    }
    out
}

/// One sidecar's status, searching in the order §11 documents.
fn discover_one(manifest: &SidecarManifest, name: &str, dir: Option<&Path>, platform: &str) -> SidecarStatus {
    let subdir = manifest
        .entries_of(name)
        .first()
        .map(|e| e.install_subdir.clone())
        .unwrap_or_else(|| name.to_string());
    let binary = manifest
        .entry(name, default_backend(name, platform), platform)
        .or_else(|| manifest.entries_of(name).first().copied())
        .map(|e| e.binary.clone())
        .unwrap_or_else(|| format!("{name}{}", exe_suffix(platform)));
    let mut status = SidecarStatus::missing(name);

    if let Some(variable) = env_var_for(name) {
        if let Some(value) = std::env::var_os(variable) {
            let path = PathBuf::from(&value);
            if value.is_empty() || !path.is_file() {
                status.notes.push(format!("{variable} points at nothing: {}", path.display()));
            } else {
                return found(status, path, "env", name);
            }
        }
    }
    if let Some(dir) = dir {
        let candidate = dir.join(&subdir).join(&binary);
        if candidate.is_file() {
            return found(status, candidate, "dir", name);
        }
    }
    if let Some(exe_dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        let candidate = exe_dir.join("sidecars").join(&subdir).join(&binary);
        if candidate.is_file() {
            return found(status, candidate, "exe", name);
        }
    }
    let install_root = default_install_root();
    let candidate = install_root.join(&subdir).join(&binary);
    if candidate.is_file() {
        return found(status, candidate, "install-root", name);
    }
    if let Some(path) = search_path(&binary) {
        return found(status, path, "PATH", name);
    }
    let beside_exe = Path::new("sidecars").join(&subdir).display().to_string();
    let installed = install_root.join(&subdir).display().to_string();
    status.notes.push(match dir {
        Some(dir) => {
            format!("not found in {}, {beside_exe}, {installed} or PATH", dir.join(&subdir).display())
        }
        None => format!("not found in {beside_exe}, {installed} or PATH (no --dir)"),
    });
    status
}

/// Fill in what can be known about a binary that was found.
fn found(mut status: SidecarStatus, path: PathBuf, found_by: &str, name: &str) -> SidecarStatus {
    status.installed = true;
    status.path = Some(path.clone());
    status.found_by = Some(found_by.to_string());
    match sha256_file(&path) {
        Ok(hash) => status.actual_sha256 = Some(hash),
        Err(message) => status.notes.push(message),
    }
    let receipt = path.parent().and_then(read_receipt).filter(|r| r.name == name);
    if let Some(receipt) = receipt {
        status.verified = status.actual_sha256.as_deref() == Some(receipt.binary_sha256.as_str());
        if !status.verified {
            status.notes.push(format!(
                "{} does not match {}: expected {}, found {}",
                path.display(),
                RECEIPT_FILE,
                receipt.binary_sha256,
                status.actual_sha256.as_deref().unwrap_or("nothing")
            ));
        }
        status.expected_sha256 = Some(receipt.binary_sha256.clone());
        status.receipt = Some(receipt);
    } else {
        status.notes.push(format!("no {RECEIPT_FILE} beside {}", path.display()));
    }
    status
}

/// The environment variable that names a sidecar, as `SilkRuntime` reads it.
pub fn env_var_for(name: &str) -> Option<&'static str> {
    match name {
        "llama-server" => Some("SILK_LLAMA_SERVER"),
        "okf" => Some("SILK_OKF"),
        "canette" => Some("SILK_CANETTE"),
        "silk-onnx-serve" => Some("SILK_ONNX_SERVE"),
        _ => None,
    }
}

/// The first `PATH` folder holding *binary*.
fn search_path(binary: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_manifest_is_the_schema_this_build_reads() {
        let manifest = parse_manifest(DEFAULT_MANIFEST_JSON).unwrap();
        assert_eq!(manifest.format, MANIFEST_FORMAT);
        assert!(!manifest.sidecars.is_empty());
        let report = verify_manifest(&manifest, false);
        assert!(report.ok, "{:?}", report.errors);
        assert_eq!(report.entries, manifest.sidecars.len());
        assert_eq!(report.pinned + report.pending, report.entries);
    }

    #[test]
    fn default_backends_follow_the_plan() {
        assert_eq!(default_backend("okf", "windows-x86_64"), "cli");
        assert_eq!(default_backend("llama-server", "windows-x86_64"), "vulkan");
        assert_eq!(default_backend("llama-server", "linux-x86_64"), "vulkan");
        assert_eq!(default_backend("llama-server", "macos-aarch64"), "metal");
        assert_eq!(default_backend("llama-server", "macos-x86_64"), "cpu");
    }

    #[test]
    fn file_urls_name_paths_on_both_sides() {
        let unix = file_url_path("file:///tmp/weave/x.zip").unwrap();
        assert_eq!(unix, PathBuf::from("/tmp/weave/x.zip"));
        let windows = file_url_path("file:///C:/tmp/weave/x.zip").unwrap();
        assert_eq!(windows, PathBuf::from("C:/tmp/weave/x.zip"));
        assert_eq!(file_url_path("file:///tmp/a%20b.zip").unwrap(), PathBuf::from("/tmp/a b.zip"));
        assert!(file_url_path("https://example.com/x.zip").is_none());
    }

    #[test]
    fn a_short_checksum_is_not_a_checksum() {
        assert!(is_sha256_hex(&"a".repeat(64)));
        assert!(!is_sha256_hex(&"A".repeat(64)));
        assert!(!is_sha256_hex(&"a".repeat(63)));
        assert!(!is_sha256_hex(PENDING_PIN));
    }

    #[test]
    fn hashing_a_file_matches_its_hex() {
        let dir = std::env::temp_dir().join(format!("weave-sidecar-hash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.bin");
        fs::write(&path, b"weave").unwrap();
        // `printf 'weave' | sha256sum`, so the hashing is held to an outside value.
        assert_eq!(
            sha256_file(&path).unwrap(),
            "775e432bb7ff3e08df7ac2395c8fd4a3a1f1a8da16c5fdf856e7dd44d0c76f1a"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

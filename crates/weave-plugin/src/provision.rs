// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Pinned release selection, validation, and installation.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use semver::{Version, VersionReq};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use weave_contracts::Policy;

use crate::Manifest;
use crate::manifest::{FILE_NAME, FoundSet, is_id, split_id};
use crate::resolve::requirement_target;

const FORMAT: &str = "weave-plugin-catalog-1";
const BUNDLED: &str = include_str!("../../../packaging/plugins.json");

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    format: String,
    plugins: Vec<Release>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    pub id: String,
    pub version: Version,
    pub weave: VersionReq,
    pub contracts: BTreeMap<String, String>,
    #[serde(default)]
    pub requires: BTreeMap<String, VersionReq>,
    #[serde(default)]
    pub calls: BTreeMap<String, String>,
    platforms: BTreeMap<String, Archive>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    url: String,
    sha256: String,
}

impl Catalog {
    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    pub fn bundled() -> Self {
        Self::parse_shipped(BUNDLED).expect("the bundled plugin catalog is checked in CI")
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        Self::parse_with_local_archives(text, true)
    }

    pub fn parse_shipped(text: &str) -> Result<Self, String> {
        Self::parse_with_local_archives(text, false)
    }

    fn parse_with_local_archives(text: &str, allow_local: bool) -> Result<Self, String> {
        let mut catalog: Self = serde_json::from_str(text).map_err(|error| error.to_string())?;
        if catalog.format != FORMAT {
            return Err(format!("unknown plugin catalog format {:?}; expected {FORMAT}", catalog.format));
        }
        catalog.plugins.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| b.version.cmp(&a.version)));
        let mut seen = BTreeSet::new();
        for release in &catalog.plugins {
            split_full_id(&release.id)?;
            if !seen.insert((&release.id, &release.version)) {
                return Err(format!("duplicate catalog release {} {}", release.id, release.version));
            }
            if release.platforms.is_empty() {
                return Err(format!("{} {} has no archive", release.id, release.version));
            }
            for archive in release.platforms.values() {
                if archive.url.starts_with("file://") && !allow_local {
                    return Err(format!(
                        "{} {} uses file:// in the shipped catalog; use HTTPS",
                        release.id, release.version
                    ));
                }
                if !(archive.url.starts_with("https://")
                    || (allow_local && archive.url.starts_with("file://")))
                    || archive.sha256.len() != 64
                    || !archive.sha256.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                {
                    return Err(format!(
                        "{} {} has an invalid archive URL or digest",
                        release.id, release.version
                    ));
                }
            }
            for id in release.requires.keys() {
                split_full_id(id)?;
            }
            for version in release.contracts.values().chain(release.calls.values()) {
                contract_version(version)?;
            }
        }
        Ok(catalog)
    }

    pub fn pairing(&self, id: &str, version: &Version) -> Option<&Release> {
        self.plugins.iter().find(|release| release.id == id && release.version == *version)
    }

    /// Every release the catalog lists, as shipped.
    pub fn releases(&self) -> &[Release] {
        &self.plugins
    }

    pub fn check(&self) -> Result<(), String> {
        for release in &self.plugins {
            for (id, range) in &release.requires {
                if !self.plugins.iter().any(|entry| entry.id == *id && range.matches(&entry.version)) {
                    return Err(format!(
                        "{} {} requires {id} {range}, but the catalog has no match",
                        release.id, release.version
                    ));
                }
            }
            for (contract, revision) in &release.calls {
                if !self.plugins.iter().any(|entry| {
                    release.requires.get(&entry.id).is_some_and(|range| range.matches(&entry.version))
                        && entry
                            .contracts
                            .get(contract)
                            .is_some_and(|have| compatible_revision(revision, have))
                }) {
                    return Err(format!(
                        "{} {} calls {contract} {revision}, but no required catalog release serves it",
                        release.id, release.version
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn markdown(&self) -> String {
        let mut table =
            String::from("| Plugin | Version | Weave | Requires | Calls |\n|---|---|---|---|---|\n");
        for release in &self.plugins {
            let requires =
                release.requires.iter().map(|(id, v)| format!("{id} {v}")).collect::<Vec<_>>().join(", ");
            let calls =
                release.calls.iter().map(|(name, v)| format!("{name} {v}")).collect::<Vec<_>>().join(", ");
            table.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                release.id, release.version, release.weave, requires, calls
            ));
        }
        table
    }

    /// Validate the parts of a pinned pairing that the host can know before launch.
    pub(crate) fn check_load(
        &self,
        manifest: &Manifest,
        weave: &Version,
        loaded: &BTreeMap<String, Version>,
        policy: Policy,
    ) -> Result<(), String> {
        let Some(release) = self.pairing(&manifest.full_id(), &manifest.version) else { return Ok(()) };
        release.check_manifest(manifest, weave, policy)?;
        for (id, range) in &release.requires {
            if let Some(have) = loaded.get(id)
                && !range.matches(have)
            {
                return Err(format!(
                    "{} {} requires {id} {range}, but {id} {have} is loaded",
                    release.id, release.version
                ));
            }
        }
        for (contract, expected) in &release.calls {
            let available = release
                .requires
                .keys()
                .filter_map(|id| {
                    let version = loaded.get(id)?;
                    let pairing = self.pairing(id, version)?;
                    let declared = pairing.contracts.get(contract)?;
                    Some((id, version, declared))
                })
                .collect::<Vec<_>>();
            if available.iter().any(|(_, _, have)| compatible_revision(expected, have)) {
                continue;
            }
            match available.first() {
                Some((id, version, have)) => {
                    return Err(format!(
                        "{} {} calls {contract} {expected}, but {id} {version} provides {contract} {have}",
                        release.id, release.version
                    ));
                }
                None => {
                    return Err(format!(
                        "{} {} calls {contract} {expected}, but no loaded requirement provides that revision",
                        release.id, release.version
                    ));
                }
            }
        }
        Ok(())
    }
}

impl Release {
    /// Whether this release runs on Weave *weave* and has an archive for the
    /// machine this is.
    pub fn runs_here(&self, weave: &Version) -> bool {
        let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        self.weave.matches(weave) && self.platforms.contains_key(&platform)
    }

    fn check_manifest(&self, manifest: &Manifest, weave: &Version, policy: Policy) -> Result<(), String> {
        if !self.weave.matches(weave) {
            return Err(format!(
                "{} {} requires Weave {}, but this Weave is {weave}",
                self.id, self.version, self.weave
            ));
        }
        let manifest_requires = manifest
            .requires
            .iter()
            .map(|require| (&require.id, &require.versions))
            .collect::<BTreeMap<_, _>>();
        for (id, want) in &self.requires {
            if manifest_requires.get(id) != Some(&want) {
                let have = manifest_requires
                    .get(id)
                    .map(|range| range.to_string())
                    .unwrap_or_else(|| "undeclared".into());
                return Err(format!(
                    "{} {} catalog requires {id} {want}, manifest requires {id} {have}",
                    self.id, self.version
                ));
            }
        }
        for (name, want) in &self.contracts {
            if name == "weave-node" {
                if manifest.components.is_empty() {
                    return Err(format!(
                        "{} {} pairing requires weave-node {want}, host or manifest has weave-node undeclared",
                        self.id, self.version
                    ));
                }
                if let Some(component) = manifest.components.iter().find(|component| {
                    !compatible_revision(
                        want,
                        &format!("{}.{}", component.contract.major, component.contract.minor),
                    )
                }) {
                    let have = format!("{}.{}", component.contract.major, component.contract.minor);
                    return Err(format!(
                        "{} {} pairing requires weave-node {want}, host or manifest has weave-node {have}",
                        self.id, self.version
                    ));
                }
                continue;
            }
            let have = match name.as_str() {
                "weave-control" => {
                    let candidates: &[&str] = if policy.drafts { &["1.0", "1.1"] } else { &["1.0"] };
                    Some(
                        candidates
                            .iter()
                            .find(|have| compatible_revision(want, have))
                            .map(|have| (*have).to_string())
                            .unwrap_or_else(|| candidates.last().copied().unwrap_or("1.0").to_string()),
                    )
                }
                "weave-agent-ui" => manifest
                    .ui
                    .as_ref()
                    .and_then(|ui| ui.contract.split_once('/'))
                    .map(|(_, revision)| revision.to_string()),
                _ => continue,
            };
            if !have.as_deref().is_some_and(|have| compatible_revision(want, have)) {
                return Err(format!(
                    "{} {} pairing requires {name} {want}, host or manifest has {name} {}",
                    self.id,
                    self.version,
                    have.as_deref().unwrap_or("undeclared")
                ));
            }
        }
        for contract in self.calls.keys() {
            if let Some(namespace) = contract.strip_suffix("-rpc")
                && !manifest.calls.iter().any(|allowed| allowed == namespace)
            {
                return Err(format!(
                    "{} {} pairing calls {contract}, manifest does not declare {namespace:?} in plugin.calls",
                    self.id, self.version
                ));
            }
        }
        Ok(())
    }

    pub fn hello_contracts(&self) -> BTreeMap<String, String> {
        self.contracts
            .iter()
            .filter(|(name, _)| !matches!(name.as_str(), "weave-control" | "weave-agent-ui"))
            .map(|(name, version)| (name.clone(), version.clone()))
            .collect()
    }
}

pub fn compatible_revision(want: &str, have: &str) -> bool {
    let (Ok(want_ver), Ok(have_ver)) = (contract_version(want), contract_version(have)) else { return false };
    want_ver.major == have_ver.major
        && (!want.contains('.') || want_ver.minor == have_ver.minor)
        && (want.matches('.').count() < 2 || want_ver.patch == have_ver.patch)
}

fn contract_version(text: &str) -> Result<Version, String> {
    let mut expanded = text.to_string();
    for _ in text.matches('.').count()..2 {
        expanded.push_str(".0");
    }
    Version::parse(&expanded).map_err(|error| format!("invalid contract revision {text:?}: {error}"))
}

fn split_full_id(id: &str) -> Result<(&str, &str), String> {
    match split_id(id) {
        (Some(publisher), short) if is_id(publisher) && is_id(short) => Ok((publisher, short)),
        _ => Err(format!("expected a full plugin id publisher/id, got {id:?}")),
    }
}

#[derive(Clone)]
pub struct Provisioning {
    pub catalog: Catalog,
    pub root: PathBuf,
}

impl Provisioning {
    pub fn user() -> Option<Self> {
        let home = std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .or_else(|| std::env::var_os("USERPROFILE").filter(|home| !home.is_empty()))?;
        Some(Self { catalog: Catalog::bundled(), root: PathBuf::from(home).join(".weave").join("plugins") })
    }

    pub fn roots(&self) -> Vec<PathBuf> {
        fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter(|entry| entry.file_name().to_str().is_some_and(is_id))
            .map(|entry| entry.path())
            .collect()
    }

    /// Install plugin *id*, or bring it to the newest release that runs here.
    /// Nothing is downloaded when the newest is already installed.
    pub fn install(
        &self,
        id: &str,
        weave: &Version,
        installed: &BTreeMap<String, Version>,
        loaded: &BTreeMap<String, Version>,
        policy: Policy,
    ) -> Result<Vec<PathBuf>, String> {
        split_full_id(id)?;
        let mut wanted = VersionReq::STAR;
        if let Some(have) = loaded.get(id).or_else(|| installed.get(id))
            && self.catalog.plugins.iter().any(|r| r.id == id && r.version > *have && r.runs_here(weave))
        {
            wanted = VersionReq::parse(&format!(">{have}")).map_err(|error| error.to_string())?;
        }
        self.install_required(vec![(id.into(), wanted)], weave, installed, loaded, policy)
    }

    pub fn ensure(
        &self,
        manifest: &Manifest,
        weave: &Version,
        installed: &BTreeMap<String, Version>,
        loaded: &BTreeMap<String, Version>,
        policy: Policy,
    ) -> Result<Vec<PathBuf>, String> {
        if let Some(release) = self.catalog.pairing(&manifest.full_id(), &manifest.version) {
            release.check_manifest(manifest, weave, policy)?;
        }
        let mut known = installed.keys().cloned().collect::<BTreeSet<_>>();
        known.extend(loaded.keys().cloned());
        known.extend(self.catalog.plugins.iter().map(|entry| entry.id.clone()));
        let constraints = manifest
            .requires
            .iter()
            .map(|require| {
                let id = requirement_target(&require.id, known.iter())
                    .map_err(|choices| format!("{} names {}", require.id, choices.join(", ")))?
                    .ok_or_else(|| format!("no catalog entry for {} {}", require.id, require.versions))?;
                Ok((id, require.versions.clone()))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let mut pinned = loaded.clone();
        pinned.insert(manifest.full_id(), manifest.version.clone());
        self.install_required(constraints, weave, installed, &pinned, policy)
    }

    fn install_required(
        &self,
        mut constraints: Vec<(String, VersionReq)>,
        weave: &Version,
        installed: &BTreeMap<String, Version>,
        loaded: &BTreeMap<String, Version>,
        policy: Policy,
    ) -> Result<Vec<PathBuf>, String> {
        let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        for release in loaded.iter().filter_map(|(id, version)| self.catalog.pairing(id, version)) {
            constraints.extend(release.requires.iter().map(|(id, range)| (id.clone(), range.clone())));
        }
        let selection = Selection { catalog: &self.catalog, weave, platform: &platform, installed, loaded };
        let selected = selection.select(constraints, 0, BTreeMap::new())?;
        selected
            .values()
            .map(|release| self.unpack(release, weave, &platform, policy, installed.get(&release.id)))
            .collect()
    }

    fn unpack(
        &self,
        release: &Release,
        weave: &Version,
        platform: &str,
        policy: Policy,
        installed_version: Option<&Version>,
    ) -> Result<PathBuf, String> {
        let (publisher, id) = split_full_id(&release.id)?;
        let parent = self.root.join(publisher);
        let install = parent.join(id);
        fs::create_dir_all(&parent).map_err(|error| error.to_string())?;
        let stage = tempfile::tempdir_in(&parent).map_err(|error| error.to_string())?;
        let archive = &release.platforms[platform];
        let file = stage.path().join("archive.zip");
        fetch(&archive.url, &file)?;
        let mut hasher = Sha256::new();
        io::copy(&mut File::open(&file).map_err(|error| error.to_string())?, &mut hasher)
            .map_err(|error| error.to_string())?;
        let actual = format!("{:x}", hasher.finalize());
        if actual != archive.sha256 {
            return Err(format!(
                "{} {} SHA-256 mismatch: expected {}, got {actual}",
                release.id, release.version, archive.sha256
            ));
        }
        let files = stage.path().join("files");
        extract_zip(&file, &files).map_err(|error| format!("{} {}: {error}", release.id, release.version))?;
        let found = FoundSet::read(&files, policy);
        let manifest = found
            .manifest
            .ok_or_else(|| format!("{}: invalid {FILE_NAME}: {:?}", release.id, found.findings))?;
        if manifest.full_id() != release.id || manifest.version != release.version {
            return Err(format!(
                "catalog names {} {}, archive contains {} {}",
                release.id,
                release.version,
                manifest.full_id(),
                manifest.version
            ));
        }
        release.check_manifest(&manifest, weave, policy)?;
        if let Some(version) = installed_version {
            let is_directory = fs::symlink_metadata(&install).is_ok_and(|metadata| metadata.is_dir());
            let previous = is_directory.then(|| FoundSet::read(&install, policy).manifest).flatten();
            if !previous
                .is_some_and(|manifest| manifest.full_id() == release.id && manifest.version == *version)
            {
                return Err(format!(
                    "{} {version} cannot be replaced with {} because it is not installed at {}",
                    release.id,
                    release.version,
                    install.display()
                ));
            }
            replace_install(stage, &install, &parent)?;
        } else {
            if install.exists() {
                return Err(format!("{} already exists", install.display()));
            }
            fs::rename(files, &install).map_err(|error| format!("{}: {error}", install.display()))?;
        }
        Ok(install)
    }
}

fn replace_install(stage: tempfile::TempDir, install: &Path, parent: &Path) -> Result<(), String> {
    let staged = stage.path().join("files");
    let backup = tempfile::tempdir_in(parent).map_err(|error| error.to_string())?;
    let previous = backup.path().join("previous");
    let data = previous.join("data");
    let staged_data = staged.join("data");
    fs::rename(install, &previous).map_err(|error| format!("{}: {error}", install.display()))?;
    let mut moved_data = false;
    let publish = (|| {
        if data.exists() {
            if staged_data.exists() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "archive would overwrite plugin data",
                ));
            }
            fs::rename(&data, &staged_data)?;
            moved_data = true;
        }
        fs::rename(&staged, install)
    })();
    if let Err(error) = publish {
        let restore_data = if moved_data { fs::rename(&staged_data, &data) } else { Ok(()) };
        let restore_install = fs::rename(&previous, install);
        if restore_data.is_err() {
            return Err(format!(
                "{}: {error}; rollback incomplete, staged data at {} and backup directory at {}",
                install.display(),
                stage.keep().display(),
                backup.keep().display()
            ));
        }
        if restore_install.is_err() {
            return Err(format!(
                "{}: {error}; rollback incomplete, backup at {}",
                install.display(),
                backup.keep().display()
            ));
        }
        return Err(format!("{}: {error}; restored the previous installation", install.display()));
    }
    backup.close().map_err(|error| {
        format!("{} installed, but could not remove the previous version: {error}", install.display())
    })
}

struct Selection<'a> {
    catalog: &'a Catalog,
    weave: &'a Version,
    platform: &'a str,
    installed: &'a BTreeMap<String, Version>,
    loaded: &'a BTreeMap<String, Version>,
}

impl<'a> Selection<'a> {
    fn select(
        &self,
        constraints: Vec<(String, VersionReq)>,
        at: usize,
        selected: BTreeMap<String, &'a Release>,
    ) -> Result<BTreeMap<String, &'a Release>, String> {
        let Some((id, range)) = constraints.get(at) else {
            self.check_calls(&selected)?;
            return Ok(selected);
        };
        if let Some(have) = self.loaded.get(id) {
            if !range.matches(have) {
                return Err(format!(
                    "{id} {have} is installed and loaded, but {id} {range} is required; unload {id} first"
                ));
            }
            return self.select(constraints, at + 1, selected);
        }
        if let Some(have) = selected.get(id) {
            if !range.matches(&have.version) {
                return Err(format!(
                    "{id} {range} is required, but {id} {} is already selected",
                    have.version
                ));
            }
            return self.select(constraints, at + 1, selected);
        }
        if let Some(have) = self.installed.get(id)
            && range.matches(have)
        {
            // An installed but unloaded plugin still brings its own
            // transitive requirements: select them too.
            let mut next = constraints.clone();
            if let Some(release) = self.catalog.pairing(id, have) {
                next.extend(
                    release
                        .requires
                        .iter()
                        .filter(|(required, _)| *required != id)
                        .map(|(required, range)| (required.clone(), range.clone())),
                );
            }
            return self.select(next, at + 1, selected);
        }
        let mut failure =
            format!("no release of {id} {range} fits Weave {} on {}", self.weave, self.platform);
        for release in self.catalog.plugins.iter().filter(|entry| {
            entry.id == *id
                && entry.weave.matches(self.weave)
                && entry.platforms.contains_key(self.platform)
                && constraints.iter().all(|(name, range)| name != id || range.matches(&entry.version))
        }) {
            let mut next = constraints.clone();
            next.extend(release.requires.iter().map(|(id, range)| (id.clone(), range.clone())));
            let mut chosen = selected.clone();
            chosen.insert(id.clone(), release);
            match self.select(next, at + 1, chosen) {
                Ok(compatible) => return Ok(compatible),
                Err(error) => failure = error,
            }
        }
        Err(failure)
    }

    fn check_calls(&self, selected: &BTreeMap<String, &Release>) -> Result<(), String> {
        let existing = self
            .loaded
            .iter()
            .chain(self.installed.iter())
            .filter_map(|(id, version)| self.catalog.pairing(id, version));
        for entry in selected.values().copied().chain(existing) {
            for (contract, want) in &entry.calls {
                let compatible = entry.requires.keys().any(|id| {
                    let release = selected.get(id).copied().or_else(|| {
                        self.catalog.pairing(id, self.loaded.get(id).or_else(|| self.installed.get(id))?)
                    });
                    release
                        .and_then(|release| release.contracts.get(contract))
                        .is_some_and(|have| compatible_revision(want, have))
                });
                if !compatible {
                    return Err(format!(
                        "{} {} needs {contract} {want}, but no selected requirement serves it",
                        entry.id, entry.version
                    ));
                }
            }
        }
        Ok(())
    }
}

fn file_url_path_for(url: &str, windows: bool) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    if !windows {
        if let Some(local) = rest.strip_prefix("localhost/") {
            return Some(format!("/{local}"));
        }
        return Some(rest.to_string());
    }
    let rest = rest.strip_prefix("localhost/").map(|s| format!("/{s}")).unwrap_or_else(|| rest.to_string());
    if rest.starts_with("//") {
        return Some(rest);
    }
    if let Some(after_slash) = rest.strip_prefix('/') {
        let bytes = after_slash.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return Some(after_slash.to_string());
        }
        return Some(rest);
    }
    Some(format!("//{rest}"))
}

fn fetch(url: &str, file: &Path) -> Result<(), String> {
    if let Some(path) = file_url_path_for(url, cfg!(windows)) {
        fs::copy(path, file).map_err(|error| format!("{url}: {error}"))?;
        return Ok(());
    }
    let output = std::process::Command::new("curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "20",
            "--max-time",
            "180",
            "--output",
        ])
        .arg(file)
        .arg(url)
        .output()
        .map_err(|error| format!("could not download {url} using curl: {error}"))?;
    if !output.status.success() {
        return Err(format!("{url}: {}", String::from_utf8_lossy(&output.stderr)));
    }
    Ok(())
}

fn extract_zip(file: &Path, destination: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let mut archive = zip::ZipArchive::new(File::open(file)?)?;
    fs::create_dir(destination)?;
    let mut total = 0u64;
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        let path = entry.enclosed_name().ok_or("archive entry escapes its install directory")?;
        if entry.is_symlink() || path.as_os_str().is_empty() {
            return Err("invalid plugin archive entry".into());
        }
        let path = destination.join(path);
        if entry.is_dir() {
            fs::create_dir_all(path)?;
            continue;
        }
        let size = entry.size();
        total = total
            .checked_add(size)
            .filter(|total| *total <= 2 * 1024 * 1024 * 1024)
            .ok_or("plugin archive exceeds 2 GiB unpacked")?;
        fs::create_dir_all(path.parent().unwrap_or(destination))?;
        let mut output = OpenOptions::new().write(true).create_new(true).open(&path)?;
        #[cfg(unix)]
        let mode = entry.unix_mode();
        if io::copy(&mut entry.take(size + 1), &mut output)? != size {
            return Err("plugin archive entry size does not match".into());
        }
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            output.set_permissions(fs::Permissions::from_mode(mode & 0o777))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_explicit_catalogs_accept_file_urls() {
        let mut catalog = json!({"format":FORMAT,"plugins":[{
            "id":"fixture/craie","version":"0.2.1","weave":">=0.2","contracts":{},
            "platforms":{"linux-x86_64":{"url":"file:///tmp/craie.zip","sha256":"0".repeat(64)}},
        }]});
        assert!(Catalog::parse(&catalog.to_string()).is_ok());
        let error = Catalog::parse_shipped(&catalog.to_string()).unwrap_err();
        assert!(error.contains("file://") && error.contains("shipped"), "{error}");
        catalog["plugins"][0]["platforms"]["linux-x86_64"]["url"] = json!("https://example.com/craie.zip");
        assert!(Catalog::parse_shipped(&catalog.to_string()).is_ok());
    }

    #[test]
    fn failed_publish_restores_the_previous_installation() {
        let parent = tempfile::tempdir().unwrap();
        let install = parent.path().join("craie");
        fs::create_dir(&install).unwrap();
        fs::write(install.join("old.txt"), "old install").unwrap();
        let stage = tempfile::tempdir_in(parent.path()).unwrap();

        let error = replace_install(stage, &install, parent.path()).unwrap_err();
        assert!(error.contains("restored the previous installation"), "{error}");
        assert_eq!(fs::read_to_string(install.join("old.txt")).unwrap(), "old install");
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 1);
    }

    #[test]
    fn file_url_path_handles_windows_drive_localhost_and_unc_paths() {
        assert_eq!(file_url_path_for("file:///C:/tmp/craie.zip", true).as_deref(), Some("C:/tmp/craie.zip"));
        assert_eq!(
            file_url_path_for("file://localhost/C:/tmp/craie.zip", true).as_deref(),
            Some("C:/tmp/craie.zip")
        );
        assert_eq!(
            file_url_path_for("file://server/share/craie.zip", true).as_deref(),
            Some("//server/share/craie.zip")
        );
        assert_eq!(
            file_url_path_for("file:////server/share/craie.zip", true).as_deref(),
            Some("//server/share/craie.zip")
        );
        assert_eq!(file_url_path_for("file:///tmp/craie.zip", true).as_deref(), Some("/tmp/craie.zip"));
        assert_eq!(file_url_path_for("file:///tmp/craie.zip", false).as_deref(), Some("/tmp/craie.zip"));
        assert_eq!(
            file_url_path_for("file://localhost/tmp/craie.zip", false).as_deref(),
            Some("/tmp/craie.zip")
        );
        assert_eq!(file_url_path_for("https://example.com/craie.zip", true), None);
    }
}

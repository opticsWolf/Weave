// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(feature = "plugins")]

use semver::Version;
use serde_json::{Value as J, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use weave_contracts::Policy;
use weave_control::native::NativeSession;
use weave_control::{Control, Session as _};
use weave_plugin::provision::{Catalog, Provisioning};
use zip::write::SimpleFileOptions;

const WORKER: &str = include_str!("../../weave-provider/tests/fixtures/m5-service.js");

fn scratch(name: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("weave-m5-catalog-{name}-{}-{stamp}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    root
}

fn manifest(id: &str, version: &str, extra: &str) -> String {
    format!(
        r#"
format = "weave-plugin 1.2"
[plugin]
publisher = "fixture"
id = "{id}"
rpc = "{id}"
version = "{version}"
weave = ">=0.3,<0.4"
{extra}
[[component]]
id = "{id}.kernel"
provider = "process"
mode = "service"
contract = "weave-node 2.0"
path = "worker.js"
args = ["--rpc-only"]
"#
    )
}

fn entry(root: &Path, id: &str, version: &str, manifest: &str) -> J {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in [("weave-plugin.toml", manifest), ("worker.js", WORKER)] {
        writer.start_file(name, SimpleFileOptions::default()).unwrap();
        writer.write_all(data.as_bytes()).unwrap();
    }
    let contents = writer.finish().unwrap().into_inner();
    let sha256 = format!("{:x}", Sha256::digest(&contents));
    let archive = root.join(format!("{id}-{version}.zip"));
    std::fs::write(&archive, contents).unwrap();
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let path = archive.to_string_lossy().replace('\\', "/");
    let url = if path.starts_with('/') { format!("file://{path}") } else { format!("file:///{path}") };
    json!({
        "id":format!("fixture/{id}"),"version":version,"weave":">=0.3,<0.4",
        "contracts":{"weave-node":"2.0"},
        "platforms":{platform:{"url":url,"sha256":sha256}},
    })
}

fn write_set(root: &Path, id: &str, text: &str) {
    let set = root.join(id);
    std::fs::create_dir_all(&set).unwrap();
    std::fs::write(set.join("weave-plugin.toml"), text).unwrap();
    std::fs::write(set.join("worker.js"), WORKER).unwrap();
}

fn session(root: &Path, entries: Vec<J>) -> (Control, NativeSession) {
    let catalog =
        Catalog::parse(&json!({"format":"weave-plugin-catalog-1","plugins":entries}).to_string()).unwrap();
    catalog.check().unwrap();
    let mut session = NativeSession::with_plugins(vec![root.join("sets")], None, true, None).unwrap();
    session.set_plugin_provisioning(Provisioning { catalog, root: root.join("installed") }).unwrap();
    (Control::new().with_drafts(true), session)
}

#[test]
fn missing_requirement_reports_wl306_then_ensure_installs_a_verified_release() {
    let root = scratch("ensure");
    write_set(
        &root.join("sets"),
        "silk",
        &manifest("silk", "0.6.0", "requires = [\"fixture/craie >=0.1,<0.2\"]"),
    );
    let old = entry(&root, "craie", "0.1.1", &manifest("craie", "0.1.1", ""));
    let new = entry(&root, "craie", "0.1.2", &manifest("craie", "0.1.2", ""));
    let (mut control, mut session) = session(&root, vec![old, new]);

    let refused = control.call(&mut session, "plugins.load", &json!({})).unwrap();
    assert!(
        refused.to_string().contains("WL306") && refused.to_string().contains("plugins.ensure fixture/silk"),
        "{refused}"
    );
    let ensured = control.call(&mut session, "plugins.ensure", &json!({"set":"fixture/silk"})).unwrap();
    assert_eq!(ensured["installed"].as_array().unwrap().len(), 1);
    let path = root.join("installed/fixture/craie/weave-plugin.toml");
    assert!(std::fs::read_to_string(path).unwrap().contains("\"0.1.2\""));
    let loaded = control.call(&mut session, "plugins.load", &json!({})).unwrap();
    assert_eq!(loaded["loaded"], json!(["fixture/craie", "fixture/silk"]), "{loaded}");
}

#[test]
fn digest_failure_leaves_no_installed_plugin() {
    let root = scratch("digest");
    let release = entry(&root, "craie", "0.1.1", &manifest("craie", "0.1.1", ""));
    std::fs::write(root.join("craie-0.1.1.zip"), b"modified bytes").unwrap();
    let (mut control, mut session) = session(&root, vec![release]);
    let error = control.call(&mut session, "plugins.install", &json!({"id":"fixture/craie"})).unwrap_err();
    assert!(error.message.contains("SHA-256 mismatch"), "{error}");
    assert!(!root.join("installed/fixture/craie").exists());
}

fn upgrade_fixture(root: &Path) -> Vec<J> {
    write_set(
        &root.join("sets"),
        "silk",
        &manifest("silk", "0.6.0", "requires = [\"fixture/craie >=0.2,<0.3\"]"),
    );
    write_set(&root.join("installed/fixture"), "craie", &manifest("craie", "0.1.1", ""));
    vec![entry(root, "craie", "0.2.1", &manifest("craie", "0.2.1", ""))]
}

#[test]
fn ensure_upgrades_an_unloaded_dependency_and_preserves_its_data() {
    let root = scratch("upgrade");
    let entries = upgrade_fixture(&root);
    let install = root.join("installed/fixture/craie");
    std::fs::create_dir(install.join("data")).unwrap();
    std::fs::write(install.join("data/settings"), "keep").unwrap();
    std::fs::write(install.join("old-build-only"), "remove").unwrap();
    let (mut control, mut session) = session(&root, entries);
    let ensured = control.call(&mut session, "plugins.ensure", &json!({"set":"fixture/silk"})).unwrap();
    assert_eq!(ensured["installed"].as_array().unwrap().len(), 1);
    assert!(std::fs::read_to_string(install.join("weave-plugin.toml")).unwrap().contains("\"0.2.1\""));
    assert_eq!(std::fs::read_to_string(install.join("data/settings")).unwrap(), "keep");
    assert!(!install.join("old-build-only").exists());
    assert_eq!(std::fs::read_dir(install.parent().unwrap()).unwrap().count(), 1);
    let loaded = control.call(&mut session, "plugins.load", &json!({})).unwrap();
    assert_eq!(loaded["loaded"], json!(["fixture/craie", "fixture/silk"]), "{loaded}");
}

#[test]
fn ensure_refuses_to_replace_a_loaded_dependency_until_it_is_unloaded() {
    let root = scratch("loaded-upgrade");
    let entries = upgrade_fixture(&root);
    let (mut control, mut session) = session(&root, entries);
    let loaded = control.call(&mut session, "plugins.load", &json!({})).unwrap();
    assert_eq!(loaded["loaded"], json!(["fixture/craie"]), "{loaded}");
    let error = control.call(&mut session, "plugins.ensure", &json!({"set":"fixture/silk"})).unwrap_err();
    assert!(
        error.message.contains("fixture/craie 0.1.1")
            && error.message.contains(">=0.2")
            && error.message.contains("unload fixture/craie first"),
        "{error}"
    );
    assert!(
        std::fs::read_to_string(root.join("installed/fixture/craie/weave-plugin.toml"))
            .unwrap()
            .contains("\"0.1.1\"")
    );
    control.call(&mut session, "plugins.unload", &json!({"set":"fixture/craie"})).unwrap();
    assert_eq!(
        control.call(&mut session, "plugins.ensure", &json!({"set":"fixture/silk"})).unwrap()["installed"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn load_refuses_a_mismatched_host_or_child_contract_and_names_both() {
    let root = scratch("pairing");
    let incompatible = manifest("craie", "0.1.1", "");
    write_set(&root.join("sets"), "craie", &incompatible);
    let mut release = entry(&root, "craie", "0.1.1", &incompatible);
    release["weave"] = json!(">=8.0.0");
    let (mut control, mut native) = session(&root, vec![release.clone()]);
    let report = control.call(&mut native, "plugins.load", &json!({})).unwrap();
    let text = report.to_string();
    assert!(text.contains("WL327") && text.contains(">=8.0.0") && text.contains("0.3.0"), "{report}");

    release["weave"] = json!(">=0.3,<0.4");
    release["contracts"]["okf-ops"] = json!("1");
    let (mut control, mut native) = session(&root, vec![release]);
    let report = control.call(&mut native, "plugins.load", &json!({})).unwrap();
    let text = report.to_string();
    assert!(
        text.contains("requires okf-ops 1") && text.contains("child declares okf-ops undeclared"),
        "{report}"
    );
}

#[test]
fn load_refuses_a_pairing_that_conflicts_with_another_loaded_set() {
    let root = scratch("pairing-conflict");
    let craie = manifest("craie", "0.1.1", "")
        .replace("args = [\"--rpc-only\"]", "args = [\"--rpc-only\", \"--craie-rpc=2\"]");
    write_set(&root.join("sets"), "craie", &craie);
    let mut loaded = entry(&root, "craie", "0.1.1", &craie);
    loaded["contracts"]["craie-rpc"] = json!("2");
    let alternate = manifest("craie", "0.1.2", "")
        .replace("args = [\"--rpc-only\"]", "args = [\"--rpc-only\", \"--craie-rpc=1\"]");
    let mut available = entry(&root, "craie", "0.1.2", &alternate);
    available["contracts"]["craie-rpc"] = json!("1");

    let silk = manifest("silk", "0.6.0", "calls = [\"craie\"]\nrequires = [\"fixture/craie >=0.1,<0.2\"]");
    write_set(&root.join("sets"), "silk", &silk);
    let mut caller = entry(&root, "silk", "0.6.0", &silk);
    caller["calls"] = json!({"craie-rpc":"1"});
    caller["requires"] = json!({"fixture/craie":">=0.1,<0.2"});
    let (mut control, mut native) = session(&root, vec![loaded, available, caller]);
    let report = control.call(&mut native, "plugins.load", &json!({})).unwrap();
    assert_eq!(report["loaded"], json!(["fixture/craie"]), "{report}");
    let text = report.to_string();
    assert!(
        text.contains("fixture/silk 0.6.0 calls craie-rpc 1")
            && text.contains("fixture/craie 0.1.1 provides craie-rpc 2"),
        "{report}"
    );
}

#[test]
fn a_weave_control_1_1_pairing_binds_only_when_drafts_are_enabled() {
    let root = scratch("weave-control-1-1");
    let craie = manifest("craie", "0.1.1", "");
    write_set(&root.join("sets"), "craie", &craie);
    let mut pairing = entry(&root, "craie", "0.1.1", &craie);
    pairing["contracts"]["weave-control"] = json!("1.1");
    let catalog =
        Catalog::parse(&json!({"format":"weave-plugin-catalog-1","plugins":[pairing]}).to_string()).unwrap();
    catalog.check().unwrap();
    let (parsed, findings) = weave_plugin::manifest::parse(&craie, Policy::default());
    assert!(findings.is_empty(), "{findings:?}");
    let parsed = parsed.unwrap();
    let provisioning = Provisioning { catalog, root: root.join("installed") };
    let weave = Version::new(0, 3, 0);
    let none = BTreeMap::new();
    let strict = provisioning.ensure(&parsed, &weave, &none, &none, Policy::default()).unwrap_err();
    assert!(strict.contains("weave-control 1.1") && strict.contains("1.0"), "{strict}");
    provisioning
        .ensure(&parsed, &weave, &none, &none, Policy { drafts: true })
        .expect("with drafts the host serves weave-control 1.1");
}

#[test]
fn ensure_installs_transitive_requirements_of_an_installed_unloaded_plugin() {
    let root = scratch("transitive-installed");
    let silk = manifest("silk", "0.6.0", "requires = [\"fixture/craie >=0.1,<0.2\"]");
    write_set(&root.join("sets"), "silk", &silk);
    let craie = manifest("craie", "0.1.1", "");
    write_set(&root.join("installed/fixture"), "craie", &craie);
    let mut craie_entry = entry(&root, "craie", "0.1.1", &craie);
    craie_entry["requires"] = json!({"fixture/base": ">=0.1,<0.2"});
    let base = manifest("base", "0.1.1", "");
    let base_entry = entry(&root, "base", "0.1.1", &base);
    let (mut control, mut session) = session(&root, vec![craie_entry, base_entry]);
    let ensured = control.call(&mut session, "plugins.ensure", &json!({"set":"fixture/silk"})).unwrap();
    assert_eq!(ensured["installed"].as_array().unwrap().len(), 1, "{ensured}");
    let base_manifest = root.join("installed/fixture/base/weave-plugin.toml");
    assert!(base_manifest.is_file(), "the installed unloaded set's requirement was installed");
    assert!(std::fs::read_to_string(base_manifest).unwrap().contains("\"0.1.1\""));
}

#[test]
fn load_reports_auto_provision_failures_instead_of_swallowing_them() {
    let root = scratch("auto-provision-error");
    let silk = manifest("silk", "0.6.0", "requires = [\"fixture/craie >=0.1,<0.2\"]");
    write_set(&root.join("sets"), "silk", &silk);
    let craie = manifest("craie", "0.1.1", "");
    let craie_entry = entry(&root, "craie", "0.1.1", &craie);
    let mut silk_entry = entry(&root, "silk", "0.6.0", &silk);
    silk_entry["requires"] = json!({"fixture/craie": ">=0.1,<0.2"});
    let archive = root.join("craie-0.1.1.zip");
    let mut bytes = std::fs::read(&archive).unwrap();
    bytes.extend_from_slice(b"corrupt");
    std::fs::write(&archive, bytes).unwrap();
    let (mut control, mut session) = session(&root, vec![craie_entry, silk_entry]);
    session.set_plugin_auto_provision(true).unwrap();
    let report = control.call(&mut session, "plugins.load", &json!({})).unwrap();
    let errors = report["provision_errors"].as_array().unwrap_or_else(|| panic!("{report}"));
    assert!(
        errors.iter().any(|error| {
            error["id"] == "fixture/silk"
                && error["message"].as_str().is_some_and(|message| message.contains("SHA-256 mismatch"))
        }),
        "{report}"
    );
    assert!(report["refused"].as_array().unwrap().contains(&json!("fixture/silk")), "{report}");
    assert!(report["sets"].to_string().contains("WL306"), "{report}");
}

/// Each set of a [`Session::plugins_overview`], by id.
fn overview(session: &mut NativeSession) -> BTreeMap<String, J> {
    let all = session.plugins_overview().unwrap();
    let sets = all["sets"].as_array().unwrap().iter();
    sets.map(|s| (s["id"].as_str().unwrap().to_string(), s.clone())).collect()
}

#[test]
fn a_person_allows_each_set_and_what_waited_for_it_follows() {
    let root = scratch("allow");
    let asks = "\n[capabilities]\nthreads = true\n";
    let installed = root.join("installed/fixture");
    let craie = manifest("craie", "0.1.1", asks);
    let silk = manifest("silk", "0.6.0", &format!("requires = [\"fixture/craie >=0.1,<0.2\"]{asks}"));
    write_set(&installed, "craie", &craie);
    write_set(&installed, "silk", &silk);
    let catalog = json!({"format":"weave-plugin-catalog-1","plugins":[
        entry(&root, "craie", "0.1.1", &craie), entry(&root, "craie", "0.1.2", &craie)]});
    let provisioning =
        Provisioning { catalog: Catalog::parse(&catalog.to_string()).unwrap(), root: root.join("installed") };
    let grants = root.join("grants.json");
    let open = || {
        let mut session = NativeSession::with_plugins(Vec::new(), Some(&grants), false, None).unwrap();
        session.set_plugin_provisioning(provisioning.clone()).unwrap();
        session
    };
    let mut control = Control::new().with_drafts(true);
    let mut session = open();

    // On disk and not loaded yet: what each may do, and that nobody said yes.
    let sets = overview(&mut session);
    assert_eq!(sets["fixture/craie"]["state"], "off");
    assert_eq!(sets["fixture/craie"]["waits"], json!(["run threads of its own"]));
    let all = session.plugins_overview().unwrap();
    assert_eq!(all["catalog"][0]["version"], "0.1.2", "the newest release: {all}");
    assert_eq!(all["catalog"][0]["installed"], "0.1.1");
    assert_eq!(all["catalog"][0]["newer"], true);

    // The API grants nothing, and has no method that would.
    let report = control.call(&mut session, "plugins.load", &json!({})).unwrap();
    assert_eq!(report["loaded"], json!([]), "{report}");
    for method in ["plugins.load_set", "plugins.allow", "plugins.grant", "plugins.overview"] {
        assert!(control.call(&mut session, method, &json!({"set": "fixture/craie"})).is_err(), "{method}");
    }
    assert_eq!(session.plugins_load_set("fixture/craie", false).unwrap()["loaded"], json!([]));
    let sets = overview(&mut session);
    assert_eq!(sets["fixture/craie"]["state"], "refused");
    assert!(sets["fixture/craie"]["findings"][0]["about"].is_string(), "the rule in words");

    // Silk first: allowed, but Craie, which it needs, still waits for its own
    // yes. One yes never covers another set.
    let report = session.plugins_load_set("fixture/silk", true).unwrap();
    assert_eq!(report["loaded"], json!([]), "{report}");
    let sets = overview(&mut session);
    assert_eq!(sets["fixture/silk"]["waits"], json!([]));
    assert_eq!(sets["fixture/craie"]["waits"], json!(["run threads of its own"]));
    // Craie's yes loads both.
    let report = session.plugins_load_set("fixture/craie", true).unwrap();
    assert_eq!(report["loaded"], json!(["fixture/craie", "fixture/silk"]), "{report}");
    assert_eq!(overview(&mut session)["fixture/silk"]["state"], "loaded");

    // Unloaded, it is still there to load again, alone.
    control.call(&mut session, "plugins.unload", &json!({"set": "fixture/silk"})).unwrap();
    assert_eq!(overview(&mut session)["fixture/silk"]["state"], "off");
    assert_eq!(session.plugins_load_set("fixture/silk", false).unwrap()["loaded"], json!(["fixture/silk"]));
    drop(session);

    // The answers are kept: the next start loads both without asking.
    let report = control.call(&mut open(), "plugins.load", &json!({})).unwrap();
    assert_eq!(report["loaded"], json!(["fixture/craie", "fixture/silk"]), "{report}");
    let _ = std::fs::remove_dir_all(&root);
}

/// What the plugins dialog's Update button runs.
#[test]
fn install_brings_an_installed_plugin_to_the_newest_release() {
    let root = scratch("update");
    write_set(&root.join("installed/fixture"), "craie", &manifest("craie", "0.1.1", ""));
    let install = root.join("installed/fixture/craie");
    std::fs::create_dir(install.join("data")).unwrap();
    std::fs::write(install.join("data/settings"), "keep").unwrap();
    let releases =
        ["0.1.0", "0.1.1", "0.1.2", "0.2.1"].map(|v| entry(&root, "craie", v, &manifest("craie", v, "")));
    let (mut control, mut session) = session(&root, releases.to_vec());
    let mut update = |control: &mut Control| {
        control.call(&mut session, "plugins.install", &json!({"id":"fixture/craie"})).unwrap()["installed"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(update(&mut control), 1);
    let text = std::fs::read_to_string(install.join("weave-plugin.toml")).unwrap();
    assert!(text.contains("\"0.2.1\""), "{text}");
    assert_eq!(std::fs::read_to_string(install.join("data/settings")).unwrap(), "keep");
    assert_eq!(update(&mut control), 0, "the newest is installed: nothing to download");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn install_asks_to_unload_a_running_older_version_first() {
    let root = scratch("update-loaded");
    write_set(&root.join("installed/fixture"), "craie", &manifest("craie", "0.1.1", ""));
    let release = entry(&root, "craie", "0.2.1", &manifest("craie", "0.2.1", ""));
    let (mut control, mut session) = session(&root, vec![release]);
    control.call(&mut session, "plugins.load", &json!({})).unwrap();
    let error = control.call(&mut session, "plugins.install", &json!({"id":"fixture/craie"})).unwrap_err();
    assert!(error.message.contains("unload fixture/craie first"), "{error}");
    control.call(&mut session, "plugins.unload", &json!({"set":"fixture/craie"})).unwrap();
    let done = control.call(&mut session, "plugins.install", &json!({"id":"fixture/craie"})).unwrap();
    assert_eq!(done["installed"].as_array().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_installer_runs_off_the_sessions_thread() {
    let root = scratch("installer");
    let release = entry(&root, "craie", "0.1.1", &manifest("craie", "0.1.1", ""));
    let (_, mut session) = session(&root, vec![release]);
    let job = session.plugins_installer("fixture/craie").unwrap();
    std::thread::spawn(job).join().unwrap().unwrap();
    assert_eq!(overview(&mut session)["fixture/craie"]["state"], "off");
    assert_eq!(session.plugins_load_set("fixture/craie", false).unwrap()["loaded"], json!(["fixture/craie"]));
    let _ = std::fs::remove_dir_all(&root);
}

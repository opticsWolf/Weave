// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The six load steps on sets written to a temporary directory, with a
//! provider that records what it was asked to do.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::json;
use weave_contracts::Policy;
use weave_core::declaration::Declaration;
use weave_lint::Severity;
use weave_plugin::{
    Always, Asker, Capabilities, Component, Grants, Host, Manifest, Outcome, Planned, Provider, ProviderKind,
    Started, host_info,
};

struct Tmp(PathBuf);

impl Tmp {
    fn new(tag: &str) -> Tmp {
        let dir = std::env::temp_dir().join(format!("weave-plugin-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Tmp(dir)
    }
    fn set(&self, name: &str, manifest: &str) -> PathBuf {
        let dir = self.0.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("weave-plugin.toml"), manifest).unwrap();
        dir
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn decl(kind: &str, capabilities: &[&str]) -> Declaration {
    serde_json::from_value(json!({
        "format": "weave-declaration-2", "kind": kind, "module": "test", "language": "python",
        "provider": "python", "execution": "active",
        "meta": {"name": kind, "class": "Test", "description": "A test node."},
        "ports": {"inputs": [], "outputs": [{"name": "out", "type": "float", "description": ""}]},
        "capabilities": capabilities, "state": {"api": 2},
    }))
    .unwrap()
}

/// Declarations by component id; a log of every call.
#[derive(Default)]
struct Fake {
    decls: BTreeMap<String, Vec<Declaration>>,
    fail_start: Option<String>,
    log: Vec<String>,
}

impl Fake {
    fn with(mut self, component: &str, decls: Vec<Declaration>) -> Self {
        self.decls.insert(component.into(), decls);
        self
    }
}

impl Provider for Fake {
    fn instantiate(&mut self, _: &Planned, c: &Component) -> Result<Started, String> {
        self.log.push(format!("start {}", c.id));
        if self.fail_start.as_deref() == Some(&c.id) {
            return Err("ImportError: no module named nowhere".into());
        }
        Ok(self.decls.get(&c.id).cloned().unwrap_or_default().into())
    }
    fn register(&mut self, _: &Planned, c: &Component, kinds: &[String]) -> Result<(), String> {
        self.log.push(format!("register {} {}", c.id, kinds.join(",")));
        Ok(())
    }
    fn discard(&mut self, _: &Planned, c: &Component) {
        self.log.push(format!("discard {}", c.id));
    }
    fn reconcile(&mut self, set: &Planned, kinds: &[String]) -> Result<usize, String> {
        self.log.push(format!("reconcile {} {}", set.manifest.id, kinds.len()));
        Ok(kinds.len())
    }
}

fn host() -> Host {
    let info = host_info(
        "0.1.3",
        &[ProviderKind::Python, ProviderKind::Native],
        &["weave-kernels"],
        Policy::default(),
    )
    .unwrap();
    let mut h = Host::new(info, Grants::in_memory());
    h.claim_host_kinds(&["PythonArithmeticNode".into()]).unwrap();
    h
}

fn set(id: &str, extra: &str, components: &str) -> String {
    format!("[plugin]\nid = \"{id}\"\nversion = \"1.2.0\"\nweave = \">=0.1, <0.2\"\n{extra}\n{components}")
}

fn python(id: &str, module: &str) -> String {
    format!(
        "[[component]]\nid = \"{id}\"\nprovider = \"python\"\nmodule = \"{module}\"\ncontract = \"weave-node 1.0\"\n"
    )
}

#[test]
fn sets_load_requirements_first_with_their_kinds_namespaced() {
    let tmp = Tmp::new("order");
    tmp.set("veil", &set("veil", "requires = [\"base >=1\"]", &python("veil.ui", "veil")));
    tmp.set("base", &set("base", "", &python("base.nodes", "base")));
    let mut p = Fake::default()
        .with("veil.ui", vec![decl("SolveNode", &[])])
        .with("base.nodes", vec![decl("GridNode", &[])]);
    let mut h = host();
    let report = h.load(std::slice::from_ref(&tmp.0), &mut p, &mut Always(true));
    assert_eq!(report.loaded(), ["local/base", "local/veil"], "{:#?}", report.summary());
    assert_eq!(
        p.log,
        [
            "start base.nodes",
            "register base.nodes GridNode",
            "reconcile base 1",
            "start veil.ui",
            "register veil.ui SolveNode",
            "reconcile veil 1"
        ]
    );
    assert_eq!(h.owner("SolveNode"), Some("local/veil"));
    assert_eq!(h.owner("local/veil:SolveNode"), Some("local/veil"));
    assert_eq!(h.owner("local/base:SolveNode"), None);
    assert_eq!(report.get("veil").unwrap().reconciled, 1);

    // Loading again does nothing.
    let again = h.load(std::slice::from_ref(&tmp.0), &mut p, &mut Always(true));
    assert!(again.sets.iter().all(|s| s.outcome == Outcome::AlreadyLoaded), "{:?}", again.summary());
    let state = h.to_json();
    assert_eq!(state["sets"][1]["kinds"], json!(["local/veil:SolveNode"]));
    assert_eq!(
        (state["sets"][1]["short_id"].as_str(), state["sets"][1]["publisher"].as_str()),
        (Some("veil"), Some("local"))
    );
}

#[test]
fn a_set_that_fails_late_leaves_nothing_registered() {
    let tmp = Tmp::new("late");
    // A kind the host owns.
    tmp.set("thief", &set("thief", "", &python("thief.nodes", "thief")));
    // A declaration that does not lint.
    tmp.set("broken", &set("broken", "", &python("broken.nodes", "broken")));
    // A component that does not start, after one that did.
    tmp.set("half", &set("half", "", &(python("half.a", "half") + &python("half.b", "half_b"))));
    // Requires a set that is refused.
    tmp.set("user", &set("user", "requires = [\"half\"]", &python("user.nodes", "user")));
    let mut p = Fake { fail_start: Some("half.b".into()), ..Fake::default() }
        .with("thief.nodes", vec![decl("PythonArithmeticNode", &[]), decl("ThiefNode", &[])])
        .with("broken.nodes", vec![decl("not a kind", &[])])
        .with("half.a", vec![decl("HalfNode", &[])])
        .with("user.nodes", vec![decl("UserNode", &[])]);
    let mut h = host();
    let report = h.load(std::slice::from_ref(&tmp.0), &mut p, &mut Always(true));
    assert!(report.loaded().is_empty(), "{:#?}", report.summary());
    let rules = |id: &str| -> Vec<String> {
        report
            .get(id)
            .unwrap()
            .findings
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .map(|f| f.rule.clone())
            .collect()
    };
    assert_eq!(rules("thief"), ["WL316"]);
    assert!(rules("broken").contains(&"WL101".to_string()), "{:?}", rules("broken"));
    assert_eq!(rules("half"), ["WL315"]);
    assert_eq!(rules("user"), ["WL306"]);
    for discarded in ["discard thief.nodes", "discard broken.nodes", "discard half.a"] {
        assert!(p.log.iter().any(|l| l == discarded), "{discarded}: {:?}", p.log);
    }
    assert!(!p.log.iter().any(|l| l.starts_with("register")), "{:?}", p.log);
    assert_eq!(h.owner("ThiefNode"), None, "all or nothing");
    assert_eq!(h.owner("PythonArithmeticNode"), Some("weave"));
    assert!(h.loaded.is_empty());
}

struct Recorder(Vec<(String, Vec<String>)>, bool);

impl Asker for Recorder {
    fn ask(&mut self, set: &Manifest, _: &Capabilities, lines: &[String]) -> bool {
        self.0.push((set.id.clone(), lines.to_vec()));
        self.1
    }
}

#[test]
fn capabilities_are_asked_once_and_a_refusal_holds() {
    let tmp = Tmp::new("grants");
    let caps = "[capabilities]\nnet = [\"refractiveindex.info\"]\nthreads = true\n";
    let grants_file = tmp.0.join("project/.weave/grants.json");
    tmp.set("sets/veil", &(set("veil", "", &python("veil.ui", "veil")) + caps));
    tmp.set(
        "sets/silk",
        &(set("silk", "", &python("silk.nodes", "silk")) + "[capabilities]\nsecrets = [\"openai\"]\n"),
    );
    let roots = [tmp.0.join("sets")];
    let mut p = Fake::default()
        .with("veil.ui", vec![decl("SolveNode", &["net"])])
        .with("silk.nodes", vec![decl("AgentNode", &[])]);

    // Yes to veil, no to silk.
    let mut h = Host::new(host().info, Grants::open(&grants_file).unwrap());
    struct Split(Vec<String>);
    impl Asker for Split {
        fn ask(&mut self, set: &Manifest, _: &Capabilities, lines: &[String]) -> bool {
            self.0.push(format!("{}: {}", set.id, lines.join("; ")));
            set.id == "veil"
        }
    }
    let mut asked = Split(Vec::new());
    let report = h.load(&roots, &mut p, &mut asked);
    assert_eq!(
        asked.0,
        ["silk: read the credentials openai", "veil: reach refractiveindex.info; run threads of its own"]
    );
    assert_eq!(report.loaded(), ["local/veil"]);
    assert_eq!(
        report.get("silk").unwrap().findings.iter().find(|f| f.severity != Severity::Info).unwrap().rule,
        "WL314"
    );
    assert!(grants_file.is_file(), "the answers are kept with the project");

    // A new host on the same project asks nothing: veil loads, silk stays refused.
    let mut h2 = Host::new(host().info, Grants::open(&grants_file).unwrap());
    let mut never = Recorder(Vec::new(), true);
    let report = h2.load(&roots, &mut p, &mut never);
    assert!(never.0.is_empty(), "{:?}", never.0);
    assert_eq!(report.loaded(), ["local/veil"]);
    assert!(
        report
            .get("silk")
            .unwrap()
            .findings
            .iter()
            .find(|f| f.severity != Severity::Info)
            .unwrap()
            .message
            .contains("refused")
    );
    assert_eq!(h2.loaded["local/veil"].granted.names(), ["net", "threads"]);

    // A new version that asks for more is asked about the difference only.
    tmp.set("sets/veil", &(set("veil", "", &python("veil.ui", "veil")) + caps + "fs = [\"$PROJECT\"]\n"));
    let mut h3 = Host::new(host().info, Grants::open(&grants_file).unwrap());
    let mut once = Recorder(Vec::new(), true);
    h3.load(&roots, &mut p, &mut once);
    assert_eq!(once.0, [("veil".to_string(), vec!["read and write files in $PROJECT".to_string()])]);
}

#[test]
fn a_node_may_not_ask_for_more_than_its_set() {
    let tmp = Tmp::new("node-caps");
    tmp.set("veil", &set("veil", "", &python("veil.ui", "veil")));
    let mut p = Fake::default().with("veil.ui", vec![decl("SolveNode", &["net", "fs"])]);
    let report = host().load(std::slice::from_ref(&tmp.0), &mut p, &mut Always(true));
    let f = &report.get("veil").unwrap().findings;
    assert!(
        f.iter().any(|f| f.rule == "WL319" && f.kind == "SolveNode" && f.message.contains("fs, net")),
        "{f:?}"
    );
    assert_eq!(report.refused(), ["local/veil"]);
}

#[test]
fn components_the_host_cannot_start_are_skipped_with_a_warning() {
    let tmp = Tmp::new("skip");
    let native = "[[component]]\nid = \"veil.kernels\"\nprovider = \"native\"\ncrate = \"veil-kernels\"\n\
                  contract = \"weave-node 1.0\"\nnodes = [\"VeilSolve\"]\n";
    let wasm = "[[component]]\nid = \"veil.wasm\"\nprovider = \"wasm\"\npath = \"k.wasm\"\ncontract = \"weave-node 1.0\"\n";
    tmp.set("veil", &set("veil", "", &(python("veil.ui", "veil") + native + wasm)));
    let mut p = Fake::default().with("veil.ui", vec![decl("SolveNode", &[])]);
    let mut h = host();
    let report = h.load(std::slice::from_ref(&tmp.0), &mut p, &mut Always(true));
    let line = report.get("veil").unwrap();
    assert_eq!(line.outcome, Outcome::Loaded, "{:?}", report.summary());
    let statuses: Vec<_> = line.components.iter().map(|(id, _, s)| format!("{id} {s}")).collect();
    assert_eq!(statuses, ["veil.kernels skipped", "veil.wasm skipped", "veil.ui started"]);
    let warned: Vec<_> = line.findings.iter().filter(|f| f.rule == "WL311").map(|f| f.severity).collect();
    assert_eq!(warned, [Severity::Warning, Severity::Warning]);
    assert!(h.loaded["local/veil"].skipped[0].1.contains("not compiled into this Weave"));
}

#[test]
fn contract_revisions_gate_the_components() {
    let tmp = Tmp::new("contracts");
    let draft = python("next.ui", "next").replace("weave-node 1.0", "weave-node 1.1-draft");
    tmp.set("next", &set("next", "", &draft));
    let old = python("old.ui", "old").replace("weave-node 1.0", "weave-node 0.9");
    tmp.set("old", &set("old", "", &old));
    let unknown = python("later.ui", "later").replace("weave-node 1.0", "weave-node 1.9");
    tmp.set("later", &set("later", "", &unknown));
    tmp.set("future", &set("future", "", &python("future.ui", "future")).replace(">=0.1, <0.2", ">=0.3"));
    let mut p = Fake::default();
    let report = host().load(std::slice::from_ref(&tmp.0), &mut p, &mut Always(true));
    let rule = |id: &str| {
        report.get(id).unwrap().findings.iter().find(|f| f.severity != Severity::Info).unwrap().rule.clone()
    };
    assert_eq!(rule("next"), "WL401", "1.1 is stable now, so its draft no longer binds");
    assert!(
        report
            .get("next")
            .unwrap()
            .findings
            .iter()
            .find(|f| f.severity != Severity::Info)
            .unwrap()
            .message
            .contains("stable")
    );
    assert_eq!(rule("later"), "WL401", "1.9 is not in this Weave's table");
    assert_eq!(rule("old"), "WL401");
    assert!(
        report
            .get("old")
            .unwrap()
            .findings
            .iter()
            .find(|f| f.severity != Severity::Info)
            .unwrap()
            .message
            .contains("binds weave-node 1.0")
    );
    assert_eq!(rule("future"), "WL305");
    assert!(p.log.is_empty(), "nothing starts: {:?}", p.log);
}

#[test]
fn duplicate_ids_and_cycles_refuse_every_copy() {
    let tmp = Tmp::new("dup");
    tmp.set("a1", &set("same", "", &python("same.ui", "a1")));
    tmp.set("a2", &set("same", "", &python("same.ui", "a2")));
    tmp.set("x", &set("x", "requires = [\"y\"]", &python("x.ui", "x")));
    tmp.set("y", &set("y", "requires = [\"x\"]", &python("y.ui", "y")));
    let report = host().load(std::slice::from_ref(&tmp.0), &mut Fake::default(), &mut Always(true));
    assert!(report.loaded().is_empty(), "{:?}", report.summary());
    let rules: Vec<&str> = report.findings().iter().map(|f| f.rule.as_str()).collect();
    assert_eq!(rules.iter().filter(|r| **r == "WL308").count(), 2);
    assert!(rules.contains(&"WL307"), "{rules:?}");
}

#[test]
fn python_packages_are_found_beside_or_inside_the_set() {
    assert_eq!(weave_plugin::python_package_dir(Path::new("/p/silk"), "silk"), Path::new("/p/silk"));
    assert_eq!(
        weave_plugin::python_package_dir(Path::new("/p/veil-set"), "veil.nodes"),
        Path::new("/p/veil-set/veil")
    );
}

fn set11(publisher: &str, id: &str, extra: &str, components: &str) -> String {
    format!(
        "format = \"weave-plugin 1.1\"\n[plugin]\npublisher = \"{publisher}\"\nid = \"{id}\"\nversion = \"1.2.0\"\n\
             weave = \">=0.1, <0.2\"\n{extra}\n{components}"
    )
}

fn drafts_host(first_party: &[PathBuf]) -> Host {
    let mut info = host_info("0.1.3", &[ProviderKind::Python], &[], Policy { drafts: true }).unwrap();
    info.first_party = first_party.to_vec();
    Host::new(info, Grants::in_memory())
}

#[test]
fn sets_of_two_publishers_share_a_short_id_and_weave_is_reserved() {
    // The D1 gate.
    let tmp = Tmp::new("publishers");
    tmp.set("third/acme-tools", &set11("acme", "tools", "", &python("tools.nodes", "acme_tools")));
    tmp.set("third/beta-tools", &set11("beta", "tools", "", &python("tools.nodes", "beta_tools")));
    tmp.set("third/fake", &set11("weave", "fake", "", &python("fake.nodes", "fake")));
    tmp.set("first/veil", &set11("weave", "veil", "", &python("veil.ui", "veil")));
    tmp.set(
        "third/user",
        &set11("acme", "user", "requires = [\"veil >=1\", \"acme/tools\"]", &python("user.nodes", "user")),
    );
    let mut p = Fake::default()
        .with("tools.nodes", vec![decl("AcmeGain", &[])])
        .with("veil.ui", vec![decl("SolveNode", &[])])
        .with("user.nodes", vec![decl("UserNode", &[])]);
    // One provider answers both tools sets: give beta's its own kind by loading it second.
    let mut h = drafts_host(&[tmp.0.join("first")]);
    let roots = [
        tmp.0.join("first"),
        tmp.0.join("third/acme-tools"),
        tmp.0.join("third/fake"),
        tmp.0.join("third/user"),
    ];
    let report = h.load(&roots, &mut p, &mut Always(true));
    assert_eq!(report.loaded(), ["acme/tools", "weave/veil", "acme/user"], "{:#?}", report.summary());
    let fake = report.get("weave/fake").unwrap();
    assert_eq!(
        (fake.outcome, fake.findings.iter().find(|f| f.severity != Severity::Info).unwrap().rule.as_str()),
        (Outcome::Refused, "WL323"),
        "{:?}",
        fake.findings
    );
    assert_eq!(h.owner("SolveNode"), Some("weave/veil"));
    assert_eq!(h.owner("weave/veil:SolveNode"), Some("weave/veil"));

    // A second set with the short id tools, another publisher: it loads.
    let mut beta = Fake::default().with("tools.nodes", vec![decl("BetaGain", &[])]);
    let second = h.load(&[tmp.0.join("third/beta-tools")], &mut beta, &mut Always(true));
    assert_eq!(second.loaded(), ["beta/tools"], "{:#?}", second.summary());
    assert_eq!(h.owner("BetaGain"), Some("beta/tools"));
    // A short id that names both is ambiguous; a unique one resolves.
    assert!(h.resolve_set("tools").unwrap_err().starts_with("WL325"));
    assert_eq!(h.resolve_set("veil").unwrap(), "weave/veil");
    assert!(second.get("tools").is_some(), "a report's own lines resolve a short id");
    // Kind names stay unique across publishers (WL316).
    let mut clash = Fake::default().with("tools.nodes", vec![decl("AcmeGain", &[])]);
    tmp.set("third/gamma-tools", &set11("gamma", "tools", "", &python("tools.nodes", "gamma_tools")));
    let third = h.load(&[tmp.0.join("third/gamma-tools")], &mut clash, &mut Always(true));
    assert_eq!(
        third
            .get("gamma/tools")
            .unwrap()
            .findings
            .iter()
            .find(|f| f.severity != Severity::Info)
            .unwrap()
            .rule,
        "WL316"
    );
    // Unloading by a unique short id.
    assert_eq!(h.unload("veil"), ["SolveNode"]);
    assert!(!h.loaded.contains_key("weave/veil"));
}

#[test]
fn a_grant_kept_under_a_short_id_moves_to_the_full_id() {
    let tmp = Tmp::new("adopt");
    let grants_file = tmp.0.join("project/.weave/grants.json");
    let caps = "[capabilities]\nthreads = true\n";
    tmp.set("sets/veil", &(set("veil", "", &python("veil.ui", "veil")) + caps));
    let mut p = Fake::default().with("veil.ui", vec![decl("SolveNode", &[])]);
    // Granted before publishers: recorded under "veil".
    let mut g = Grants::open(&grants_file).unwrap();
    let asked = Capabilities { threads: true, ..Default::default() };
    g.answer("veil", "1.2.0", &asked, true);
    g.save().unwrap();
    let mut h = Host::new(host().info, Grants::open(&grants_file).unwrap());
    let mut never = Recorder(Vec::new(), false);
    let report = h.load(&[tmp.0.join("sets")], &mut p, &mut never);
    assert!(never.0.is_empty(), "the old answer holds: {:?}", never.0);
    assert_eq!(report.loaded(), ["local/veil"]);
    let text = std::fs::read_to_string(&grants_file).unwrap();
    assert!(text.contains("local/veil"), "{text}");
}

#[test]
fn only_a_loaded_wasm_build_that_is_on_disk_can_be_pinned() {
    // D3: "always approve this build" is a pin on the build's SHA-256.
    let tmp = Tmp::new("pin");
    let wasm = "[[component]]\nid = \"scratch_wasm.gain\"\nprovider = \"wasm\"\npath = \"bin/gain.wasm\"\n\
                contract = \"weave-node 1.0\"\nnodes = [\"Gain\"]\n";
    let dir = tmp.set("scratch_wasm", &set11("local", "scratch_wasm", "", wasm));
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::write(dir.join("bin/gain.wasm"), b"\0asm build one").unwrap();
    tmp.set("tools", &set11("acme", "tools", "", &python("tools.ui", "tools")));
    let info = host_info("0.1.3", &[ProviderKind::Python, ProviderKind::Wasm], &[], Policy { drafts: true })
        .unwrap();
    let mut h = Host::new(info, Grants::in_memory());
    let mut p = Fake::default()
        .with("scratch_wasm.gain", vec![decl("Gain", &[])])
        .with("tools.ui", vec![decl("Tool", &[])]);
    let report = h.load(std::slice::from_ref(&tmp.0), &mut p, &mut Always(true));
    assert_eq!(report.loaded(), ["acme/tools", "local/scratch_wasm"], "{:?}", report.summary());
    assert_eq!(h.to_json()["sets"][1]["unreviewed"], json!(true), "a scratch set");

    use sha2::Digest;
    let digest =
        |bytes: &[u8]| -> String { sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect() };
    let one = digest(b"\0asm build one");
    let pin = h.pin("scratch_wasm", "scratch_wasm.gain", &one, "2026-10-25T10:00:00Z").unwrap();
    assert_eq!((pin["set"].as_str(), pin["new"].as_bool()), (Some("local/scratch_wasm"), Some(true)));
    assert!(h.grants.pinned("local/scratch_wasm", "scratch_wasm.gain", &one));
    assert_eq!(h.pins(Some("scratch_wasm")).len(), 1);
    assert_eq!(h.pins(None)[0]["sha256"], json!(one));

    // Not another digest than the build on disk, not native or Python code,
    // not a component the set does not have.
    let two = digest(b"\0asm build two");
    assert!(
        h.pin("scratch_wasm", "scratch_wasm.gain", &two, "t")
            .unwrap_err()
            .contains("only the build approved")
    );
    assert!(h.pin("tools", "tools.ui", &one, "t").unwrap_err().contains("only a WASM build"));
    assert!(
        h.pin("scratch_wasm", "scratch_wasm.nothing", &one, "t")
            .unwrap_err()
            .contains("no started component")
    );
    assert!(h.pin("scratch_wasm", "scratch_wasm.gain", "ABC", "t").unwrap_err().contains("not a SHA-256"));

    // A rebuild is another digest: the pin does not cover it.
    std::fs::write(dir.join("bin/gain.wasm"), b"\0asm build two").unwrap();
    assert!(!h.grants.pinned("local/scratch_wasm", "scratch_wasm.gain", &two));

    // Revocable by the short id, after the set is gone too.
    h.unload("scratch_wasm");
    assert_eq!(h.unpin("scratch_wasm", None, Some(&one)), 1);
    assert!(h.pins(None).is_empty());
}

#[test]
fn each_set_keeps_its_own_icons_and_a_bad_one_does_not_stop_it() {
    let tmp = Tmp::new("icons");
    let svg = |d: &str| {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="{d}"/></svg>"#)
    };
    let a = tmp.set("a", &set("a", "", &python("a.nodes", "a")));
    let b = tmp.set("b", &set("b", "", &python("b.nodes", "b")));
    std::fs::create_dir_all(a.join("icons")).unwrap();
    std::fs::create_dir_all(b.join("icons")).unwrap();
    std::fs::write(a.join("icons/star.svg"), svg("M1 1")).unwrap();
    std::fs::write(b.join("icons/star.svg"), svg("M2 2")).unwrap();
    std::fs::write(a.join("icons/bad.svg"), "<svg/>").unwrap();
    let before = weave_plugin::hash_plugin_dir(&a, true).unwrap();
    let mut p =
        Fake::default().with("a.nodes", vec![decl("ANode", &[])]).with("b.nodes", vec![decl("BNode", &[])]);
    let mut h = host();
    let report = h.load(std::slice::from_ref(&tmp.0), &mut p, &mut Always(true));
    assert_eq!(report.loaded(), ["local/a", "local/b"], "{:#?}", report.summary());
    let warned: Vec<_> = report.findings().into_iter().filter(|f| f.rule == "WL331").collect();
    assert_eq!(warned.len(), 1, "{:?}", report.summary());
    assert_eq!((warned[0].location.as_str(), warned[0].severity), ("icons/bad.svg", Severity::Warning));
    assert!(weave_plugin::rules().iter().any(|(rule, _, _)| *rule == "WL331"));

    let icons = h.icons();
    assert_eq!(icons.len(), 2);
    assert_eq!((&icons[0]["set"], &icons[0]["kinds"]), (&json!("local/a"), &json!(["ANode"])), "{icons:?}");
    let of = |icons: &[serde_json::Value], i: usize| icons[i]["icons"]["star"].as_str().unwrap().to_string();
    assert!(of(&icons, 0).contains("M1 1") && of(&icons, 1).contains("M2 2"), "{icons:?}");

    // The files are part of the set's digest.
    std::fs::write(a.join("icons/star.svg"), svg("M3 3")).unwrap();
    assert_ne!(weave_plugin::hash_plugin_dir(&a, true).unwrap(), before);
    // Read again, for the set named only; the warning follows the folder.
    std::fs::write(b.join("icons/star.svg"), svg("M4 4")).unwrap();
    std::fs::remove_file(a.join("icons/bad.svg")).unwrap();
    h.reload_icons(Some("a"));
    let icons = h.icons();
    assert!(of(&icons, 0).contains("M3 3") && of(&icons, 1).contains("M2 2"), "{icons:?}");
    assert!(!h.loaded["local/a"].findings.iter().any(|f| f.rule == "WL331"));
    h.reload_icons(None);
    assert!(of(&h.icons(), 1).contains("M4 4"));

    h.unload("a");
    assert_eq!(h.icons().len(), 1);
    assert_eq!(h.icons()[0]["set"], json!("local/b"));
}

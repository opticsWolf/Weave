//! The six load steps on sets written to a temporary directory, with a
//! provider that records what it was asked to do.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::json;
use weave_contracts::Policy;
use weave_core::declaration::Declaration;
use weave_lint::Severity;
use weave_plugin::{
    host_info, Always, Asker, Capabilities, Component, Grants, Host, Manifest, Outcome, Planned, Provider,
    ProviderKind, Started,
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
        "format": "weave-declaration-1", "kind": kind, "module": "test", "language": "python",
        "provider": "python", "source": "definition", "execution": "active",
        "meta": {"name": kind, "class": "Test", "description": "A test node."},
        "outputs": [{"name": "out", "datatype": "float", "description": ""}],
        "capabilities": capabilities, "state": {"api": 1},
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
    let info = host_info("0.1.3", &[ProviderKind::Python, ProviderKind::Native], &["weave-kernels"], Policy::default())
        .unwrap();
    let mut h = Host::new(info, Grants::in_memory());
    h.claim_host_kinds(&["PythonArithmeticNode".into()]).unwrap();
    h
}

fn set(id: &str, extra: &str, components: &str) -> String {
    format!("[plugin]\nid = \"{id}\"\nversion = \"1.2.0\"\nweave = \">=0.1, <0.2\"\n{extra}\n{components}")
}

fn python(id: &str, module: &str) -> String {
    format!("[[component]]\nid = \"{id}\"\nprovider = \"python\"\nmodule = \"{module}\"\ncontract = \"weave-node 1.0\"\n")
}

#[test]
fn sets_load_requirements_first_with_their_kinds_namespaced() {
    let tmp = Tmp::new("order");
    tmp.set("veil", &set("veil", "requires = [\"base >=1\"]", &python("veil.ui", "veil")));
    tmp.set("base", &set("base", "", &python("base.nodes", "base")));
    let mut p = Fake::default().with("veil.ui", vec![decl("SolveNode", &[])]).with("base.nodes", vec![decl("GridNode", &[])]);
    let mut h = host();
    let report = h.load(std::slice::from_ref(&tmp.0), &mut p, &mut Always(true));
    assert_eq!(report.loaded(), ["base", "veil"], "{:#?}", report.summary());
    assert_eq!(
        p.log,
        ["start base.nodes", "register base.nodes GridNode", "reconcile base 1",
         "start veil.ui", "register veil.ui SolveNode", "reconcile veil 1"]
    );
    assert_eq!(h.owner("SolveNode"), Some("veil"));
    assert_eq!(h.owner("veil:SolveNode"), Some("veil"));
    assert_eq!(h.owner("base:SolveNode"), None);
    assert_eq!(report.get("veil").unwrap().reconciled, 1);

    // Loading again does nothing.
    let again = h.load(std::slice::from_ref(&tmp.0), &mut p, &mut Always(true));
    assert!(again.sets.iter().all(|s| s.outcome == Outcome::AlreadyLoaded), "{:?}", again.summary());
    let state = h.to_json();
    assert_eq!(state["sets"][1]["kinds"], json!(["veil:SolveNode"]));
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
        report.get(id).unwrap().findings.iter().filter(|f| f.severity == Severity::Error).map(|f| f.rule.clone()).collect()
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
    tmp.set("sets/silk", &(set("silk", "", &python("silk.nodes", "silk")) + "[capabilities]\nsecrets = [\"openai\"]\n"));
    let roots = [tmp.0.join("sets")];
    let mut p = Fake::default().with("veil.ui", vec![decl("SolveNode", &["net"])]).with("silk.nodes", vec![decl("AgentNode", &[])]);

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
    assert_eq!(asked.0, ["silk: read the credentials openai", "veil: reach refractiveindex.info; run threads of its own"]);
    assert_eq!(report.loaded(), ["veil"]);
    assert_eq!(report.get("silk").unwrap().findings[0].rule, "WL314");
    assert!(grants_file.is_file(), "the answers are kept with the project");

    // A new host on the same project asks nothing: veil loads, silk stays refused.
    let mut h2 = Host::new(host().info, Grants::open(&grants_file).unwrap());
    let mut never = Recorder(Vec::new(), true);
    let report = h2.load(&roots, &mut p, &mut never);
    assert!(never.0.is_empty(), "{:?}", never.0);
    assert_eq!(report.loaded(), ["veil"]);
    assert!(report.get("silk").unwrap().findings[0].message.contains("refused"));
    assert_eq!(h2.loaded["veil"].granted.names(), ["net", "threads"]);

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
    assert!(f.iter().any(|f| f.rule == "WL319" && f.kind == "SolveNode" && f.message.contains("fs, net")), "{f:?}");
    assert_eq!(report.refused(), ["veil"]);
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
    assert!(h.loaded["veil"].skipped[0].1.contains("not compiled into this Weave"));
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
    let rule = |id: &str| report.get(id).unwrap().findings[0].rule.clone();
    assert_eq!(rule("next"), "WL401", "1.1 is stable now, so its draft no longer binds");
    assert!(report.get("next").unwrap().findings[0].message.contains("stable"));
    assert_eq!(rule("later"), "WL401", "1.9 is not in this Weave's table");
    assert_eq!(rule("old"), "WL401");
    assert!(report.get("old").unwrap().findings[0].message.contains("binds weave-node 1.0"));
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
    assert_eq!(weave_plugin::python_package_dir(Path::new("/p/veil-set"), "veil.nodes"), Path::new("/p/veil-set/veil"));
}

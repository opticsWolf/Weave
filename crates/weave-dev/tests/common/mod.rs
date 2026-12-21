// SPDX-License-Identifier: AGPL-3.0-only

//! The `compile_m7*` gates' shared harness: a `.weave` file built in Rust, a
//! scratch folder, the build cache the emitted projects share, and a
//! `cargo tree` of one of them.
//!
//! Each gate file used to carry its own copy of these -- the same `Node` and
//! `Graph` builders, the same `TempDir`, the same `build_cache` and the same
//! `crates`/`cargo_tree` pair -- and the copies drifted (the `cargo tree`
//! in `compile_m7_1` had no online fallback where `compile_m7_2`'s had one).
//! They live here once, and each gate keeps only what is its own: the graph
//! it compiles and the invariants it holds the result to.
//!
//! A gate file pulls this in with `mod common;`. Not every gate uses every
//! helper, so the module allows dead code rather than making each gate
//! re-declare the ones it needs.

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value as J, json};

// --- a `.weave` file on disk ------------------------------------------------

/// A node of a test graph, as a `.weave` file saves it under `document`.
pub struct Node {
    uid: String,
    class: String,
    title: String,
    inputs: Vec<(String, String)>,
    outputs: Vec<(String, String)>,
    params: Vec<(String, J)>,
}

impl Node {
    pub fn new(uid: &str, class: &str) -> Node {
        Node {
            uid: uid.into(),
            class: class.into(),
            title: class.into(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            params: Vec::new(),
        }
    }

    pub fn titled(mut self, title: &str) -> Node {
        self.title = title.into();
        self
    }

    pub fn ports(mut self, inputs: &[(&str, &str)], outputs: &[(&str, &str)]) -> Node {
        self.inputs = inputs.iter().map(|(n, t)| ((*n).to_string(), (*t).to_string())).collect();
        self.outputs = outputs.iter().map(|(n, t)| ((*n).to_string(), (*t).to_string())).collect();
        self
    }

    pub fn param(mut self, name: &str, value: J) -> Node {
        self.params.push((name.into(), value));
        self
    }

    pub fn to_json(&self) -> J {
        json!({
            "id": self.uid,
            "class": self.class,
            "document": {
                "uid": self.uid,
                "class": self.class,
                "title": self.title,
                "state": "NORMAL",
                "recorded": false,
                "inputs": self.inputs,
                "outputs": self.outputs,
                "params": J::Object(self.params.iter().cloned().collect::<serde_json::Map<String, J>>()),
            },
        })
    }
}

/// A test graph, saved as `weave-document-1`.
pub struct Graph {
    nodes: Vec<Node>,
    wires: Vec<(String, String, String, String)>,
    /// The `panels.static` entries: an M7 `mirror` or an M7.2 layout surface.
    panels: Vec<J>,
}

impl Graph {
    pub fn new() -> Graph {
        Graph { nodes: Vec::new(), wires: Vec::new(), panels: Vec::new() }
    }

    pub fn node(mut self, node: Node) -> Graph {
        self.nodes.push(node);
        self
    }

    pub fn wire(mut self, src: &str, src_port: &str, dst: &str, dst_port: &str) -> Graph {
        self.wires.push((src.into(), src_port.into(), dst.into(), dst_port.into()));
        self
    }

    /// Mirror *uid* into the window under its own title, as an M7 layout does.
    pub fn mirror(mut self, uid: &str) -> Graph {
        self.panels.push(json!({"node_uuid": uid, "title": uid}));
        self
    }

    /// Mirror *uid* into *section* at *order*, the way an M7.2 layout does.
    pub fn surface(mut self, uid: &str, title: &str, section: &str, order: i32) -> Graph {
        self.panels.push(json!({
            "node_uuid": uid,
            "title": title,
            "section": section,
            "order": order,
        }));
        self
    }

    pub fn text(&self) -> String {
        let nodes: Vec<J> = self.nodes.iter().map(Node::to_json).collect();
        let connections: Vec<J> = self
            .wires
            .iter()
            .map(|(src, src_port, dst, dst_port)| {
                json!({"source_node_id": src, "target_node_id": dst,
                       "source_port_name": src_port, "target_port_name": dst_port, "type": "NodeTrace"})
            })
            .collect();
        serde_json::to_string_pretty(&json!({
            "format": "weave-document-1",
            "meta": {"version": "4.3"},
            "panels": {"dynamic": [], "static": self.panels},
            "groups": [],
            "nodes": nodes,
            "connections": connections,
        }))
        .expect("a graph serializes")
    }

    /// Write the graph into *dir* as *name*.
    pub fn write(&self, dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, self.text()).expect("a graph file");
        path
    }
}

// --- scratch space and the shared build cache -------------------------------

/// A temporary folder, removed when the test ends.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// A fresh folder named after *tag*. Each gate is its own test binary, so
    /// the process id keeps three gates' folders apart and `NEXT` keeps each
    /// test in one gate apart from its siblings.
    pub fn new(tag: &str) -> TempDir {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("weave-m7-{}-{tag}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("a temp dir");
        TempDir { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// Write *text* into the folder as *name*, creating any parent it names.
    pub fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.path.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("a temp subdir");
        }
        fs::write(&path, text).expect("a temp file");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// The target directory named *name*, created on first use: `weave-core` and
/// the suites compile into it once, then each graph is an incremental build.
/// It is a name rather than a `OnceLock` so a second gate can keep its own
/// cache and the two never queue on one cargo lock.
pub fn build_cache(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(name);
    fs::create_dir_all(&dir).expect("the shared build cache");
    dir
}

/// Every crate name a `cargo tree --prefix none` lists, once each: the
/// dependency check compares names, not substrings (`dtoa-short` is not `ort`).
pub fn crates(tree: &str) -> Vec<String> {
    let mut names: Vec<String> = tree
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| !name.is_empty())
        .map(|name| name.to_string())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// An emitted project's dependency tree, one crate per line.
///
/// `--offline` keeps the check off the network when the machine already holds
/// every crate Weave builds with; a host that has never resolved GPUI's tree
/// is asked to fetch it instead of failing the gate on a cold cache.
pub fn cargo_tree(project: &Path) -> String {
    let manifest = project.join("Cargo.toml");
    let run = |offline: bool| {
        let mut cmd = Command::new(env!("CARGO"));
        cmd.args(["tree", "--manifest-path"]).arg(&manifest).args(["--prefix", "none", "--no-dedupe"]);
        if offline {
            cmd.arg("--offline");
        }
        cmd.output().expect("cargo tree runs")
    };
    let first = run(true);
    if first.status.success() {
        return String::from_utf8_lossy(&first.stdout).into_owned();
    }
    let second = run(false);
    assert!(
        second.status.success(),
        "cargo tree failed:\n{}\n{}{}",
        String::from_utf8_lossy(&first.stderr),
        String::from_utf8_lossy(&second.stderr),
        String::from_utf8_lossy(&second.stdout)
    );
    String::from_utf8_lossy(&second.stdout).into_owned()
}

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! C guests for the WASM tests: bindings from the contract's WIT
//! (`wit-bindgen c`), compiled by zig (PyPI's `ziglang`) for wasm32-wasi,
//! made a component with the WASI reactor adapter (`wit-component`).
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;

/// The contract folder of a weave-node revision.
pub fn wit_dir_major(major: u32, minor: u32) -> PathBuf {
    let base = super::workspace().join("crates/weave-contracts/contracts/weave-node");
    let exact = base.join(format!("{major}.{minor}"));
    if exact.is_dir() { exact } else { base.join(format!("{major}.{minor}-draft")) }
}

/// The contract folder of weave-node 1.*minor*.
pub fn wit_dir(minor: u32) -> PathBuf {
    wit_dir_major(1, minor)
}

/// Write the C bindings of the `node` world of *wit* into *out*.
pub fn c_bindings(wit: &Path, out: &Path) {
    let mut resolve = wit_parser::Resolve::default();
    let (pkg, _) = resolve.push_dir(wit).unwrap();
    let world = resolve.select_world(&[pkg], Some("node")).unwrap();
    let mut files = wit_bindgen_core::Files::default();
    wit_bindgen_c::Opts::default().build().generate(&resolve, world, &mut files).unwrap();
    std::fs::create_dir_all(out).unwrap();
    for (name, bytes) in files.iter() {
        std::fs::write(out.join(name), bytes).unwrap();
    }
}

/// The zig command (`python3 -m ziglang`), if zig is installed.
pub fn zig() -> Option<Vec<String>> {
    let ok = Command::new("python3").args(["-m", "ziglang", "version"]).output().map(|o| o.status.success());
    matches!(ok, Ok(true)).then(|| vec!["python3".into(), "-m".into(), "ziglang".into()])
}

/// Build *source* (a C file using the `node` world's bindings of
/// weave-node 1.*minor*) into a component at *out*. Returns how long the
/// compile and the componentizing took.
pub fn build_c_guest(source: &Path, minor: u32, out: &Path) -> std::time::Duration {
    build_c_guest_in(source, &wit_dir(minor), out)
}

/// Build *source* against one exact weave-node revision's `node` world.
pub fn build_c_guest_major(source: &Path, major: u32, minor: u32, out: &Path) -> std::time::Duration {
    build_c_guest_in(source, &wit_dir_major(major, minor), out)
}

/// A world of weave-node 1.1 that also imports the WASI sockets a client
/// needs (`world node` of package `weave-test:net`), written into *dir*.
pub fn net_world(dir: &Path) -> PathBuf {
    let deps = dir.join("deps");
    let node = deps.join("weave-node");
    std::fs::create_dir_all(&node).unwrap();
    for e in std::fs::read_dir(wit_dir(1)).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "wit") {
            std::fs::copy(&p, node.join(p.file_name().unwrap())).unwrap();
        }
    }
    let wasi = Path::new(env!("CARGO_MANIFEST_DIR")).join("wit/wasi-lookup/deps");
    for f in ["io.wit", "clocks.wit", "sockets.wit"] {
        std::fs::copy(wasi.join(f), deps.join(f)).unwrap();
    }
    std::fs::write(
        dir.join("world.wit"),
        "package weave-test:net;\n\nworld node {\n  include weave:node/node@1.1.0;\n  \
         import wasi:sockets/instance-network@0.2.12;\n  import wasi:sockets/ip-name-lookup@0.2.12;\n  \
         import wasi:sockets/tcp-create-socket@0.2.12;\n  import wasi:sockets/tcp@0.2.12;\n  \
         import wasi:io/poll@0.2.12;\n}\n",
    )
    .unwrap();
    dir.to_path_buf()
}

/// Build *source* against the `node` world of the WIT folder *wit*.
pub fn build_c_guest_in(source: &Path, wit: &Path, out: &Path) -> std::time::Duration {
    let t = std::time::Instant::now();
    let zig = zig().expect("zig (pip install ziglang)");
    let bindings = out.with_extension("bindings");
    c_bindings(wit, &bindings);
    let module = out.with_extension("core.wasm");
    let mut cmd = Command::new(&zig[0]);
    cmd.args(&zig[1..])
        .args([
            "cc",
            "-target",
            "wasm32-wasi",
            "-mexec-model=reactor",
            "-O2",
            "-Wall",
            "-Wno-unused-function",
        ])
        .arg("-I")
        .arg(&bindings)
        .arg(source)
        .arg(bindings.join("node.c"))
        .arg(bindings.join("node_component_type.o"))
        .arg("-o")
        .arg(&module);
    let o = cmd.output().unwrap();
    assert!(o.status.success(), "zig cc:\n{}", String::from_utf8_lossy(&o.stderr));
    let bytes = std::fs::read(&module).unwrap();
    let component = wit_component::ComponentEncoder::default()
        .module(&bytes)
        .unwrap()
        .adapter(
            wasi_preview1_component_adapter_provider::WASI_SNAPSHOT_PREVIEW1_ADAPTER_NAME,
            wasi_preview1_component_adapter_provider::WASI_SNAPSHOT_PREVIEW1_REACTOR_ADAPTER,
        )
        .unwrap()
        .validate(true)
        .encode()
        .unwrap();
    std::fs::write(out, component).unwrap();
    t.elapsed()
}

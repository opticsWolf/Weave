//! C guests for the WASM tests: bindings from the contract's WIT
//! (`wit-bindgen c`), compiled by zig (PyPI's `ziglang`) for wasm32-wasi,
//! made a component with the WASI reactor adapter (`wit-component`).
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;

/// The contract folder of a weave-node revision.
pub fn wit_dir(minor: u32) -> PathBuf {
    let base = super::workspace().join("crates/weave-contracts/contracts/weave-node");
    let exact = base.join(format!("1.{minor}"));
    if exact.is_dir() {
        exact
    } else {
        base.join(format!("1.{minor}-draft"))
    }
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
    let t = std::time::Instant::now();
    let zig = zig().expect("zig (pip install ziglang)");
    let gen = out.with_extension("bindings");
    c_bindings(&wit_dir(minor), &gen);
    let module = out.with_extension("core.wasm");
    let mut cmd = Command::new(&zig[0]);
    cmd.args(&zig[1..])
        .args(["cc", "-target", "wasm32-wasi", "-mexec-model=reactor", "-O2", "-Wall", "-Wno-unused-function"])
        .arg("-I")
        .arg(&gen)
        .arg(source)
        .arg(gen.join("node.c"))
        .arg(gen.join("node_component_type.o"))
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

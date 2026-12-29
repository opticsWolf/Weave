// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

use std::process::Command;

#[test]
fn cli_checks_multiple_crate_folders_with_one_summary() {
    let base = std::env::temp_dir().join(format!("weave-lint-rust-cli-multi-{}", std::process::id()));
    let dir_a = base.join("a");
    let dir_b = base.join("b");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(dir_a.join("src")).unwrap();
    std::fs::create_dir_all(dir_b.join("src")).unwrap();
    std::fs::write(
        dir_a.join("src/lib.rs"),
        "pub struct NodeA;\nimpl Kernel for NodeA {\n    fn compute(&mut self, _i: &ValueMap, _c: &mut Context) -> Result<KernelOutput, KernelError> {\n        println!(\"from a\");\n        Ok(KernelOutput::Nothing)\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir_b.join("src/lib.rs"),
        "pub struct NodeB;\nimpl Kernel for NodeB {\n    fn compute(&mut self, _i: &ValueMap, _c: &mut Context) -> Result<KernelOutput, KernelError> {\n        println!(\"from b\");\n        Ok(KernelOutput::Nothing)\n    }\n}\n",
    )
    .unwrap();
    let bin = env!("CARGO_BIN_EXE_weave-lint-rust");
    let out = Command::new(bin).arg("--no-clippy").arg(&dir_a).arg(&dir_b).output().unwrap();
    let _ = std::fs::remove_dir_all(&base);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stdout.contains("[NodeA]") && stdout.contains("[NodeB]"), "stdout: {stdout}");
    assert!(stderr.contains("2 node(s), 2 error(s), 0 warning(s), 0 note(s)"), "stderr: {stderr}");
    assert_eq!(out.status.code(), Some(2));
}

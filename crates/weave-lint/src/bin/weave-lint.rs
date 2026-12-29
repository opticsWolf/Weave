// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-lint`: lint node declarations (tier 1).
//!
//! ```text
//! weave-lint [OPTIONS] FILE...
//!   FILE                  JSON: a declaration, a list, or {"declarations": [...]};
//!                         "-" reads standard input
//!   --plugin NAME         the plugin set, for the findings
//!   --types FILE|LIST     known port types: a JSON list, or comma separated
//!   --classes FILE        agreed bundled classes/groups (enables WL151 and WL153)
//!   --manifest FILE       check against a state manifest (node_state_manifest.json)
//!   --update-manifest     record the declarations' signatures in the manifest
//!   --require-docs        ratchet documentation coverage against a baseline file
//!   --docs-baseline FILE  the documentation baseline (default: weave_lint/node_docs_baseline.json)
//!   --update-docs-baseline  record the declarations' missing docs in the baseline
//!   --run-examples        tier 2: run each example through the native kernel
//!   --format text|json|sarif
//!   --native              also lint the native kernels' declarations
//! ```
//!
//! Exits 1 when there is an error finding, 2 on a usage or input error.

use std::collections::HashSet;
use std::io::Read;
use std::process::ExitCode;

use weave_core::declaration::Declaration;
use weave_core::kernels::Catalog;
use weave_lint::{
    Options, Severity, check_docs, check_manifest, docs_baseline, lint_all, parse_classes,
    parse_declarations, run_examples, to_sarif, to_text, unknown_meta_fields, update_manifest,
};

fn read(path: &str) -> Result<String, String> {
    if path == "-" {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text).map_err(|e| e.to_string())?;
        return Ok(text);
    }
    std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))
}

fn run() -> Result<bool, String> {
    let mut args = std::env::args().skip(1);
    let (mut files, mut format, mut manifest, mut update, mut native) =
        (Vec::new(), "text".to_string(), None, false, false);
    let (mut run_example_checks, mut require_docs, mut docs_baseline_path, mut update_docs) =
        (false, false, None, false);
    let mut opts = Options::default();
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--plugin" => opts.plugin = value("--plugin")?,
            "--format" => format = value("--format")?,
            "--manifest" => manifest = Some(value("--manifest")?),
            "--update-manifest" => update = true,
            "--require-docs" => require_docs = true,
            "--docs-baseline" => docs_baseline_path = Some(value("--docs-baseline")?),
            "--update-docs-baseline" => update_docs = true,
            "--run-examples" => run_example_checks = true,
            "--native" => native = true,
            "--types" => {
                let spec = value("--types")?;
                let names: Vec<String> = if std::path::Path::new(&spec).is_file() {
                    serde_json::from_str(&read(&spec)?).map_err(|e| format!("{spec}: {e}"))?
                } else {
                    spec.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
                };
                opts.known_types = Some(names.into_iter().collect::<HashSet<_>>());
            }
            "--classes" => {
                let path = value("--classes")?;
                let text = read(&path)?;
                let val: serde_json::Value =
                    serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?;
                opts.classes = Some(parse_classes(&val).map_err(|e| format!("{path}: {e}"))?);
            }
            "-h" | "--help" => {
                println!(
                    "usage: weave-lint [--plugin NAME] [--types FILE|LIST] [--classes FILE] \
                          [--manifest FILE [--update-manifest]] [--require-docs [--docs-baseline FILE | \
                          --update-docs-baseline]] [--run-examples] [--format text|json|sarif] \
                          [--native] FILE..."
                );
                return Ok(true);
            }
            other if other.starts_with("--") => return Err(format!("unknown option {other}")),
            _ => files.push(arg),
        }
    }
    let mut decls: Vec<Declaration> = Vec::new();
    let mut meta_findings = Vec::new();
    for file in &files {
        let text = read(file)?;
        meta_findings.extend(unknown_meta_fields(&text, &opts).map_err(|e| format!("{file}: {e}"))?);
        decls.extend(parse_declarations(&text).map_err(|e| format!("{file}: {e}"))?);
    }
    if native {
        let catalog = Catalog::builtin();
        for kind in catalog.kinds() {
            decls.push(catalog.get(kind).expect("listed").declaration.clone());
        }
    }
    let mut findings = meta_findings;
    findings.extend(lint_all(&decls, &opts));
    if let Some(path) = &manifest {
        let text = read(path)?;
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?;
        if update {
            let updated = update_manifest(&value, &decls)?;
            let mut buf = Vec::new();
            let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
            let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
            serde::Serialize::serialize(&updated, &mut ser).map_err(|e| e.to_string())?;
            let mut out = String::from_utf8(buf).map_err(|e| e.to_string())?;
            out.push('\n');
            std::fs::write(path, out).map_err(|e| format!("{path}: {e}"))?;
            eprintln!("weave-lint: recorded {} declaration(s) in {path}", decls.len());
        } else {
            findings.extend(check_manifest(&value, &decls, &opts)?);
        }
    }
    if run_example_checks {
        findings.extend(run_examples(&decls, &opts));
    }
    if require_docs || update_docs || docs_baseline_path.is_some() {
        let path = docs_baseline_path.unwrap_or_else(|| "weave_lint/node_docs_baseline.json".into());
        if update_docs {
            let baseline = docs_baseline(&decls);
            let mut out = serde_json::to_string_pretty(&baseline).map_err(|e| e.to_string())?;
            out.push('\n');
            std::fs::write(&path, out).map_err(|e| format!("{path}: {e}"))?;
            eprintln!("weave-lint: recorded documentation baseline in {path}");
        } else {
            let text = read(&path)?;
            let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?;
            findings.extend(check_docs(&decls, &value, &opts)?);
        }
    }
    match format.as_str() {
        "json" => println!("{}", serde_json::to_string_pretty(&findings).map_err(|e| e.to_string())?),
        "sarif" => {
            println!("{}", serde_json::to_string_pretty(&to_sarif(&findings)).map_err(|e| e.to_string())?)
        }
        "text" => {
            print!("{}", to_text(&findings));
            let count = |s| findings.iter().filter(|f| f.severity == s).count();
            eprintln!(
                "weave-lint: {} declaration(s), {} error(s), {} warning(s), {} note(s)",
                decls.len(),
                count(Severity::Error),
                count(Severity::Warning),
                count(Severity::Info)
            );
        }
        other => return Err(format!("unknown format {other:?} (text, json, sarif)")),
    }
    Ok(!findings.iter().any(|f| f.severity == Severity::Error))
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("weave-lint: {e}");
            ExitCode::from(2)
        }
    }
}

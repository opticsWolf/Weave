// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-component`: the manifest entry of a built component (P4, "the
//! build tool writes the manifest's contract entry").
//!
//! ```text
//! weave-component ARTEFACT --provider native|process|wasm [--id ID] [--path REL]
//!                 [--pin] [--write SET_DIR] [--declarations FILE]
//! ```
//!
//! It opens *ARTEFACT* as the host would, under each stable `weave-node`
//! revision with a binding for the provider, newest first, and prints the
//! `[[component]]` entry for the first that binds: the revision, every kind
//! the build declares, and with `--pin` its SHA-256 (a pinned build does
//! not hot-reload). With `--write`, the entry goes into `SET_DIR`'s
//! `weave-plugin.toml`, replacing the component with the same id. The id
//! defaults to `<set id>.kernels` (with `--write`) or the artefact's stem;
//! the path to `bin/<artefact name>` (with `--write`, where the artefact is
//! copied) or the artefact as given.
//!
//! With `--declarations`, the build's declarations (`{"declarations":
//! [...]}`, weave-declaration-1) go to *FILE* (`-`: standard output, in
//! place of the entry unless `--write` is given), for tier 1 to lint what
//! was built.
//!
//! Exit status: 0 written or printed, 2 when nothing binds or the
//! manifest cannot be written.

use std::path::{Path, PathBuf};

use weave_contracts::{ContractRef, Status};
use weave_plugin::{Component, ProviderKind};

fn usage() -> ! {
    eprintln!(
        "usage: weave-component ARTEFACT --provider native|process|wasm [--id ID] [--path REL] [--pin] [--write SET_DIR] [--declarations FILE]"
    );
    std::process::exit(2)
}

fn fail(message: String) -> ! {
    eprintln!("weave-component: {message}");
    std::process::exit(2)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut artefact, mut provider, mut id, mut rel, mut pin, mut write) =
        (None, None, None, None, false, None);
    let mut declarations: Option<String> = None;
    while let Some(a) = args.next() {
        let mut value = || args.next().unwrap_or_else(|| usage());
        match a.as_str() {
            "--provider" => provider = Some(value()),
            "--id" => id = Some(value()),
            "--path" => rel = Some(value()),
            "--pin" => pin = true,
            "--write" => write = Some(PathBuf::from(value())),
            "--declarations" => declarations = Some(value()),
            "-h" | "--help" => usage(),
            other if artefact.is_none() => artefact = Some(PathBuf::from(other)),
            _ => usage(),
        }
    }
    let artefact = artefact.unwrap_or_else(|| usage());
    let provider = provider
        .as_deref()
        .and_then(ProviderKind::parse)
        .filter(|p| *p != ProviderKind::Python)
        .unwrap_or_else(|| usage());
    let artefact =
        std::fs::canonicalize(&artefact).unwrap_or_else(|e| fail(format!("{}: {e}", artefact.display())));
    let name = artefact.file_name().and_then(|n| n.to_str()).unwrap_or("artefact").to_string();

    // The set this goes into, if any.
    let set_id = write.as_ref().map(|dir| {
        let text = std::fs::read_to_string(dir.join(weave_plugin::FILE_NAME))
            .unwrap_or_else(|e| fail(format!("{}: {e}", dir.display())));
        let (m, findings) = weave_plugin::parse(&text, weave_contracts::Policy::from_env());
        m.map(|m| m.id).unwrap_or_else(|| {
            fail(findings.iter().map(|f| format!("{} {}", f.rule, f.message)).collect::<Vec<_>>().join("; "))
        })
    });
    let id = id.unwrap_or_else(|| match &set_id {
        Some(s) => format!("{s}.kernels"),
        None => artefact
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("kernels")
            .trim_start_matches("lib")
            .to_string(),
    });
    let rel = rel.unwrap_or_else(|| {
        if write.is_some() { format!("bin/{name}") } else { artefact.display().to_string() }
    });

    let (entry, kinds, decls) = describe(&artefact, provider, &id, &rel, pin).unwrap_or_else(|e| fail(e));
    if let Some(out) = &declarations {
        let text = serde_json::json!({"declarations": decls}).to_string();
        if out == "-" {
            println!("{text}");
        } else {
            std::fs::write(out, text).unwrap_or_else(|e| fail(format!("{out}: {e}")));
        }
        if write.is_none() && out == "-" {
            return;
        }
    }
    match write {
        None => print!("{entry}"),
        Some(dir) => {
            let target = dir.join(&rel);
            if target != artefact {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)
                        .unwrap_or_else(|e| fail(format!("{}: {e}", parent.display())));
                }
                std::fs::copy(&artefact, &target)
                    .unwrap_or_else(|e| fail(format!("{}: {e}", target.display())));
            }
            let path = dir.join(weave_plugin::FILE_NAME);
            let text =
                std::fs::read_to_string(&path).unwrap_or_else(|e| fail(format!("{}: {e}", path.display())));
            std::fs::write(&path, put_component(&text, &id, &entry))
                .unwrap_or_else(|e| fail(format!("{}: {e}", path.display())));
            eprintln!("{}: {id} ({} kinds)", path.display(), kinds);
        }
    }
}

/// The entry for the newest stable revision *artefact* binds under.
fn describe(
    artefact: &Path,
    provider: ProviderKind,
    id: &str,
    rel: &str,
    pin: bool,
) -> Result<(String, usize, serde_json::Value), String> {
    let dir = artefact.parent().unwrap_or(Path::new("."));
    let mut revisions: Vec<_> =
        weave_contracts::revisions("weave-node").filter(|r| r.status == Status::Stable).collect();
    revisions.sort_by_key(|r| std::cmp::Reverse((r.major, r.minor)));
    let mut tried = Vec::new();
    for rev in revisions {
        let contract: ContractRef = rev.name().parse().map_err(|e: weave_contracts::Refused| e.message)?;
        let component = Component {
            service: false,
            args: Vec::new(),
            id: id.to_string(),
            provider,
            crate_name: None,
            path: Some(artefact.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string()),
            module: None,
            contract,
            nodes: Vec::new(),
            sha256: None,
        };
        let place = weave_provider::Place { set_dir: dir.to_path_buf(), ..Default::default() };
        match weave_provider::open(&place, &component, 1) {
            Ok(backend) => {
                let kinds: Vec<String> =
                    backend.declarations().iter().map(|d| format!("{:?}", d.kind)).collect();
                let mut entry = format!(
                    "[[component]]\nid = {id:?}\nprovider = {:?}\npath = {rel:?}\ncontract = {:?}\nnodes = [{}]\n",
                    provider.as_str(),
                    rev.name(),
                    kinds.join(", ")
                );
                if pin {
                    entry.push_str(&format!(
                        "sha256 = {:?}\n",
                        weave_provider::backend::file_digest(artefact)?
                    ));
                }
                let decls = serde_json::to_value(backend.declarations()).map_err(|e| e.to_string())?;
                return Ok((entry, kinds.len(), decls));
            }
            Err(e) => tried.push(format!("{}: {e}", rev.name())),
        }
    }
    Err(format!("{} binds under no stable weave-node revision ({})", artefact.display(), tried.join("; ")))
}

/// *text* with the `[[component]]` whose id is *id* replaced by *entry*, or
/// *entry* appended.
fn put_component(text: &str, id: &str, entry: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let header = |l: &str| l.trim_start().starts_with('[');
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() == "[[component]]" {
            let end = (i + 1..lines.len()).find(|&j| header(lines[j])).unwrap_or(lines.len());
            let ours = lines[i + 1..end].iter().any(|l| {
                let l = l.trim();
                l.starts_with("id")
                    && l.split_once('=').is_some_and(|(_, v)| v.trim().trim_matches('"') == id)
            });
            if ours {
                // Keep the blank lines that separated it from what follows.
                let mut stop = end;
                while stop > i + 1 && lines[stop - 1].trim().is_empty() {
                    stop -= 1;
                }
                let mut out: Vec<String> = lines[..i].iter().map(|l| l.to_string()).collect();
                out.push(entry.trim_end().to_string());
                out.extend(lines[stop..].iter().map(|l| l.to_string()));
                return out.join("\n") + "\n";
            }
            i = end;
        } else {
            i += 1;
        }
    }
    let mut out = text.trim_end().to_string();
    out.push_str("\n\n");
    out.push_str(entry);
    out
}

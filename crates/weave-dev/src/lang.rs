// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The languages besides Rust: C and C++ native libraries (`weave_node.h`),
//! TypeScript and Python process nodes (`process.md`, run from source).
//!
//! * **C / C++**: the scaffold implements every function `weave_node.h`
//!   declares; `build` compiles `src/` into the shared library the manifest
//!   names (MSVC's `cl` found through the registry on Windows, `$CC` /
//!   `$CXX` or `cc` / `c++` elsewhere).
//! * **TypeScript**: the scaffold is `src/nodes.ts` and the protocol in
//!   `src/weave_node.ts`, vendored from the SDK at `sdk/ts/src/index.ts` so a
//!   set and `@opticswolf/weave-node` are the same module; Weave runs it as
//!   `node src/nodes.ts` (Node 23.6 or later strips the types), so there is
//!   nothing to build.
//! * **Python**: a `NodeDef` file served by `weave_node.worker`.
//!
//! Tier 3 for them, beside the external tools when they are installed
//! (`clang-tidy`, `tsc`, Ruff through `weave_node.lint`):
//!
//! * `WL530` (error): `node --check` says the file does not parse;
//! * `WL531` (error): TypeScript node code writes `process.stdout`, the
//!   child process's protocol;
//! * `WL541` (error): C / C++ node code writes standard output (`printf`,
//!   `puts`, `std::cout`, `stdout`): a library runs inside Weave, whose
//!   standard output is the control API's when it serves over stdio.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value as Json;
use weave_lint::{Finding, Severity};

use crate::{note, Built, Scaffolded};

/// `(rule, severity, summary)` of the rules this module adds.
pub const RULES: &[(&str, &str, &str)] = &[
    ("WL530", "error", "the TypeScript file does not parse"),
    ("WL531", "error", "TypeScript node code writes process.stdout, the process protocol"),
    ("WL541", "error", "C/C++ node code writes standard output, the control API's when Weave serves stdio"),
];

/// A node project's language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Rust,
    C,
    Cpp,
    Ts,
    Python,
}

impl Lang {
    pub fn parse(text: &str) -> Option<Lang> {
        match text {
            "rust" | "rs" => Some(Lang::Rust),
            "c" => Some(Lang::C),
            "cpp" | "c++" | "cxx" => Some(Lang::Cpp),
            "ts" | "typescript" => Some(Lang::Ts),
            "python" | "py" => Some(Lang::Python),
            _ => None,
        }
    }

    /// What the project in *dir* is written in: a `Cargo.toml` is Rust,
    /// C++ or C sources under `src/` are C++ or C, else the script a
    /// process component of the set manifest runs.
    pub fn detect(dir: &Path) -> Option<Lang> {
        if dir.join("Cargo.toml").is_file() {
            return Some(Lang::Rust);
        }
        let sources = files_with(&dir.join("src"), &["c", "cpp", "cc", "cxx"]);
        if sources.iter().any(|p| !has_ext(p, &["c"])) {
            return Some(Lang::Cpp);
        }
        if !sources.is_empty() {
            return Some(Lang::C);
        }
        let scripts = component_scripts(dir);
        if scripts.iter().any(|p| weave_provider::process::is_javascript(p)) {
            return Some(Lang::Ts);
        }
        if scripts.iter().any(|p| weave_provider::process::is_python(p)) {
            return Some(Lang::Python);
        }
        None
    }
}

fn has_ext(p: &Path, exts: &[&str]) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| exts.contains(&e))
}

/// The files directly in *dir* with one of *exts*, sorted.
fn files_with(dir: &Path, exts: &[&str]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && has_ext(p, exts))
        .collect();
    out.sort();
    out
}

/// The scripts the set manifest in *dir* runs (process components whose
/// artefact is a Python or JavaScript file).
fn component_scripts(dir: &Path) -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string(dir.join(weave_plugin::FILE_NAME)) else { return Vec::new() };
    let (Some(manifest), _) = weave_plugin::parse(&text, crate::policy(false)) else { return Vec::new() };
    manifest
        .components
        .iter()
        .filter_map(|c| c.path.as_deref())
        .map(|p| dir.join(p))
        .filter(|p| weave_provider::process::is_script(p))
        .collect()
}

// ── scaffold ─────────────────────────────────────────────────────────────

const HEADER: &str = include_str!("../../weave-contracts/contracts/weave-node/1.3/weave_node.h");
const C_NODE: &str = include_str!("../templates/c/node.c");
const CPP_NODE: &str = include_str!("../templates/c/node.cpp");
/// The TypeScript protocol, vendored from the SDK rather than copied: a
/// scaffolded set and `@opticswolf/weave-node` are one module, written as
/// `src/weave_node.ts` so a set imports it without an install.
const TS_RUNTIME: &str = include_str!("../../../sdk/ts/src/index.ts");
const TS_NODE: &str = include_str!("../templates/ts/nodes.ts");
const PY_NODE: &str = include_str!("../templates/python/nodes.py");

/// The library file a C or C++ set builds: `bin/<prefix><id><suffix>`.
pub fn library_file(id: &str) -> String {
    format!("{}{}{}", std::env::consts::DLL_PREFIX, id, std::env::consts::DLL_SUFFIX)
}

/// A set manifest with one component.
pub(crate) fn manifest(
    id: &str,
    name: &str,
    provider: &str,
    path: &str,
    kind: &str,
    threads: bool,
) -> String {
    let caps = if threads { "\n[capabilities]\nthreads = true\n" } else { "" };
    format!(
        r#"format = "weave-plugin 1.1"

[plugin]
publisher = "{publisher}"
id = "{id}"
version = "0.1.0"
weave = ">=0.1, <0.2"
name = "{name}"
{caps}
[[component]]
id = "{id}.nodes"
provider = "{provider}"
path = "{path}"
contract = "{contract}"
nodes = ["{kind}"]
"#,
        publisher = weave_plugin::LOCAL_PUBLISHER,
        contract = crate::CONTRACT,
    )
}

const TSCONFIG: &str = r#"{
  "compilerOptions": {
    "target": "es2022",
    "module": "nodenext",
    "moduleResolution": "nodenext",
    "allowImportingTsExtensions": true,
    "erasableSyntaxOnly": true,
    "verbatimModuleSyntax": true,
    "noEmit": true,
    "strict": true,
    "types": ["node"]
  },
  "include": ["src"]
}
"#;

fn package_json(name: &str) -> String {
    format!(
        r#"{{
  "name": "{name}",
  "version": "0.1.0",
  "private": true,
  "type": "module",
  "engines": {{ "node": ">=23.6" }},
  "devDependencies": {{ "typescript": "^5.8", "@types/node": "^22" }}
}}
"#
    )
}

/// Write a C, C++, TypeScript or Python node project into *dest*. Files
/// the author edits (the node source, the manifest) are kept unless
/// *force*; the contract's own files (`weave_node.h`, and `weave_node.ts`
/// vendored from `sdk/ts/src/index.ts`) are written each time, so a
/// re-scaffold updates them.
pub fn scaffold(lang: Lang, dest: &Path, name: &str, kind: &str, force: bool) -> Result<Scaffolded, String> {
    let id = name.replace('-', "_");
    let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let mut written = Vec::new();
    let mut put = |rel: &str, text: String, keep: bool| -> Result<(), String> {
        let path = dest.join(rel);
        if keep && path.exists() && !force {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| io(parent, e))?;
        }
        std::fs::write(&path, text).map_err(|e| io(&path, e))?;
        written.push(path);
        Ok(())
    };
    let fill = |template: &str| template.replace("__KIND__", kind);
    match lang {
        Lang::C | Lang::Cpp => {
            let (file, template) =
                if lang == Lang::C { ("src/node.c", C_NODE) } else { ("src/node.cpp", CPP_NODE) };
            put("include/weave_node.h", HEADER.to_string(), false)?;
            put(file, fill(template), true)?;
            let lib = format!("bin/{}", library_file(&id));
            put(weave_plugin::FILE_NAME, manifest(&id, name, "native", &lib, kind, false), true)?;
            put(".gitignore", "/build\n/bin\n".into(), true)?;
        }
        Lang::Ts => {
            // The SDK's module, under the name a set imports: rewritten on
            // every scaffold, so a set picks up the runtime it was built with.
            put("src/weave_node.ts", TS_RUNTIME.to_string(), false)?;
            put("src/nodes.ts", fill(TS_NODE), true)?;
            put("package.json", package_json(name), true)?;
            put("tsconfig.json", TSCONFIG.to_string(), true)?;
            put(weave_plugin::FILE_NAME, manifest(&id, name, "process", "src/nodes.ts", kind, false), true)?;
            put(".gitignore", "/node_modules\n".into(), true)?;
        }
        Lang::Python => {
            put("nodes.py", fill(PY_NODE), true)?;
            put(weave_plugin::FILE_NAME, manifest(&id, name, "process", "nodes.py", kind, false), true)?;
            put(".gitignore", "__pycache__/\n".into(), true)?;
        }
        Lang::Rust => return Err("lang::scaffold is for the languages besides Rust".into()),
    }
    Ok(Scaffolded { dir: dest.to_path_buf(), crate_name: name.to_string(), kind: kind.to_string(), written })
}

// ── build ────────────────────────────────────────────────────────────────

/// The set's id, from its manifest, else the folder's name.
fn set_id(dir: &Path) -> String {
    std::fs::read_to_string(dir.join(weave_plugin::FILE_NAME))
        .ok()
        .and_then(|t| weave_plugin::parse(&t, crate::policy(false)).0)
        .map(|m| m.id)
        .unwrap_or_else(|| crate::crate_name(dir).replace('-', "_"))
}

/// The C or C++ compiler: `$CXX` / `$CC`, else MSVC's `cl.exe` (found
/// through the registry, its environment set) on Windows, else `c++` /
/// `cc`. The flag says whether it takes MSVC's options.
fn compiler(cpp: bool) -> Result<(Command, bool), String> {
    if let Some(cc) = std::env::var_os(if cpp { "CXX" } else { "CC" }) {
        let msvc = Path::new(&cc).file_stem().is_some_and(|s| s.eq_ignore_ascii_case("cl"));
        return Ok((Command::new(cc), msvc));
    }
    #[cfg(windows)]
    {
        let target =
            if cfg!(target_arch = "aarch64") { "aarch64-pc-windows-msvc" } else { "x86_64-pc-windows-msvc" };
        if let Some(cmd) = find_msvc_tools::find(target, "cl.exe") {
            return Ok((cmd, true));
        }
        Err("no C compiler: install Visual Studio's C++ build tools, or set CC / CXX".into())
    }
    #[cfg(not(windows))]
    Ok((Command::new(if cpp { "c++" } else { "cc" }), false))
}

/// The functions a weave-node 1.3 library exports. `weave_node.h` declares
/// them without `__declspec(dllexport)`, so on MSVC the linker exports them.
const EXPORTS: &[&str] = &[
    "weave_node_revision",
    "weave_node_declarations",
    "weave_node_compute",
    "weave_node_migrate",
    "weave_node_set_threads",
    "weave_node_release",
    "weave_node_compute_13",
    "weave_node_facts",
    "weave_node_structure",
    "weave_node_on_action",
    "weave_node_on_finished",
    "weave_node_release_instance",
];

/// Compile `src/` of the C or C++ project in *dir* into the shared library
/// its manifest names (`bin/...`), through *target_dir* (default
/// `<dir>/build`).
pub fn build_c(dir: &Path, cpp: bool, release: bool, target_dir: Option<&Path>) -> Result<Built, String> {
    let exts: &[&str] = if cpp { &["c", "cpp", "cc", "cxx"] } else { &["c"] };
    let sources = files_with(&dir.join("src"), exts);
    if sources.is_empty() {
        return Err(format!("{}: no {} sources under src/", dir.display(), if cpp { "C++" } else { "C" }));
    }
    let out_dir = target_dir.map(Path::to_path_buf).unwrap_or_else(|| dir.join("build"));
    let obj_dir = out_dir.join("obj");
    std::fs::create_dir_all(&obj_dir).map_err(|e| format!("{}: {e}", obj_dir.display()))?;
    let lib = out_dir.join(library_file(&set_id(dir)));
    let include = dir.join("include");
    let (mut cmd, msvc) = compiler(cpp)?;
    if msvc {
        cmd.args(["/nologo", "/LD", "/W4", "/utf-8"]).arg(format!("/I{}", include.display()));
        cmd.args(if release { &["/O2"][..] } else { &["/Od", "/Zi"][..] });
        if cpp {
            cmd.args(["/std:c++17", "/EHsc"]);
        }
        cmd.args(&sources)
            .arg(format!("/Fo{}\\", obj_dir.display()))
            .arg(format!("/Fd{}\\", obj_dir.display()))
            .arg(format!("/Fe{}", lib.display()))
            .args(["/link", "/NOLOGO"])
            .args(EXPORTS.iter().map(|name| format!("/EXPORT:{name}")));
    } else {
        cmd.args(["-shared", "-fPIC", "-fvisibility=hidden", "-Wall", "-Wextra"]).arg("-I").arg(&include);
        cmd.args(if release { &["-O2"][..] } else { &["-O0", "-g"][..] });
        cmd.arg(if cpp { "-std=c++17" } else { "-std=c11" });
        cmd.args(&sources).arg("-o").arg(&lib);
    }
    // The compiler's own output is the build log: standard error.
    let status = cmd
        .current_dir(dir)
        .stdout(Stdio::from(std::io::stderr()))
        .stderr(Stdio::inherit())
        .status()
        .map_err(|e| format!("the C compiler: {e}"))?;
    if !status.success() {
        return Err(format!("the C compiler failed ({status})"));
    }
    let placed = crate::place(dir, crate::Target::Library, &lib)?;
    Ok(Built { artefact: lib, placed, from_source: false })
}

/// A script set has nothing to build: its artefact is the script.
pub fn build_script(dir: &Path) -> Result<Built, String> {
    let script = component_scripts(dir)
        .into_iter()
        .next()
        .ok_or_else(|| format!("{}: its manifest names no script to run", dir.display()))?;
    Ok(Built { artefact: script, placed: None, from_source: true })
}

// ── check (tier 3) ───────────────────────────────────────────────────────

/// *text* with comments and string literals blanked (newlines kept, so
/// lines and columns stay where they were). `//`, `/* */`, `"..."`,
/// `'...'` and, with *backticks*, `` `...` ``.
fn code_only(text: &str, backticks: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let blank = |c: char| if c == '\n' { '\n' } else { ' ' };
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c == '/' && next == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                out.push(' ');
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            out.push_str("  ");
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                out.push(blank(chars[i]));
                i += 1;
            }
            if i < chars.len() {
                out.push_str("  ");
                i += 2;
            }
        } else if c == '"' || c == '\'' || (backticks && c == '`') {
            out.push(' ');
            i += 1;
            while i < chars.len() && chars[i] != c {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    out.push(' ');
                    i += 1;
                }
                out.push(blank(chars[i]));
                i += 1;
            }
            if i < chars.len() {
                out.push(' ');
                i += 1;
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

/// Each place *needle* stands as a whole token in *code*, as `(line, col)`.
fn token_at(code: &str, needle: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (n, line) in code.lines().enumerate() {
        let mut from = 0;
        while let Some(at) = line[from..].find(needle) {
            let start = from + at;
            let before = line[..start].chars().next_back();
            let after = line[start + needle.len()..].chars().next();
            let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
            let head_ok = !word(before) && before != Some('.');
            let tail_ok = needle.ends_with('(') || !word(after);
            if head_ok && tail_ok {
                out.push((n + 1, start + 1));
            }
            from = start + needle.len();
        }
    }
    out
}

fn rel(dir: &Path, p: &Path) -> String {
    p.strip_prefix(dir).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

fn finding(
    rule: &str,
    severity: Severity,
    plugin: &str,
    location: String,
    message: String,
    fix: &str,
) -> Finding {
    Finding {
        rule: rule.into(),
        severity,
        plugin: plugin.into(),
        kind: String::new(),
        location,
        message,
        fix: (!fix.is_empty()).then(|| fix.to_string()),
    }
}

/// Weave's rules over C or C++ source *text* (`WL541`).
pub fn lint_c(text: &str, path: &str, plugin: &str) -> Vec<Finding> {
    let code = code_only(text, false);
    let mut out = Vec::new();
    for needle in ["printf(", "puts(", "putchar(", "std::cout", "stdout"] {
        for (line, col) in token_at(&code, needle) {
            let what = needle.trim_end_matches('(');
            out.push(finding(
                "WL541",
                Severity::Error,
                plugin,
                format!("{path}:{line}:{col}"),
                format!(
                    "{what} writes standard output, which is Weave's control API when it serves over stdio"
                ),
                "log to stderr (fprintf(stderr, ...), std::cerr); host->status shows text on the node",
            ));
        }
    }
    out.sort_by(|a, b| a.location.cmp(&b.location));
    out
}

/// Weave's rules over TypeScript source *text* (`WL531`).
pub fn lint_ts(text: &str, path: &str, plugin: &str) -> Vec<Finding> {
    let code = code_only(text, true);
    token_at(&code, "process.stdout")
        .into_iter()
        .map(|(line, col)| finding("WL531", Severity::Error, plugin, format!("{path}:{line}:{col}"),
            "process.stdout is the child process's protocol: a write breaks it".into(),
            "console.log goes to the log (weave_node.ts sends it to stderr); ctx.status shows text on the node"))
        .collect()
}

/// `clang-tidy`'s diagnostics (`file:line:col: warning: text [check]`) as
/// findings `clang-tidy:<check>`.
pub fn parse_clang_tidy(output: &str, dir: &Path, plugin: &str) -> Vec<Finding> {
    let mut out = Vec::new();
    for line in output.lines() {
        let Some((head, rest)) = split_level(line, &[": warning: ", ": error: "]) else { continue };
        let severity = if line.contains(": error: ") { Severity::Error } else { Severity::Warning };
        let (message, check) = match rest.rfind(" [") {
            Some(i) if rest.ends_with(']') => (&rest[..i], &rest[i + 2..rest.len() - 1]),
            _ => (rest, "diagnostic"),
        };
        out.push(finding(
            &format!("clang-tidy:{check}"),
            severity,
            plugin,
            relative_location(head, dir),
            message.to_string(),
            "",
        ));
    }
    out
}

/// `tsc`'s diagnostics (`file(line,col): error TS1234: text`) as findings
/// `tsc:TS1234`.
pub fn parse_tsc(output: &str, dir: &Path, plugin: &str) -> Vec<Finding> {
    let mut out = Vec::new();
    for line in output.lines() {
        let Some(open) = line.find('(') else { continue };
        let Some(close) = line[open..].find("): ").map(|i| open + i) else { continue };
        let rest = &line[close + 3..];
        let (severity, rest) = if let Some(r) = rest.strip_prefix("error ") {
            (Severity::Error, r)
        } else if let Some(r) = rest.strip_prefix("warning ") {
            (Severity::Warning, r)
        } else {
            continue;
        };
        let Some((code, message)) = rest.split_once(": ") else { continue };
        let at = line[open + 1..close].replace(',', ":");
        out.push(finding(
            &format!("tsc:{code}"),
            severity,
            plugin,
            format!("{}:{at}", rel(dir, Path::new(&line[..open]))),
            message.to_string(),
            "",
        ));
    }
    out
}

fn split_level<'a>(line: &'a str, levels: &[&str]) -> Option<(&'a str, &'a str)> {
    levels.iter().find_map(|l| line.find(l).map(|i| (&line[..i], &line[i + l.len()..])))
}

/// `C:\x\src\a.c:3:5` relative to *dir*, keeping a drive letter's colon.
fn relative_location(head: &str, dir: &Path) -> String {
    let mut parts: Vec<&str> = head.rsplitn(3, ':').collect();
    parts.reverse();
    if parts.len() == 3 {
        format!("{}:{}:{}", rel(dir, Path::new(parts[0])), parts[1], parts[2])
    } else {
        head.to_string()
    }
}

/// Run *cmd*; `None` when it cannot start (not installed).
fn run(mut cmd: Command) -> Option<std::process::Output> {
    cmd.stdin(Stdio::null()).output().ok()
}

/// Tier 3 for a project in a language besides Rust.
pub fn check(dir: &Path, lang: Lang, plugin: &str) -> Vec<Finding> {
    let mut out = Vec::new();
    match lang {
        Lang::C | Lang::Cpp => {
            let sources = files_with(&dir.join("src"), &["c", "cpp", "cc", "cxx"]);
            for src in &sources {
                if let Ok(text) = std::fs::read_to_string(src) {
                    out.extend(lint_c(&text, &rel(dir, src), plugin));
                }
            }
            let tidy = std::env::var_os("CLANG_TIDY").unwrap_or_else(|| "clang-tidy".into());
            let mut cmd = Command::new(tidy);
            cmd.current_dir(dir).args(&sources).arg("--").arg("-I").arg(dir.join("include"));
            if lang == Lang::Cpp {
                cmd.arg("-std=c++17");
            }
            match run(cmd) {
                Some(o) => out.extend(parse_clang_tidy(&String::from_utf8_lossy(&o.stdout), dir, plugin)),
                None => out.push(note(
                    "weave-dev",
                    Severity::Info,
                    plugin,
                    "clang-tidy",
                    "clang-tidy is not installed (or set CLANG_TIDY); Weave's rules only".into(),
                )),
            }
        }
        Lang::Ts => {
            let node = weave_provider::process::nodejs();
            for src in files_with(&dir.join("src"), &["ts", "mts", "js", "mjs"]) {
                let name = rel(dir, &src);
                if !name.ends_with("weave_node.ts") {
                    if let Ok(text) = std::fs::read_to_string(&src) {
                        out.extend(lint_ts(&text, &name, plugin));
                    }
                }
                let mut cmd = Command::new(&node);
                cmd.arg("--check").arg(&src);
                match run(cmd) {
                    Some(o) if !o.status.success() => {
                        let why = String::from_utf8_lossy(&o.stderr);
                        let first =
                            why.lines().find(|l| l.contains("Error")).unwrap_or("").trim().to_string();
                        out.push(finding(
                            "WL530",
                            Severity::Error,
                            plugin,
                            name,
                            format!("does not parse: {first}"),
                            "",
                        ));
                    }
                    Some(_) => {}
                    None => {
                        out.push(note(
                            "weave-dev",
                            Severity::Warning,
                            plugin,
                            "node",
                            "Node.js is not installed (or set WEAVE_NODEJS): Weave cannot run this set"
                                .into(),
                        ));
                        break;
                    }
                }
            }
            let local =
                dir.join("node_modules").join(".bin").join(if cfg!(windows) { "tsc.cmd" } else { "tsc" });
            let tsc = if local.is_file() {
                local.into_os_string()
            } else {
                std::env::var_os("TSC").unwrap_or_else(|| "tsc".into())
            };
            let mut cmd = shell_command(&tsc);
            cmd.current_dir(dir).args(["-p", ".", "--noEmit", "--pretty", "false"]);
            match run(cmd) {
                Some(o) => out.extend(parse_tsc(&String::from_utf8_lossy(&o.stdout), dir, plugin)),
                None => out.push(note(
                    "weave-dev",
                    Severity::Info,
                    plugin,
                    "tsc",
                    "tsc is not installed (npm install in the folder fetches it); no type check".into(),
                )),
            }
        }
        Lang::Python => {
            let scripts = component_scripts(dir);
            let (python, path) = weave_provider::process::python();
            let mut cmd = Command::new(&python);
            cmd.args(["-m", "weave_node.lint", "--json", "--plugin", plugin]).args(&scripts);
            if let Some(path) = path {
                cmd.env("PYTHONPATH", path);
            }
            match run(cmd) {
                Some(o) => match serde_json::from_slice::<Json>(&o.stdout) {
                    Ok(report) => {
                        for f in report["findings"].as_array().into_iter().flatten() {
                            out.push(Finding {
                                rule: f["rule"].as_str().unwrap_or("").into(),
                                severity: crate::severity(f["severity"].as_str().unwrap_or("info")),
                                plugin: plugin.into(),
                                kind: f["kind"].as_str().unwrap_or("").into(),
                                location: rel(dir, Path::new(f["location"].as_str().unwrap_or(""))),
                                message: f["message"].as_str().unwrap_or("").into(),
                                fix: f["fix"].as_str().map(str::to_string),
                            });
                        }
                    }
                    Err(_) => out.push(note(
                        "weave-dev",
                        Severity::Info,
                        plugin,
                        "weave_node.lint",
                        format!(
                            "{} -m weave_node.lint did not run (is Weave's Python package installed?): {}",
                            python.display(),
                            String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("")
                        ),
                    )),
                },
                None => out.push(note(
                    "weave-dev",
                    Severity::Info,
                    plugin,
                    "python",
                    format!("{} is not installed (or set WEAVE_PYTHON); no Python lint", python.display()),
                )),
            }
        }
        Lang::Rust => {}
    }
    out
}

/// A command for *exe*; a Windows `.cmd` (npm's shims) runs through `cmd /C`.
fn shell_command(exe: &std::ffi::OsStr) -> Command {
    if cfg!(windows) && Path::new(exe).extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd")) {
        let mut cmd = Command::new("cmd");
        cmd.arg("/C").arg(exe);
        return cmd;
    }
    Command::new(exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_rules_skip_comments_strings_and_stderr() {
        let src = "// printf(\"x\") in a comment\n\
                   int f(void) { fprintf(stderr, \"printf(\\\"no\\\")\"); snprintf(b, 2, \"x\");\n\
                   printf(\"yes\"); /* puts( */ puts(\"too\"); fprintf(stdout, \"x\"); }\n";
        let found = lint_c(src, "src/a.c", "p");
        let at: Vec<&str> = found.iter().map(|f| f.location.as_str()).collect();
        assert_eq!(at, ["src/a.c:3:1", "src/a.c:3:28", "src/a.c:3:49"], "{found:#?}");
        assert!(found.iter().all(|f| f.rule == "WL541" && f.severity == Severity::Error));
        assert!(lint_c("std::cerr << 1; std::cout << 2;", "b.cpp", "p").len() == 1);
    }

    #[test]
    fn ts_rule_finds_process_stdout_outside_strings() {
        let src = "const a = \"process.stdout\";\n// process.stdout.write\nprocess.stdout.write(\"x\");\nconst t = `process.stdout`;\n";
        let found = lint_ts(src, "src/nodes.ts", "p");
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].location, "src/nodes.ts:3:1");
    }

    #[test]
    fn tool_output_parses_into_findings() {
        let dir = Path::new("C:/work/gain");
        let tidy = "C:/work/gain/src/node.c:12:5: warning: narrowing conversion [bugprone-narrowing-conversions]\n\
                    some note line\nC:/work/gain/src/node.c:20:1: error: unknown type name 'x' [clang-diagnostic-error]\n";
        let found = parse_clang_tidy(tidy, dir, "p");
        assert_eq!(found.len(), 2);
        assert_eq!(
            (found[0].rule.as_str(), found[0].location.as_str()),
            ("clang-tidy:bugprone-narrowing-conversions", "src/node.c:12:5")
        );
        assert_eq!(found[1].severity, Severity::Error);
        let tsc =
            "src/nodes.ts(14,7): error TS2322: Type 'string' is not assignable to type 'number'.\nnoise\n";
        let found = parse_tsc(tsc, dir, "p");
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].rule.as_str(), found[0].location.as_str()), ("tsc:TS2322", "src/nodes.ts:14:7"));
        assert!(found[0].message.starts_with("Type 'string'"));
    }

    #[test]
    fn languages_are_told_by_their_files() {
        let root = std::env::temp_dir().join(format!("weave-dev-lang-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (lang, sub) in [(Lang::C, "c"), (Lang::Cpp, "cpp"), (Lang::Ts, "ts"), (Lang::Python, "py")] {
            let dir = root.join(sub);
            scaffold(lang, &dir, &format!("demo-{sub}"), "DemoGain", false).unwrap();
            assert_eq!(Lang::detect(&dir), Some(lang), "{sub}");
            let text = std::fs::read_to_string(dir.join(weave_plugin::FILE_NAME)).unwrap();
            let (parsed, findings) = weave_plugin::parse(&text, crate::policy(false));
            assert!(
                parsed.is_some() && !findings.iter().any(|f| f.severity == Severity::Error),
                "{sub}: {findings:?}"
            );
        }
        let c = std::fs::read_to_string(root.join("c/src/node.c")).unwrap();
        assert!(c.contains("#define KIND \"DemoGain\"") && !c.contains("__KIND__"));
        assert!(lint_c(&c, "node.c", "p").is_empty(), "the C template follows WL541");
        let cpp = std::fs::read_to_string(root.join("cpp/src/node.cpp")).unwrap();
        assert!(lint_c(&cpp, "node.cpp", "p").is_empty(), "the C++ template follows WL541");
        let ts = std::fs::read_to_string(root.join("ts/src/nodes.ts")).unwrap();
        assert!(lint_ts(&ts, "nodes.ts", "p").is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}

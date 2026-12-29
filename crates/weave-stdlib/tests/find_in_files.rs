// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Integration tests for `FindInFiles` (ripgrep-library implementation).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use weave_core::node::{Context, KernelError, KernelOutput, Ui, UiEffect};
use weave_core::value::{Value, ValueMap};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("weave-fif-{label}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let mut p = self.0.clone();
        for part in rel.split('/') {
            p.push(part);
        }
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&p, bytes).unwrap();
        p
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run_fif(inputs: &[(&str, Value)]) -> Result<(ValueMap, ValueMap), KernelError> {
    run_fif_cancel(inputs, Arc::new(AtomicBool::new(false)))
}

fn run_fif_cancel(
    inputs: &[(&str, Value)],
    cancel: Arc<AtomicBool>,
) -> Result<(ValueMap, ValueMap), KernelError> {
    let entry = weave_stdlib::catalog().get("FindInFiles").unwrap().clone();
    let mut kernel = (entry.make)();
    let mut ctx = Context::new(cancel, entry.spec.outputs.iter().map(|p| p.name.clone()).collect());
    let map: ValueMap = inputs.iter().map(|(k, v)| ((*k).to_string(), v.clone())).collect();
    let out = match kernel.compute(&map, &mut ctx)? {
        KernelOutput::Map(m) => m,
        other => panic!("unexpected output: {other:?}"),
    };
    Ok((out, ctx.displays().iter().cloned().collect()))
}

fn as_list(v: &Value) -> &[Value] {
    match v {
        Value::List(l) => l,
        other => panic!("expected list, got {other:?}"),
    }
}

fn as_map(v: &Value) -> &ValueMap {
    match v {
        Value::Map(m) => m,
        other => panic!("expected map, got {other:?}"),
    }
}

fn as_int(v: &Value) -> i64 {
    match v {
        Value::Int(n) => *n,
        other => panic!("expected int, got {other:?}"),
    }
}

fn encode_utf16le_with_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE];
    for u in text.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

fn encode_utf16be_with_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xFE, 0xFF];
    for u in text.encode_utf16() {
        out.extend_from_slice(&u.to_be_bytes());
    }
    out
}

#[test]
fn empty_query_returns_hint_and_none_outputs() {
    let dir = TempDir::new("empty-query");
    dir.write("a.txt", b"hello world\n");
    let (out, disp) =
        run_fif(&[("files", Value::str(dir.path().display().to_string())), ("query", Value::str(""))])
            .unwrap();
    assert_eq!(out["matches"], Value::None);
    assert_eq!(out["passages"], Value::None);
    assert_eq!(out["summary"], Value::None);
    assert_eq!(disp["status"], Value::str("Enter a search query."));
}

#[test]
fn search_button_triggers_execute() {
    let entry = weave_stdlib::catalog().get("FindInFiles").unwrap().clone();
    let kernel = (entry.make)();
    let hooks = kernel.hooks().expect("FindInFiles must expose hooks");
    let mut ui = Ui::new(ValueMap::new(), ValueMap::new());
    hooks.on_action("search_btn", &mut ui).unwrap();
    assert!(ui.effects().iter().any(|e| matches!(e, UiEffect::Execute)));
}

#[test]
fn single_folder_and_single_file_and_list_inputs_work() {
    let dir = TempDir::new("inputs");
    let f1 = dir.write("sub/one.txt", b"needle here\n");
    let f2 = dir.write("two.txt", b"another needle\n");

    // Single folder (recursive).
    let (out, _) =
        run_fif(&[("files", Value::str(dir.path().display().to_string())), ("query", Value::str("needle"))])
            .unwrap();
    assert_eq!(as_list(&out["matches"]).len(), 2);

    // Single direct file.
    let (out, _) =
        run_fif(&[("files", Value::str(f1.display().to_string())), ("query", Value::str("needle"))]).unwrap();
    let matches = as_list(&out["matches"]);
    assert_eq!(matches.len(), 1);
    let m = as_map(&matches[0]);
    assert_eq!(m.keys().map(String::as_str).collect::<Vec<_>>(), ["file", "line", "column", "text", "match"]);
    assert_eq!(m["file"], Value::str(f1.display().to_string()));
    assert_eq!(m["line"], Value::Int(1));
    assert_eq!(m["column"], Value::Int(1));
    assert_eq!(m["text"], Value::str("needle here"));
    assert_eq!(m["match"], Value::str("needle"));

    // Duplicate/overlapping list (folder + direct file inside it) deduplicates.
    let (out, _) = run_fif(&[
        (
            "files",
            Value::list(vec![
                Value::str(dir.path().display().to_string()),
                Value::str(f1.display().to_string()),
                Value::str(f2.display().to_string()),
            ]),
        ),
        ("query", Value::str("needle")),
    ])
    .unwrap();
    assert_eq!(as_list(&out["matches"]).len(), 2);
}

#[test]
fn settings_case_word_regex_and_globs() {
    let dir = TempDir::new("settings");
    dir.write("a.rs", b"fn foo() { let foobar = 1; let Foo = 2; }\n");
    dir.write("b.md", b"foo FOO bar123\n");
    dir.write("skip.log", b"foo log\n");
    let root = Value::str(dir.path().display().to_string());

    // Default: case-insensitive, text, no whole word.
    let (out, _) = run_fif(&[("files", root.clone()), ("query", Value::str("foo"))]).unwrap();
    assert_eq!(as_list(&out["matches"]).len(), 6);

    // Match case.
    let (out, _) =
        run_fif(&[("files", root.clone()), ("query", Value::str("Foo")), ("match_case", Value::Bool(true))])
            .unwrap();
    assert_eq!(as_list(&out["matches"]).len(), 1);

    // Whole word: a.rs (foo, Foo), b.md (foo, FOO), skip.log (foo).
    let (out, _) =
        run_fif(&[("files", root.clone()), ("query", Value::str("foo")), ("whole_word", Value::Bool(true))])
            .unwrap();
    assert_eq!(as_list(&out["matches"]).len(), 5);

    // Regex mode.
    let (out, _) =
        run_fif(&[("files", root.clone()), ("query", Value::str(r"bar\d+")), ("mode", Value::str("regex"))])
            .unwrap();
    let matches = as_list(&out["matches"]);
    assert_eq!(matches.len(), 1);
    assert_eq!(as_map(&matches[0])["match"], Value::str("bar123"));

    // Include & exclude globs.
    let (out, _) = run_fif(&[
        ("files", root.clone()),
        ("query", Value::str("foo")),
        ("include_patterns", Value::str("*.rs, *.log")),
        ("exclude_patterns", Value::str("*.log")),
    ])
    .unwrap();
    let matches = as_list(&out["matches"]);
    assert_eq!(matches.len(), 3);
    assert!(matches.iter().all(|m| as_map(m)["file"].as_str().unwrap().ends_with("a.rs")));
}

#[test]
fn encodings_with_umlauts_report_character_column() {
    let dir = TempDir::new("encodings");
    // "äöü über" -> ä(1) ö(2) ü(3) ' '(4) ü(5)
    let text = "äöü über\n";
    let utf8_file = dir.write("utf8.txt", text.as_bytes());
    let mut utf8_bom = vec![0xEF, 0xBB, 0xBF];
    utf8_bom.extend_from_slice(text.as_bytes());
    let utf8_bom_file = dir.write("utf8_bom.txt", &utf8_bom);
    let utf16le_file = dir.write("utf16le.txt", &encode_utf16le_with_bom(text));
    let utf16be_file = dir.write("utf16be.txt", &encode_utf16be_with_bom(text));
    // Windows-1252 bytes: ä=0xE4, ö=0xF6, ü=0xFC
    let cp1252: Vec<u8> = b"\xe4\xf6\xfc \xfcber\n".to_vec();
    let cp1252_file = dir.write("cp1252.txt", &cp1252);

    for (label, path) in [
        ("utf8", utf8_file),
        ("utf8_bom", utf8_bom_file),
        ("utf16le", utf16le_file),
        ("utf16be", utf16be_file),
        ("cp1252", cp1252_file),
    ] {
        let (out, _) =
            run_fif(&[("files", Value::str(path.display().to_string())), ("query", Value::str("über"))])
                .unwrap();
        let matches = as_list(&out["matches"]);
        assert_eq!(matches.len(), 1, "{label}: expected 1 match, got {matches:?}");
        let m = as_map(&matches[0]);
        assert_eq!(m["line"], Value::Int(1), "{label}: line");
        assert_eq!(m["column"], Value::Int(5), "{label}: character column (not byte offset)");
        assert_eq!(m["match"], Value::str("über"), "{label}: matched text");
        assert_eq!(m["text"], Value::str("äöü über"), "{label}: line text");
    }
}

#[test]
fn crlf_and_last_line_without_newline() {
    let dir = TempDir::new("crlf");
    let f = dir.write("win.txt", b"first\r\nsecond hit\r\nlast hit");
    let (out, _) = run_fif(&[
        ("files", Value::str(f.display().to_string())),
        ("query", Value::str("hit$")),
        ("mode", Value::str("regex")),
        ("context_before", Value::Int(0)),
        ("context_after", Value::Int(0)),
    ])
    .unwrap();
    let matches = as_list(&out["matches"]);
    assert_eq!(matches.len(), 2);
    assert_eq!(as_map(&matches[0])["line"], Value::Int(2));
    assert_eq!(as_map(&matches[0])["text"], Value::str("second hit"));
    assert_eq!(as_map(&matches[1])["line"], Value::Int(3));
    assert_eq!(as_map(&matches[1])["text"], Value::str("last hit"));
    assert!(!as_map(&matches[0])["text"].as_str().unwrap().contains('\r'));
}

#[test]
fn overlapping_and_touching_context_passages_merge() {
    let dir = TempDir::new("context");
    let f = dir.write("lines.txt", b"L1\nL2 hit\nL3\nL4\nL5 hit\nL6\nL7\nL8\nL9\nL10 hit\n");
    let (out, _) = run_fif(&[
        ("files", Value::str(f.display().to_string())),
        ("query", Value::str("hit")),
        ("context_before", Value::Int(1)),
        ("context_after", Value::Int(1)),
    ])
    .unwrap();
    // Line 2 -> [1..=3], Line 5 -> [4..=6] touch (4 == 3 + 1) => merged [1..=6].
    // Line 10 -> [9..=10] is separate.
    let passages = as_map(&out["passages"]);
    let list = as_list(&passages[&f.display().to_string()]);
    assert_eq!(list.len(), 2, "got passages: {list:?}");
    assert_eq!(list[0], Value::str("L1\nL2 hit\nL3\nL4\nL5 hit\nL6"));
    assert_eq!(list[1], Value::str("L9\nL10 hit"));
}

#[test]
fn gitignore_and_hidden_rules_apply_to_folders_but_not_direct_files() {
    let dir = TempDir::new("gitignore");
    dir.write(".gitignore", b"ignored.txt\nbuild/\n");
    let ignored = dir.write("ignored.txt", b"secret needle\n");
    dir.write("build/out.txt", b"built needle\n");
    let hidden = dir.write(".hidden.txt", b"hidden needle\n");
    dir.write("visible.txt", b"visible needle\n");
    let root = Value::str(dir.path().display().to_string());

    // Default: respect_gitignore = true skips ignored and hidden inside folders.
    let (out, _) = run_fif(&[("files", root.clone()), ("query", Value::str("needle"))]).unwrap();
    let matches = as_list(&out["matches"]);
    assert_eq!(matches.len(), 1);
    assert!(as_map(&matches[0])["file"].as_str().unwrap().ends_with("visible.txt"));

    // respect_gitignore = false finds everything in the folder.
    let (out, _) = run_fif(&[
        ("files", root.clone()),
        ("query", Value::str("needle")),
        ("respect_gitignore", Value::Bool(false)),
    ])
    .unwrap();
    assert_eq!(as_list(&out["matches"]).len(), 4);

    // Direct files are always searched even with respect_gitignore = true.
    let (out, _) = run_fif(&[
        (
            "files",
            Value::list(vec![
                Value::str(ignored.display().to_string()),
                Value::str(hidden.display().to_string()),
            ]),
        ),
        ("query", Value::str("needle")),
        ("respect_gitignore", Value::Bool(true)),
    ])
    .unwrap();
    assert_eq!(as_list(&out["matches"]).len(), 2);
}

#[test]
fn binary_and_too_large_files_are_skipped_and_counted() {
    let dir = TempDir::new("skip");
    dir.write("ok.txt", b"needle\n");
    dir.write("bin_early.dat", b"needle\0\x01\x02");
    let mut bin_late = vec![b'a'; 10_000];
    bin_late.push(0);
    bin_late.extend_from_slice(b"needle");
    dir.write("bin_late.dat", &bin_late);
    dir.write("big.txt", &vec![b'x'; 2048]);

    let (out, _) = run_fif(&[
        ("files", Value::str(dir.path().display().to_string())),
        ("query", Value::str("needle")),
        ("max_file_size_mb", Value::Float(1024.0 / (1024.0 * 1024.0))),
    ])
    .unwrap();
    // Note: bin_late is 10,007 bytes > 1024 bytes, so make size limit 20 KB or test separately.
    let summary = as_map(&out["summary"]);
    assert_eq!(summary["matches"], Value::Int(1));
    assert_eq!(summary["files_searched"], Value::Int(1));
    assert_eq!(summary["files_skipped"], Value::Int(3));

    // With 16 MB default, bin_late is definitely skipped as binary (not too_large).
    let (out2, _) =
        run_fif(&[("files", Value::str(dir.path().display().to_string())), ("query", Value::str("needle"))])
            .unwrap();
    let s2 = as_map(&out2["summary"]);
    let skipped = as_map(&s2["skipped"]);
    assert_eq!(skipped["binary"], Value::Int(2));
    assert_eq!(skipped["too_large"], Value::Int(0));
    assert_eq!(s2["files_searched"], Value::Int(2)); // ok.txt + big.txt

    // Invalid UTF-8 followed by a NUL byte is still skipped as binary.
    let mut mixed = vec![b'a', 0xFC, b'b'];
    mixed.push(0);
    mixed.extend_from_slice(b"needle");
    let mixed_file = dir.write("mixed_bin.dat", &mixed);
    let (out3, _) =
        run_fif(&[("files", Value::str(mixed_file.display().to_string())), ("query", Value::str("needle"))])
            .unwrap();
    assert_eq!(as_map(&as_map(&out3["summary"])["skipped"])["binary"], Value::Int(1));
}

#[test]
fn limit_and_order_are_stable_across_repeated_runs() {
    let dir = TempDir::new("determinism");
    for i in 0..40 {
        dir.write(&format!("f_{i:02}.txt"), b"hit one\nhit two\nhit three\n");
    }
    let root = Value::str(dir.path().display().to_string());
    let run_once = || {
        run_fif(&[("files", root.clone()), ("query", Value::str("hit")), ("max_matches", Value::Int(17))])
            .unwrap()
            .0
    };
    let baseline = run_once();
    assert_eq!(as_list(&baseline["matches"]).len(), 17);
    assert_eq!(as_map(&baseline["summary"])["limit_reached"], Value::Bool(true));

    // Verify sorted order by (file, line, column).
    let mut prev: Option<(String, i64, i64)> = None;
    for item in as_list(&baseline["matches"]) {
        let m = as_map(item);
        let cur = (m["file"].as_str().unwrap().to_string(), as_int(&m["line"]), as_int(&m["column"]));
        if let Some(p) = &prev {
            assert!(cur >= *p, "out of order: {cur:?} after {p:?}");
        }
        prev = Some(cur);
    }

    for _ in 0..10 {
        let again = run_once();
        assert_eq!(again["matches"], baseline["matches"]);
        assert_eq!(again["passages"], baseline["passages"]);
        assert_eq!(again["summary"], baseline["summary"]);
    }
}

#[test]
fn very_long_minified_line_is_truncated_around_match() {
    let dir = TempDir::new("longline");
    let mut data = vec![b'a'; 2_500_000];
    data.extend_from_slice(b"UNIQUE_MARKER_XYZ");
    data.extend(std::iter::repeat_n(b'b', 2_500_000));
    let f = dir.write("min.js", &data);
    let (out, _) = run_fif(&[
        ("files", Value::str(f.display().to_string())),
        ("query", Value::str("UNIQUE_MARKER_XYZ")),
    ])
    .unwrap();
    let matches = as_list(&out["matches"]);
    assert_eq!(matches.len(), 1);
    let text = as_map(&matches[0])["text"].as_str().unwrap();
    assert!(text.contains("UNIQUE_MARKER_XYZ"));
    assert!(text.starts_with("..."));
    assert!(text.ends_with("..."));
    assert!(text.len() < 400, "match line text was not truncated: {} bytes", text.len());

    let passage = as_list(&as_map(&out["passages"])[&f.display().to_string()])[0].as_str().unwrap();
    assert!(passage.len() < 400, "passage was not truncated: {} bytes", passage.len());
}

#[test]
fn cancelling_stops_promptly_inside_huge_file() {
    let dir = TempDir::new("cancel");
    let chunk = "nothing to match on this ordinary line of text\n".repeat(2048);
    let mut big = Vec::with_capacity(chunk.len() * 64);
    for _ in 0..64 {
        big.extend_from_slice(chunk.as_bytes());
    }
    let f = dir.write("huge.txt", &big);

    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let start = Instant::now();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(5));
        flag.store(true, Ordering::Relaxed);
    });
    let (_, disp) = run_fif_cancel(
        &[
            ("files", Value::str(f.display().to_string())),
            ("query", Value::str("zqxjkv_not_here")),
            ("max_file_size_mb", Value::Float(0.0)),
        ],
        cancel,
    )
    .unwrap();
    stopper.join().unwrap();
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_secs(1), "cancel took too long: {elapsed:?}");
    assert_eq!(disp["status"], Value::str("Search cancelled."));
}

#[test]
fn invalid_regex_glob_path_and_settings_return_errors() {
    let dir = TempDir::new("errors");
    let root = Value::str(dir.path().display().to_string());

    // Invalid regex (explains what is wrong and where).
    let err = run_fif(&[
        ("files", root.clone()),
        ("query", Value::str("abc[unclosed")),
        ("mode", Value::str("regex")),
    ])
    .unwrap_err();
    assert!(err.message.to_lowercase().contains("regex") || err.message.to_lowercase().contains("unclosed"));
    assert!(err.message.contains("line") || err.message.contains('^'), "{}", err.message);

    // Regex exceeding size limit fails cleanly instead of eating all memory.
    let err = run_fif(&[
        ("files", root.clone()),
        ("query", Value::str("(?:a{1000}){1000}")),
        ("mode", Value::str("regex")),
    ])
    .unwrap_err();
    assert!(
        err.message.to_lowercase().contains("size limit") || err.message.to_lowercase().contains("regex")
    );

    // Invalid glob pattern.
    let err = run_fif(&[
        ("files", root.clone()),
        ("query", Value::str("x")),
        ("include_patterns", Value::str("[bad")),
    ])
    .unwrap_err();
    assert!(err.message.to_lowercase().contains("pattern"), "{}", err.message);

    // Non-existent path.
    let missing = dir.path().join("does-not-exist.txt");
    let err = run_fif(&[("files", Value::str(missing.display().to_string())), ("query", Value::str("x"))])
        .unwrap_err();
    assert!(err.message.to_lowercase().contains("does not exist"), "{}", err.message);

    // Invalid mode.
    assert!(run_fif(&[("files", root), ("query", Value::str("x")), ("mode", Value::str("fuzzy"))]).is_err());
}

#[cfg(windows)]
#[test]
fn unreadable_file_inside_folder_is_counted_and_named_in_summary() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = TempDir::new("unreadable");
    dir.write("ok.txt", b"needle here\n");
    let locked_path = dir.write("locked.txt", b"cannot read\n");
    let _guard = fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&locked_path).unwrap();

    let (out, disp) =
        run_fif(&[("files", Value::str(dir.path().display().to_string())), ("query", Value::str("needle"))])
            .unwrap();
    let summary = as_map(&out["summary"]);
    assert_eq!(summary["matches"], Value::Int(1));
    assert_eq!(summary["files_searched"], Value::Int(1));
    assert_eq!(as_map(&summary["skipped"])["not_readable"], Value::Int(1));
    assert_eq!(as_list(&out["matches"]).len(), 1);
    let named = as_list(&summary["unreadable_files"]);
    assert_eq!(named, &[Value::str(locked_path.display().to_string())]);
    assert_eq!(disp["status"], Value::str("Found 1 match in 1 file. 1 file could not be read."));
}

#[test]
fn folder_patterns_include_exclude_anchor_braces_and_dot_slash() {
    let dir = TempDir::new("patterns");
    dir.write("node_modules/a.js", b"hit nm root\n");
    dir.write("pkg/node_modules/b.js", b"hit nm nested\n");
    dir.write("src/a.rs", b"hit src rs\n");
    dir.write("src/b.js", b"hit src js\n");
    dir.write("src/c.py", b"hit src py\n");
    dir.write("src/core/d.rs", b"hit root core\n");
    dir.write("src/gen/e.rs", b"hit root gen\n");
    dir.write("other/src/core/f.rs", b"hit other core\n");
    dir.write("other/src/gen/g.rs", b"hit other gen\n");
    dir.write("bin_dir/node_modules/skip.dat", b"hit\0\x01");
    let root = Value::str(dir.path().display().to_string());

    // Exclude folder name at any depth (also prunes so binary inside is never read).
    let (out, _) = run_fif(&[
        ("files", root.clone()),
        ("query", Value::str("hit")),
        ("exclude_patterns", Value::str("node_modules")),
    ])
    .unwrap();
    let files: Vec<&str> =
        as_list(&out["matches"]).iter().map(|m| as_map(m)["file"].as_str().unwrap()).collect();
    assert!(!files.iter().any(|f| f.contains("node_modules")), "{files:?}");
    assert_eq!(as_map(&as_map(&out["summary"])["skipped"])["binary"], Value::Int(0));

    // Trailing slash excludes folder only, not a regular file with that name.
    let single_nm = dir.write("plain/node_modules", b"hit nm file\n");
    let (out, _) = run_fif(&[
        ("files", root.clone()),
        ("query", Value::str("hit")),
        ("exclude_patterns", Value::str("node_modules/")),
    ])
    .unwrap();
    let files: Vec<&str> =
        as_list(&out["matches"]).iter().map(|m| as_map(m)["file"].as_str().unwrap()).collect();
    assert!(files.iter().any(|f| *f == single_nm.to_string_lossy()), "{files:?}");
    assert!(!files.iter().any(|f| f.contains("node_modules\\") || f.contains("node_modules/")), "{files:?}");

    // Include folder name without slash matches at any depth.
    let (out, _) = run_fif(&[
        ("files", root.clone()),
        ("query", Value::str("hit")),
        ("include_patterns", Value::str("src")),
    ])
    .unwrap();
    assert_eq!(as_list(&out["matches"]).len(), 7);

    // Include with slash is anchored to searched folder root.
    let (out, _) = run_fif(&[
        ("files", root.clone()),
        ("query", Value::str("hit")),
        ("include_patterns", Value::str("src/core")),
    ])
    .unwrap();
    let matches = as_list(&out["matches"]);
    assert_eq!(matches.len(), 1);
    assert_eq!(as_map(&matches[0])["match"], Value::str("hit"));
    assert!(as_map(&matches[0])["text"].as_str().unwrap().contains("root core"));

    // Exclude with slash is anchored to searched folder root.
    let (out, _) = run_fif(&[
        ("files", root.clone()),
        ("query", Value::str("hit")),
        ("exclude_patterns", Value::str("src/gen")),
    ])
    .unwrap();
    let texts: Vec<&str> =
        as_list(&out["matches"]).iter().map(|m| as_map(m)["text"].as_str().unwrap()).collect();
    assert!(!texts.iter().any(|t| t.contains("root gen")));
    assert!(texts.iter().any(|t| t.contains("other gen")));

    // Brace group comma stays intact.
    let (out, _) = run_fif(&[
        ("files", root.clone()),
        ("query", Value::str("hit")),
        ("include_patterns", Value::str("*.{rs,js}")),
        ("exclude_patterns", Value::str("node_modules")),
    ])
    .unwrap();
    let files: Vec<&str> =
        as_list(&out["matches"]).iter().map(|m| as_map(m)["file"].as_str().unwrap()).collect();
    assert!(files.iter().any(|f| f.ends_with("a.rs")));
    assert!(files.iter().any(|f| f.ends_with("b.js")));
    assert!(!files.iter().any(|f| f.ends_with("c.py")));

    // Leading ./ is stripped and anchored to searched root.
    let (out, _) = run_fif(&[
        ("files", root),
        ("query", Value::str("hit")),
        ("include_patterns", Value::str("./src/**")),
    ])
    .unwrap();
    let texts: Vec<&str> =
        as_list(&out["matches"]).iter().map(|m| as_map(m)["text"].as_str().unwrap()).collect();
    assert!(texts.iter().any(|t| t.contains("src rs")));
    assert!(texts.iter().any(|t| t.contains("root core")));
    assert!(!texts.iter().any(|t| t.contains("other core")));
}

#[test]
fn exact_limit_sets_limit_reached_only_when_more_matches_exist() {
    let dir = TempDir::new("exact-limit");
    dir.write("a.txt", b"hit\nhit\n");
    dir.write("b.txt", b"hit\nhit\n");
    dir.write("c.txt", b"nothing here\n");
    let root = Value::str(dir.path().display().to_string());

    // Exactly 4 matches with max_matches = 4 -> limit_reached is false.
    let (out, disp) =
        run_fif(&[("files", root.clone()), ("query", Value::str("hit")), ("max_matches", Value::Int(4))])
            .unwrap();
    assert_eq!(as_list(&out["matches"]).len(), 4);
    assert_eq!(as_map(&out["summary"])["limit_reached"], Value::Bool(false));
    assert_eq!(disp["status"], Value::str("Found 4 matches in 2 files."));

    // Add a 5th match in a later file -> limit_reached is true, stops at file b.txt.
    dir.write("d.txt", b"extra hit\n");
    let (out, disp) =
        run_fif(&[("files", root.clone()), ("query", Value::str("hit")), ("max_matches", Value::Int(4))])
            .unwrap();
    assert_eq!(as_list(&out["matches"]).len(), 4);
    assert_eq!(as_map(&out["summary"])["limit_reached"], Value::Bool(true));
    assert_eq!(disp["status"], Value::str("Found 4 matches (limit reached) in 2 files."));

    // Single file with 5th match on a later line -> line 5 excluded from passages.
    let single = dir.write("e.txt", b"L1 hit\nL2\nL3 hit\nL4\nL5\nL6\nL7 hit\n");
    let (out, disp) = run_fif(&[
        ("files", Value::str(single.display().to_string())),
        ("query", Value::str("hit")),
        ("max_matches", Value::Int(2)),
        ("context_before", Value::Int(0)),
        ("context_after", Value::Int(1)),
    ])
    .unwrap();
    assert_eq!(as_list(&out["matches"]).len(), 2);
    assert_eq!(as_map(&out["summary"])["limit_reached"], Value::Bool(true));
    assert_eq!(disp["status"], Value::str("Found 2 matches (limit reached) in 1 file."));
    let p_list = as_list(&as_map(&out["passages"])[&single.display().to_string()]);
    assert!(!p_list.iter().any(|p| p.as_str().unwrap().contains("L7 hit")), "{p_list:?}");

    // Singular grammar check.
    let (out, disp) = run_fif(&[
        ("files", Value::str(single.display().to_string())),
        ("query", Value::str("hit")),
        ("max_matches", Value::Int(1)),
    ])
    .unwrap();
    assert_eq!(as_list(&out["matches"]).len(), 1);
    assert_eq!(disp["status"], Value::str("Found 1 match (limit reached) in 1 file."));

    let one_file = dir.write("one.txt", b"only once\n");
    let (_, disp) =
        run_fif(&[("files", Value::str(one_file.display().to_string())), ("query", Value::str("once"))])
            .unwrap();
    assert_eq!(disp["status"], Value::str("Found 1 match in 1 file."));
}

#[test]
fn cleaned_paths_deduplicate_and_use_os_separator() {
    let dir = TempDir::new("clean-paths");
    let f = dir.write("src/a.txt", b"needle\n");
    let root_fwd = dir.path().display().to_string().replace('\\', "/");
    let dot_src = format!("{root_fwd}/./src");
    let dotdot_file = format!("{root_fwd}/src/../src/a.txt");

    let (out, disp) = run_fif(&[
        ("files", Value::list(vec![Value::str(root_fwd), Value::str(dot_src), Value::str(dotdot_file)])),
        ("query", Value::str("needle")),
    ])
    .unwrap();
    let matches = as_list(&out["matches"]);
    assert_eq!(matches.len(), 1);
    let reported = as_map(&matches[0])["file"].as_str().unwrap();
    assert_eq!(reported, f.to_string_lossy());
    if cfg!(windows) {
        assert!(!reported.contains('/'), "mixed separator in {reported}");
    }
    assert!(!reported.contains("/./") && !reported.contains("\\.\\"));
    assert!(!reported.contains("/../") && !reported.contains("\\..\\"));
    assert_eq!(as_map(&out["passages"]).keys().collect::<Vec<_>>(), [&reported.to_string()]);
    assert_eq!(disp["status"], Value::str("Found 1 match in 1 file."));
}

#[test]
fn line_break_in_query_gives_plain_message() {
    let dir = TempDir::new("newline-query");
    let root = Value::str(dir.path().display().to_string());

    for (mode, query) in
        [("text", "foo\nbar"), ("text", "foo\r\nbar"), ("regex", r"foo\nbar"), ("regex", r"foo\rbar")]
    {
        let err =
            run_fif(&[("files", root.clone()), ("query", Value::str(query)), ("mode", Value::str(mode))])
                .unwrap_err();
        let low = err.message.to_lowercase();
        assert!(low.contains("line break") && low.contains("one line"), "{mode} {query:?}: {}", err.message);
        assert!(!low.contains("invalid regular expression"), "{mode} {query:?}: {}", err.message);
    }
}

#[test]
fn unconnected_files_returns_none_while_empty_list_returns_empty_result() {
    // Missing `files` key.
    let (out, disp) = run_fif(&[("query", Value::str("needle"))]).unwrap();
    assert_eq!(out["matches"], Value::None);
    assert_eq!(out["passages"], Value::None);
    assert_eq!(out["summary"], Value::None);
    assert_eq!(disp["status"], Value::str("Connect files or folders to search."));

    // Explicit `None` (connected, no value yet).
    let (out, disp) = run_fif(&[("files", Value::None), ("query", Value::str("needle"))]).unwrap();
    assert_eq!(out["matches"], Value::None);
    assert_eq!(out["passages"], Value::None);
    assert_eq!(out["summary"], Value::None);
    assert_eq!(disp["status"], Value::str("Connect files or folders to search."));

    // Connected empty list -> real empty result.
    let (out, _) = run_fif(&[("files", Value::list(vec![])), ("query", Value::str("needle"))]).unwrap();
    assert_eq!(out["matches"], Value::list(vec![]));
    assert_eq!(out["passages"], Value::Map(Arc::new(ValueMap::new())));
    assert_eq!(as_map(&out["summary"])["matches"], Value::Int(0));
}

#[test]
fn many_matches_on_one_long_line_is_fast_accurate_and_cancellable() {
    let dir = TempDir::new("many-long-line");
    // Repeat an umlaut-containing token to reach ~8 MB on one single line with >100k hits.
    // "äöü hit " is 8 chars (11 UTF-8 bytes) — Wait: use a shorter prefix so 100k hits fit ~8 MB!
    // Each unit: 80 bytes with 1 hit -> 100,000 hits = 8,000,000 bytes.
    let unit = format!("äöü hit {}\n", "x".repeat(68)).replace('\n', " ");
    let mut line = String::with_capacity(unit.len() * 100_000);
    for _ in 0..100_000 {
        line.push_str(&unit);
    }
    let f = dir.write("minified.json", line.as_bytes());
    let f_val = Value::str(f.display().to_string());

    let start = Instant::now();
    let (out, _) = run_fif(&[
        ("files", f_val.clone()),
        ("query", Value::str("hit")),
        ("max_matches", Value::Int(100_000)),
    ])
    .unwrap();
    let elapsed = start.elapsed();
    let matches = as_list(&out["matches"]);
    assert_eq!(matches.len(), 100_000);
    assert_eq!(as_map(&out["summary"])["limit_reached"], Value::Bool(false));
    assert!(elapsed < Duration::from_secs(10), "8 MB / 100k matches took too long: {elapsed:?}");

    // Check exact character columns across multi-byte umlauts.
    let unit_chars = unit.chars().count() as i64;
    assert_eq!(as_int(&as_map(&matches[0])["column"]), 5);
    assert_eq!(as_int(&as_map(&matches[1])["column"]), 5 + unit_chars);
    assert_eq!(as_int(&as_map(&matches[999])["column"]), 5 + 999 * unit_chars);

    // Cancelling inside find_iter returns promptly.
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let start = Instant::now();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(5));
        flag.store(true, Ordering::Relaxed);
    });
    let (_, disp) = run_fif_cancel(
        &[("files", f_val), ("query", Value::str("hit")), ("max_matches", Value::Int(100_000))],
        cancel,
    )
    .unwrap();
    stopper.join().unwrap();
    let cancel_elapsed = start.elapsed();
    assert!(cancel_elapsed < Duration::from_secs(1), "cancel took too long: {cancel_elapsed:?}");
    assert_eq!(disp["status"], Value::str("Search cancelled."));
}

#[cfg(windows)]
#[test]
fn invalid_windows_path_errors_alone_and_notes_status_alongside_valid_file() {
    let dir = TempDir::new("bad-win-path");
    let ok = dir.write("ok.txt", b"needle\n");
    let bad = "C:/a?b*";

    let err = run_fif(&[("files", Value::str(bad)), ("query", Value::str("needle"))]).unwrap_err();
    assert!(err.message.contains("a?b*"), "{}", err.message);
    assert!(err.message.contains("Could not read"), "{}", err.message);

    let (out, disp) = run_fif(&[
        ("files", Value::list(vec![Value::str(ok.display().to_string()), Value::str(bad)])),
        ("query", Value::str("needle")),
    ])
    .unwrap();
    assert_eq!(as_list(&out["matches"]).len(), 1);
    assert_eq!(as_map(&as_map(&out["summary"])["skipped"])["not_readable"], Value::Int(1));
    assert_eq!(disp["status"], Value::str("Found 1 match in 1 file. 1 file could not be read."));
}

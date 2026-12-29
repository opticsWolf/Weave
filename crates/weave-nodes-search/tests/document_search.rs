// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Integration tests for `DocumentSearch`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use serde_json::Value as Json;
use weave_core::node::{Context, KernelError, KernelOutput, Ui, UiEffect};
use weave_core::table::Table;
use weave_core::value::{Value, ValueMap};
use weave_lint::{Options, Severity, check_manifest};
use weave_nodes_search::index_store::{
    FileStatus, INDEX_FORMAT_VERSION, IndexKeyParts, IndexMeta, add_passages, compute_index_key,
    create_ram_index, dir_size, evict_old_indexes, execute_search, format_score, index_root_under,
    try_lock_dir,
};
use weave_nodes_search::tokenizer::StemLanguage;

const MANIFEST: &str = include_str!("../../../weave_lint/node_state_manifest.json");

static SEQ: AtomicU64 = AtomicU64::new(0);
static ENV_LOCK: Mutex<()> = Mutex::new(());

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::SeqCst);
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp-search-tests")
            .join(format!("{label}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let p = self.0.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&p, content).unwrap();
        p
    }

    fn write_bytes(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let p = self.0.join(rel);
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

/// Runs a closure with `HOME` and `USERPROFILE` temporarily pointing to `home`.
fn with_temp_home<T>(home: &Path, f: impl FnOnce() -> T) -> T {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let old_home = std::env::var_os("HOME");
    let old_up = std::env::var_os("USERPROFILE");
    unsafe {
        std::env::set_var("HOME", home);
        std::env::set_var("USERPROFILE", home);
    }
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    unsafe {
        match old_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
        match old_up {
            Some(v) => std::env::set_var("USERPROFILE", v),
            None => std::env::remove_var("USERPROFILE"),
        }
    }
    match out {
        Ok(v) => v,
        Err(e) => std::panic::resume_unwind(e),
    }
}

fn inputs(pairs: &[(&str, Value)]) -> ValueMap {
    pairs.iter().map(|(k, v)| ((*k).to_string(), v.clone())).collect()
}

fn run(map: ValueMap, cancel: Arc<AtomicBool>) -> (Result<ValueMap, KernelError>, ValueMap) {
    let entry = weave_nodes_search::entries().into_iter().next().unwrap();
    let mut kernel = (entry.make)();
    let outs = entry.spec.outputs.iter().map(|p| p.name.clone()).collect();
    let mut ctx = Context::new(cancel, outs);
    let res = kernel.compute(&map, &mut ctx).map(|o| match o {
        KernelOutput::Map(m) => m,
        _ => panic!("expected map output"),
    });
    (res, ctx.displays().iter().cloned().collect())
}

fn status_of(displays: &ValueMap) -> String {
    displays.get("status").and_then(Value::as_str).unwrap_or("").to_string()
}

fn rows_of(out: &ValueMap) -> Vec<IndexMap<String, Value>> {
    let t = Table::of(&out["results"]).expect("results must be a shared weave_core::table::Table");
    assert_eq!(t.names(), ["rank", "score", "title", "path", "line", "passage"]);
    let Value::List(items) = t.to_rows_list() else { panic!("expected list from to_rows_list") };
    assert_eq!(t.height(), items.len());
    items
        .iter()
        .map(|v| match v {
            Value::Map(m) => (**m).clone(),
            other => panic!("expected row map, got {other:?}"),
        })
        .collect()
}

#[test]
fn saved_state_matches_manifest() {
    let manifest: Json = serde_json::from_str(MANIFEST).unwrap();
    let kinds = weave_nodes_search::kinds();
    assert_eq!(kinds, ["DocumentSearch"]);
    let decl = (*weave_nodes_search::declaration("DocumentSearch")).clone();
    let recorded = manifest["classes"]["DocumentSearch"]["declaration_signature"].as_str();
    assert_eq!(
        recorded,
        Some(decl.signature().as_str()),
        "DocumentSearch signature mismatch; update node_state_manifest.json to {}",
        decl.signature()
    );
    assert_eq!(decl.state.signature, decl.signature(), "declaration state.signature mismatch");
    let findings = check_manifest(&manifest, std::slice::from_ref(&decl), &Options::default()).unwrap();
    let bad: Vec<_> =
        findings.iter().filter(|f| f.kind == decl.kind && f.severity != Severity::Info).collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn empty_query_returns_waiting_status_and_zero_results() {
    let (res, disp) = run(
        inputs(&[("query", Value::str("   ")), ("documents", Value::list(vec![Value::str("Hello world")]))]),
        Arc::new(AtomicBool::new(false)),
    );
    let out = res.unwrap();
    assert_eq!(out["count"], Value::Int(0));
    assert_eq!(out["passages"], Value::list(vec![]));
    assert!(rows_of(&out).is_empty());
    assert!(status_of(&disp).contains("Waiting for query"), "status was: {}", status_of(&disp));
}

#[test]
fn inline_documents_are_in_memory_only() {
    let home = TempDir::new("ram-only-home");
    with_temp_home(home.path(), || {
        let mut d1 = ValueMap::new();
        d1.insert("title".into(), Value::str("Optics"));
        d1.insert("path".into(), Value::str("optics.md"));
        d1.insert("text".into(), Value::str("Glass lenses refract beams of light."));

        let (res, _disp) = run(
            inputs(&[
                ("query", Value::str("refract light")),
                ("documents", Value::list(vec![Value::Map(Arc::new(d1)), Value::str("Bread dough rises.")])),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        let out = res.unwrap();
        assert_eq!(out["count"], Value::Int(1));
        let rows = rows_of(&out);
        assert_eq!(rows[0]["title"], Value::str("Optics"));
        assert_eq!(rows[0]["path"], Value::str("optics.md"));
        assert_eq!(rows[0]["rank"], Value::Int(1));
        assert!(!index_root_under(home.path()).exists(), "wire documents must not create disk index");
    });
}

#[test]
fn markdown_headings_html_text_and_skip_counts() {
    let home = TempDir::new("md-html-home");
    let docs = TempDir::new("md-html-docs");
    docs.write(
        "guide.md",
        "# Alpha Section\n\nFirst paragraph about photons.\n\n## Beta Section\n\nSecond paragraph about electrons.\n",
    );
    docs.write(
        "page.html",
        "<html><head><title>Quantum Page</title><style>.hidden{display:none}</style></head>\n\
         <body><script>var ignoredToken = 1;</script>\n<p>Superposition principle explained.</p></body></html>",
    );
    docs.write_bytes("raw.txt", b"binary\0payload");
    docs.write("report.pdf", "%PDF-1.4 fake");
    docs.write("spec.docx", "not a real docx");

    with_temp_home(home.path(), || {
        let (res, disp) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("electrons")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        let out = res.unwrap();
        assert_eq!(out["count"], Value::Int(1));
        let rows = rows_of(&out);
        assert_eq!(rows[0]["title"], Value::str("Beta Section"));
        assert_eq!(rows[0]["line"], Value::Int(5));
        let st = status_of(&disp);
        assert!(st.contains("2 unsupported"), "status: {st}");
        assert!(st.contains("1 binary"), "status: {st}");

        // HTML text extracted, script/style ignored.
        let (res_html, _) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("superposition")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        let html_out = res_html.unwrap();
        assert_eq!(html_out["count"], Value::Int(1));
        assert_eq!(rows_of(&html_out)[0]["title"], Value::str("Quantum Page"));

        let (res_script, _) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("ignoredToken")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(res_script.unwrap()["count"], Value::Int(0));
    });
}

#[test]
fn cjk_and_long_unbroken_lines_are_searchable() {
    let docs = vec![
        Value::str("今日は日本語の文書検索をテストします。黒い猫が走る。"),
        Value::str("中文全文搜索测试示例文档。"),
        Value::str(format!("prefix {} suffix", "x".repeat(5000))),
    ];
    let (res_ja, _) = run(
        inputs(&[("query", Value::str("検索")), ("documents", Value::list(docs.clone()))]),
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(res_ja.unwrap()["count"], Value::Int(1));

    let (res_single, _) = run(
        inputs(&[("query", Value::str("猫")), ("documents", Value::list(docs.clone()))]),
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(res_single.unwrap()["count"], Value::Int(1));

    let (res_zh, _) = run(
        inputs(&[("query", Value::str("\"全文搜索\"")), ("documents", Value::list(docs.clone()))]),
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(res_zh.unwrap()["count"], Value::Int(1));

    let (res_zh_bad_order, _) = run(
        inputs(&[("query", Value::str("\"索搜文全\"")), ("documents", Value::list(docs.clone()))]),
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(res_zh_bad_order.unwrap()["count"], Value::Int(0));

    let (res_long, _) = run(
        inputs(&[("query", Value::str("suffix")), ("documents", Value::list(docs))]),
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(res_long.unwrap()["count"], Value::Int(1));
}

#[test]
fn encodings_utf8_bom_utf16_and_windows_1252() {
    let home = TempDir::new("enc-home");
    let docs = TempDir::new("enc-docs");
    docs.write_bytes("bom.txt", "\u{FEFF}UniqueBomToken alpha".as_bytes());

    let mut utf16le = vec![0xFFu8, 0xFE];
    for u in "UniqueUtf16LeToken beta".encode_utf16() {
        utf16le.extend_from_slice(&u.to_le_bytes());
    }
    docs.write_bytes("le.txt", &utf16le);

    let mut utf16be = vec![0xFEu8, 0xFF];
    for u in "UniqueUtf16BeToken gamma".encode_utf16() {
        utf16be.extend_from_slice(&u.to_be_bytes());
    }
    docs.write_bytes("be.txt", &utf16be);

    // Windows-1252: "café UniqueCp1252Token"
    docs.write_bytes("cp1252.txt", b"caf\xe9 UniqueCp1252Token");

    with_temp_home(home.path(), || {
        for q in ["UniqueBomToken", "UniqueUtf16LeToken", "UniqueUtf16BeToken", "UniqueCp1252Token"] {
            let (res, _) = run(
                inputs(&[("folder", Value::str(docs.path().to_string_lossy())), ("query", Value::str(q))]),
                Arc::new(AtomicBool::new(false)),
            );
            assert_eq!(res.unwrap()["count"], Value::Int(1), "failed to find {q}");
        }
    });
}

#[test]
fn query_syntax_and_punctuation_never_fail() {
    let docs = Value::list(vec![
        Value::str("C++ (what?) is a systems language with [x]: pointers."),
        Value::str("Rust is safe and fast."),
        Value::str("Exact phrase match right here."),
    ]);
    let (res, _) = run(
        inputs(&[("query", Value::str("C++ (what?) [x]:")), ("documents", docs.clone())]),
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(res.unwrap()["count"], Value::Int(1));

    let (res_phrase, _) = run(
        inputs(&[("query", Value::str("\"exact phrase\"")), ("documents", docs.clone())]),
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(res_phrase.unwrap()["count"], Value::Int(1));

    let (res_any, _) = run(
        inputs(&[
            ("query", Value::str("rust pointers")),
            ("match_mode", Value::str("any")),
            ("documents", docs.clone()),
        ]),
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(res_any.unwrap()["count"], Value::Int(2));

    let (res_punct, _) = run(
        inputs(&[("query", Value::str("() [] : ? + -")), ("documents", docs)]),
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(res_punct.unwrap()["count"], Value::Int(0));
}

#[test]
fn incremental_update_delete_rebuild_and_corruption_recovery() {
    let home = TempDir::new("inc-home");
    let docs = TempDir::new("inc-docs");
    docs.write("a.txt", "commonword alpha");
    let b = docs.write("b.txt", "commonword beta");

    with_temp_home(home.path(), || {
        // First run indexes both files.
        let (res1, disp1) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("commonword")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(res1.unwrap()["count"], Value::Int(2));
        assert!(status_of(&disp1).contains("2 written"), "{}", status_of(&disp1));

        // Second run hits saved index with 0 updates.
        let (res2, disp2) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("commonword")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        let out2 = res2.unwrap();
        assert_eq!(out2["count"], Value::Int(2));
        assert!(!status_of(&disp2).contains("Index updated"), "{}", status_of(&disp2));
        let paths: Vec<String> =
            rows_of(&out2).into_iter().map(|r| r["path"].as_str().unwrap().to_string()).collect();
        assert!(paths[0] < paths[1], "equal scores must sort by path: {paths:?}");

        // Modify b.txt (change size so update is guaranteed even on coarse FS clocks).
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&b, "commonword updatedbeta extra").unwrap();
        let (res3, disp3) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("updatedbeta")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(res3.unwrap()["count"], Value::Int(1));
        assert!(status_of(&disp3).contains("1 written"), "{}", status_of(&disp3));

        // Delete b.txt.
        fs::remove_file(&b).unwrap();
        let (res4, disp4) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("updatedbeta")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(res4.unwrap()["count"], Value::Int(0));
        assert!(status_of(&disp4).contains("1 removed"), "{}", status_of(&disp4));

        // Corrupt meta.json and confirm automatic rebuild.
        let root_key =
            weave_stdlib::file_scan::path_dedup_key(&weave_stdlib::file_scan::clean_path(docs.path()));
        let key = compute_index_key(&IndexKeyParts {
            roots: &[root_key],
            include_raw: "",
            exclude_raw: "",
            subfolders: true,
            respect_gitignore: true,
            language: StemLanguage::English,
            max_file_size_bytes: Some(16 * 1024 * 1024),
        });
        let idx_dir = index_root_under(home.path()).join(&key);
        fs::write(idx_dir.join("meta.json"), "{broken json").unwrap();
        let (res5, disp5) = run(
            inputs(&[("folder", Value::str(docs.path().to_string_lossy())), ("query", Value::str("alpha"))]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(res5.unwrap()["count"], Value::Int(1));
        assert!(status_of(&disp5).contains("Rebuilt damaged index"), "{}", status_of(&disp5));

        // Format version mismatch triggers rebuild.
        let wrong = serde_json::json!({ "format_version": INDEX_FORMAT_VERSION + 99, "files": {} });
        fs::write(idx_dir.join("meta.json"), wrong.to_string()).unwrap();
        let (res6, disp6) = run(
            inputs(&[("folder", Value::str(docs.path().to_string_lossy())), ("query", Value::str("alpha"))]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(res6.unwrap()["count"], Value::Int(1));
        assert!(status_of(&disp6).contains("Rebuilt index for new format version"), "{}", status_of(&disp6));

        // Rebuild button hook forces a rebuild.
        let entry = weave_nodes_search::entries().into_iter().next().unwrap();
        let mut kernel = (entry.make)();
        let hooks = kernel.hooks().unwrap();
        let mut ui = Ui::new(ValueMap::new(), ValueMap::new());
        hooks.on_action("rebuild_btn", &mut ui).unwrap();
        assert!(ui.effects().iter().any(|e| matches!(e, UiEffect::Execute)));
        let mut ctx = Context::new(
            Arc::new(AtomicBool::new(false)),
            vec!["results".into(), "passages".into(), "count".into()],
        );
        let out = kernel
            .compute(
                &inputs(&[
                    ("folder", Value::str(docs.path().to_string_lossy())),
                    ("query", Value::str("alpha")),
                ]),
                &mut ctx,
            )
            .unwrap();
        let KernelOutput::Map(m) = out else { panic!("expected map") };
        assert_eq!(m["count"], Value::Int(1));
        let disp: ValueMap = ctx.displays().iter().cloned().collect();
        assert!(status_of(&disp).contains("Rebuilt index."), "{}", status_of(&disp));
    });
}

#[test]
fn cancellation_leaves_previous_index_usable() {
    let home = TempDir::new("cancel-home");
    let docs = TempDir::new("cancel-docs");
    docs.write("initial.txt", "survivortoken present");

    with_temp_home(home.path(), || {
        let (res1, _) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("survivortoken")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(res1.unwrap()["count"], Value::Int(1));

        docs.write("added.txt", "newtoken added");
        let cancelled = Arc::new(AtomicBool::new(true));
        let (res2, disp2) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("newtoken")),
            ]),
            cancelled,
        );
        assert_eq!(res2.unwrap()["count"], Value::Int(0));
        assert_eq!(status_of(&disp2), "Search cancelled.");

        // Previous index is still intact and searchable.
        let (res3, _) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("survivortoken")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(res3.unwrap()["count"], Value::Int(1));
    });
}

#[test]
fn validation_errors_name_labels_and_shorten_long_inputs() {
    let (err_missing, _) = run(
        inputs(&[("folder", Value::str("target/does-not-exist-f1-xyz")), ("query", Value::str("hi"))]),
        Arc::new(AtomicBool::new(false)),
    );
    let msg = err_missing.unwrap_err().to_string();
    assert!(msg.contains("does-not-exist-f1-xyz"), "msg: {msg}");

    let (err_docs, _) = run(
        inputs(&[("documents", Value::Int(42)), ("query", Value::str("hi"))]),
        Arc::new(AtomicBool::new(false)),
    );
    assert!(err_docs.unwrap_err().to_string().contains("Documents"));

    let long_lang = "z".repeat(1000);
    let (err_lang, _) = run(
        inputs(&[
            ("documents", Value::list(vec![Value::str("hello")])),
            ("query", Value::str("hello")),
            ("language", Value::str(&long_lang)),
        ]),
        Arc::new(AtomicBool::new(false)),
    );
    let msg = err_lang.unwrap_err().to_string();
    assert!(msg.contains("Word endings"), "msg: {msg}");
    assert!(msg.len() < 200, "long input must be shortened: {msg}");

    let (err_limit, _) = run(
        inputs(&[
            ("documents", Value::list(vec![Value::str("hello")])),
            ("query", Value::str("hello")),
            ("max_results", Value::Int(500)),
        ]),
        Arc::new(AtomicBool::new(false)),
    );
    assert!(err_limit.unwrap_err().to_string().contains("Results"));
}

#[test]
fn subfolders_and_gitignore_and_max_size_are_respected() {
    let home = TempDir::new("filter-home");
    let docs = TempDir::new("filter-docs");
    docs.write(".gitignore", "ignored.txt\n");
    docs.write("top.txt", "filtertoken top");
    docs.write("ignored.txt", "filtertoken ignored");
    docs.write("sub/deep.txt", "filtertoken deep");
    docs.write("big.txt", &"filtertoken ".repeat(5000));

    with_temp_home(home.path(), || {
        // Default: subfolders on, gitignore on, max_file_size tiny -> ignores ignored.txt & big.txt.
        let (res, disp) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("filtertoken")),
                ("max_file_size_mb", Value::Float(0.01)),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(res.unwrap()["count"], Value::Int(2));
        assert!(status_of(&disp).contains("1 too large"), "{}", status_of(&disp));

        // Subfolders off: finds only top.txt.
        let (res_nosub, _) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("filtertoken")),
                ("subfolders", Value::Bool(false)),
                ("max_file_size_mb", Value::Float(0.01)),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(res_nosub.unwrap()["count"], Value::Int(1));

        // Gitignore off: includes ignored.txt too.
        let (res_all, _) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("filtertoken")),
                ("respect_gitignore", Value::Bool(false)),
                ("max_file_size_mb", Value::Float(0.01)),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(res_all.unwrap()["count"], Value::Int(3));
    });
}

#[test]
fn lru_eviction_removes_oldest_index_first() {
    let root = TempDir::new("evict-root");
    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    let old_key = "a".repeat(64);
    let mid_key = "b".repeat(64);
    let keep_key = "c".repeat(64);

    for (key, age_ms) in [(&old_key, 300_000u64), (&mid_key, 120_000u64), (&keep_key, 0u64)] {
        let d = root.path().join(key);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("blob.bin"), vec![0u8; 4096]).unwrap();
        fs::write(d.join("last_used"), now_ms.saturating_sub(age_ms).to_string()).unwrap();
    }
    let keep = root.path().join(&keep_key);
    assert!(dir_size(root.path()) > 9000);
    evict_old_indexes(root.path(), &keep, 8500);
    assert!(!root.path().join(&old_key).exists(), "oldest index should be evicted");
    assert!(root.path().join(&mid_key).exists(), "newer index should remain");
    assert!(keep.exists(), "keep_dir should remain");
}

#[test]
fn combined_folder_and_inline_documents_search_both() {
    let home = TempDir::new("combo-home");
    let docs = TempDir::new("combo-docs");
    docs.write("disk.txt", "sharedkeyword from disk file");

    with_temp_home(home.path(), || {
        let mut d = ValueMap::new();
        d.insert("title".into(), Value::str("Wire Doc"));
        d.insert("path".into(), Value::str("wire.md"));
        d.insert("text".into(), Value::str("sharedkeyword from wire document"));

        let (res, _) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("documents", Value::list(vec![Value::Map(Arc::new(d))])),
                ("query", Value::str("sharedkeyword")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        let out = res.unwrap();
        assert_eq!(out["count"], Value::Int(2));
        let paths: Vec<String> =
            rows_of(&out).into_iter().map(|r| r["path"].as_str().unwrap().to_string()).collect();
        assert!(paths.iter().any(|p| p.ends_with("disk.txt")), "{paths:?}");
        assert!(paths.iter().any(|p| p == "wire.md"), "{paths:?}");
    });
}

#[test]
fn contended_writer_lock_searches_existing_index_without_removing_lock() {
    let home = TempDir::new("lock-home");
    let docs = TempDir::new("lock-docs");
    docs.write("one.txt", "lockedtoken initial");

    with_temp_home(home.path(), || {
        let (res1, _) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("lockedtoken")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(res1.unwrap()["count"], Value::Int(1));

        // Add a new file so the next search tries to acquire the writer lock.
        docs.write("two.txt", "lockedtoken added");

        // Hold tantivy's live writer lock in this process.
        let root_key =
            weave_stdlib::file_scan::path_dedup_key(&weave_stdlib::file_scan::clean_path(docs.path()));
        let key = compute_index_key(&IndexKeyParts {
            roots: &[root_key],
            include_raw: "",
            exclude_raw: "",
            subfolders: true,
            respect_gitignore: true,
            language: StemLanguage::English,
            max_file_size_bytes: Some(16 * 1024 * 1024),
        });
        let idx_dir = index_root_under(home.path()).join(&key);
        let (index, _, _) =
            weave_nodes_search::index_store::try_open_disk_index(&idx_dir, StemLanguage::English)
                .0
                .expect("existing index must open");
        let _held_writer =
            weave_nodes_search::index_store::acquire_writer(&index, 1, &Arc::new(AtomicBool::new(false)));
        assert!(_held_writer.is_ok(), "must acquire writer lock");

        // Now a search should wait briefly, fall back to the existing committed
        // index, keep the lock file intact, and note the contention in status.
        let (res2, disp2) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("lockedtoken")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        let out2 = res2.unwrap();
        assert_eq!(out2["count"], Value::Int(1), "should search existing committed index");
        assert!(status_of(&disp2).contains("busy"), "status: {}", status_of(&disp2));
        assert!(idx_dir.join("tantivy/.tantivy-writer.lock").exists(), "must not delete live lock");
    });
}

#[test]
fn deterministic_top_k_finds_best_matches_across_positions_and_segments() {
    use weave_nodes_search::chunker::Passage;

    let filler = " ordinary filler text without the target fruit ".repeat(20);
    for best_pos in [0usize, 100, 200] {
        let mut docs = Vec::with_capacity(201);
        for i in 0..201 {
            let text =
                if i == best_pos { format!("apple apple apple{filler}") } else { format!("apple{filler}") };
            docs.push(Value::str(text));
        }
        let (res, _) = run(
            inputs(&[
                ("documents", Value::list(docs)),
                ("query", Value::str("apple")),
                ("max_results", Value::Int(5)),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        let out = res.unwrap();
        assert_eq!(out["count"], Value::Int(5));
        let rows = rows_of(&out);
        assert_eq!(
            rows[0]["path"],
            Value::str(format!("document:{}", best_pos + 1)),
            "best doc at pos {best_pos} must rank first: {:?}",
            rows.iter().map(|r| &r["path"]).collect::<Vec<_>>()
        );
        assert_eq!(rows[0]["score"], Value::Float(1.0));
    }

    // Multi-segment verification against full sort and tie-breaking at cutoff.
    let (index, fields) = create_ram_index(StemLanguage::English);
    let mut writer = index.writer_with_num_threads(1, 15_000_000).unwrap();
    for batch in 0..5usize {
        for j in 0..40usize {
            let idx = batch * 40 + j;
            let path = format!("p/{idx:03}.md");
            let body = if idx == 187 {
                format!("apple apple apple apple{filler}")
            } else if idx == 53 {
                format!("apple apple apple{filler}")
            } else {
                format!("apple{filler}")
            };
            add_passages(
                &writer,
                fields,
                &path,
                &path,
                &[Passage { title: "Doc".into(), line: 1, text: body }],
            )
            .unwrap();
        }
        writer.commit().unwrap();
    }
    drop(writer);
    let mut q_builder = tantivy::query::TermQuery::new(
        tantivy::Term::from_field_text(fields.body, "appl"),
        tantivy::schema::IndexRecordOption::WithFreqsAndPositions,
    );
    let top5 = execute_search(&index, fields, &q_builder, 5).unwrap();
    let all = execute_search(&index, fields, &q_builder, 200).unwrap();
    assert_eq!(top5.len(), 5);
    assert_eq!(
        top5.iter().map(|h| (h.path.as_str(), h.line)).collect::<Vec<_>>(),
        all[..5].iter().map(|h| (h.path.as_str(), h.line)).collect::<Vec<_>>(),
        "top 5 across multiple segments must equal full sorted prefix"
    );
    assert_eq!(top5[0].path, "p/187.md");
    assert_eq!(top5[1].path, "p/053.md");
    // Remaining 3 slots are ties -> smallest paths in ascending order.
    assert_eq!(top5[2].path, "p/000.md");
    assert_eq!(top5[3].path, "p/001.md");
    assert_eq!(top5[4].path, "p/002.md");
    let _ = &mut q_builder;
}

#[test]
fn skipped_binary_and_too_large_are_cached_without_rewriting_manifest() {
    let home = TempDir::new("skip-cache-home");
    let docs = TempDir::new("skip-cache-docs");
    docs.write("ok.txt", "cachetoken hello world");
    let bin = docs.write_bytes("bin.txt", b"binary\0data");
    docs.write("big.txt", &"cachetoken ".repeat(5000));

    with_temp_home(home.path(), || {
        let (r1, d1) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("cachetoken")),
                ("max_file_size_mb", Value::Float(0.01)),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(r1.unwrap()["count"], Value::Int(1));
        assert!(status_of(&d1).contains("1 binary"), "{}", status_of(&d1));
        assert!(status_of(&d1).contains("1 too large"), "{}", status_of(&d1));

        let root_key =
            weave_stdlib::file_scan::path_dedup_key(&weave_stdlib::file_scan::clean_path(docs.path()));
        let key = compute_index_key(&IndexKeyParts {
            roots: &[root_key],
            include_raw: "",
            exclude_raw: "",
            subfolders: true,
            respect_gitignore: true,
            language: StemLanguage::English,
            max_file_size_bytes: Some((0.01 * 1_048_576.0_f64).round() as u64),
        });
        let meta_path = index_root_under(home.path()).join(&key).join("meta.json");
        let meta1: IndexMeta = serde_json::from_str(&fs::read_to_string(&meta_path).unwrap()).unwrap();
        assert!(meta1.files.values().any(|e| e.status == FileStatus::Binary));
        assert!(meta1.files.values().any(|e| e.status == FileStatus::TooLarge));
        let mtime1 = fs::metadata(&meta_path).unwrap().modified().unwrap();

        std::thread::sleep(Duration::from_millis(30));
        let (r2, d2) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("cachetoken")),
                ("max_file_size_mb", Value::Float(0.01)),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(r2.unwrap()["count"], Value::Int(1));
        let st2 = status_of(&d2);
        assert!(st2.contains("1 binary"), "{st2}");
        assert!(st2.contains("1 too large"), "{st2}");
        assert!(!st2.contains("Index updated"), "{st2}");
        let mtime2 = fs::metadata(&meta_path).unwrap().modified().unwrap();
        assert_eq!(mtime1, mtime2, "meta.json must not be rewritten when nothing changed");

        // Replacing binary file with text updates only that file.
        std::thread::sleep(Duration::from_millis(30));
        fs::write(&bin, "cachetoken now text").unwrap();
        let (r3, d3) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("cachetoken")),
                ("max_file_size_mb", Value::Float(0.01)),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(r3.unwrap()["count"], Value::Int(2));
        assert!(status_of(&d3).contains("1 written"), "{}", status_of(&d3));
    });
}

#[test]
fn indexed_file_becoming_unreadable_reports_kept_old_text_and_does_not_commit() {
    let home = TempDir::new("unread-home");
    let docs = TempDir::new("unread-docs");
    let target = docs.write("note.txt", "keptoldtoken original content");

    with_temp_home(home.path(), || {
        let (r1, _) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("keptoldtoken")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(r1.unwrap()["count"], Value::Int(1));

        let root_key =
            weave_stdlib::file_scan::path_dedup_key(&weave_stdlib::file_scan::clean_path(docs.path()));
        let key = compute_index_key(&IndexKeyParts {
            roots: &[root_key],
            include_raw: "",
            exclude_raw: "",
            subfolders: true,
            respect_gitignore: true,
            language: StemLanguage::English,
            max_file_size_bytes: Some(16 * 1024 * 1024),
        });
        let meta_path = index_root_under(home.path()).join(&key).join("meta.json");
        let mtime1 = fs::metadata(&meta_path).unwrap().modified().unwrap();

        // Make the file unreadable while changing its mtime/size so the diff tries to re-read it.
        #[cfg(windows)]
        let _guard = {
            use std::os::windows::fs::OpenOptionsExt;
            let mut f = fs::OpenOptions::new().write(true).share_mode(0).open(&target).unwrap();
            use std::io::Write;
            let _ = f.write_all(b" extra bytes");
            f
        };
        #[cfg(unix)]
        let _guard = {
            use std::os::unix::fs::PermissionsExt;
            fs::write(&target, "keptoldtoken original content extra bytes").unwrap();
            let mut perms = fs::metadata(&target).unwrap().permissions();
            perms.set_mode(0o000);
            fs::set_permissions(&target, perms).unwrap();
            target.clone()
        };

        std::thread::sleep(Duration::from_millis(30));
        let (r2, d2) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("keptoldtoken")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        let out2 = r2.unwrap();
        let st2 = status_of(&d2);
        assert_eq!(out2["count"], Value::Int(1), "previous passage stays searchable");
        assert!(st2.contains("Kept previous text for 1 unreadable file"), "{st2}");
        assert!(!st2.contains("Index updated"), "{st2}");
        let mtime2 = fs::metadata(&meta_path).unwrap().modified().unwrap();
        assert_eq!(mtime1, mtime2, "unreadable file must not rewrite meta.json");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&_guard).unwrap().permissions();
            perms.set_mode(0o644);
            fs::set_permissions(&_guard, perms).unwrap();
        }
    });
}

#[test]
fn concurrent_dir_lock_protects_manifest_rebuild_and_eviction() {
    let home = TempDir::new("race-home");
    let docs = TempDir::new("race-docs");
    docs.write("seed.txt", "racetoken seed");

    with_temp_home(home.path(), || {
        // Seed initial index.
        let (r0, _) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("racetoken")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(r0.unwrap()["count"], Value::Int(1));

        // 4(a): Two threads add distinct files concurrently; after deleting one,
        // it must not remain stuck in the index due to a stale manifest write.
        let fa = docs.write("a.txt", "racetoken alpha");
        let fb = docs.write("b.txt", "racetoken beta");
        let folder_str = docs.path().to_string_lossy().to_string();
        let f1 = folder_str.clone();
        let f2 = folder_str.clone();
        let h1 = std::thread::spawn(move || {
            run(
                inputs(&[("folder", Value::str(f1)), ("query", Value::str("racetoken"))]),
                Arc::new(AtomicBool::new(false)),
            )
            .0
            .unwrap()
        });
        let h2 = std::thread::spawn(move || {
            run(
                inputs(&[("folder", Value::str(f2)), ("query", Value::str("racetoken"))]),
                Arc::new(AtomicBool::new(false)),
            )
            .0
            .unwrap()
        });
        let _ = (h1.join().unwrap(), h2.join().unwrap());
        let (r_both, _) = run(
            inputs(&[("folder", Value::str(&folder_str)), ("query", Value::str("racetoken"))]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(r_both.unwrap()["count"], Value::Int(3));
        fs::remove_file(&fa).unwrap();
        let (r_after_del, _) = run(
            inputs(&[("folder", Value::str(&folder_str)), ("query", Value::str("alpha"))]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(r_after_del.unwrap()["count"], Value::Int(0));
        let (r_keep, _) = run(
            inputs(&[("folder", Value::str(&folder_str)), ("query", Value::str("beta"))]),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(r_keep.unwrap()["count"], Value::Int(1));
        assert!(fb.exists());
    });

    // 4(b): External lock protects an in-progress folder without meta.json from deletion.
    let home_b = TempDir::new("race-b-home");
    let docs_b = TempDir::new("race-b-docs");
    docs_b.write("doc.txt", "buildtoken hello");
    with_temp_home(home_b.path(), || {
        let root = index_root_under(home_b.path());
        let root_key =
            weave_stdlib::file_scan::path_dedup_key(&weave_stdlib::file_scan::clean_path(docs_b.path()));
        let key = compute_index_key(&IndexKeyParts {
            roots: &[root_key],
            include_raw: "",
            exclude_raw: "",
            subfolders: true,
            respect_gitignore: true,
            language: StemLanguage::English,
            max_file_size_bytes: Some(16 * 1024 * 1024),
        });
        let idx_dir = root.join(&key);
        fs::create_dir_all(&idx_dir).unwrap();
        let sentinel = idx_dir.join("sentinel");
        fs::write(&sentinel, "in-progress").unwrap();
        let _lock = try_lock_dir(&root, &key).unwrap().expect("must acquire external lock");

        let (res, _) = run(
            inputs(&[
                ("folder", Value::str(docs_b.path().to_string_lossy())),
                ("query", Value::str("buildtoken")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(res.is_err(), "must report busy when no committed index exists");
        assert!(sentinel.exists(), "must never delete a locked folder without meta.json");
    });

    // 4(c): Eviction skips a sibling index whose external lock is held.
    let root_c = TempDir::new("evict-lock-root");
    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    let locked_key = "d".repeat(64);
    let keep_key = "e".repeat(64);
    let locked_dir = root_c.path().join(&locked_key);
    let keep_dir = root_c.path().join(&keep_key);
    fs::create_dir_all(&locked_dir).unwrap();
    fs::create_dir_all(&keep_dir).unwrap();
    fs::write(locked_dir.join("blob.bin"), vec![0u8; 4096]).unwrap();
    fs::write(locked_dir.join("last_used"), now_ms.saturating_sub(300_000).to_string()).unwrap();
    fs::write(keep_dir.join("blob.bin"), vec![0u8; 4096]).unwrap();
    fs::write(keep_dir.join("last_used"), now_ms.to_string()).unwrap();
    let _held = try_lock_dir(root_c.path(), &locked_key).unwrap().expect("must lock old dir");
    evict_old_indexes(root_c.path(), &keep_dir, 4096);
    assert!(locked_dir.exists(), "eviction must skip locked index directory");
}

#[test]
fn relative_scores_and_both_sources_note_and_formatting() {
    assert_eq!(format_score(1.0), "1.00");
    assert_eq!(format_score(0.002512), "0.002512");
    assert_eq!(format_score(0.62341), "0.6234");
    assert_eq!(format_score(0.0), "0.00");

    let home = TempDir::new("rel-home");
    let docs = TempDir::new("rel-docs");
    docs.write("disk.txt", "reltoken disk");
    with_temp_home(home.path(), || {
        let (res, disp) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("documents", Value::list(vec![Value::str("reltoken wire")])),
                ("query", Value::str("reltoken")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        let out = res.unwrap();
        let rows = rows_of(&out);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["score"], Value::Float(1.0));
        let Value::Opaque(o) = &out["results"] else { panic!("expected table") };
        assert_eq!(o.as_table().unwrap().cell_text(0, 1), "1.0");
        assert!(
            status_of(&disp).contains("Folder and documents were ranked separately."),
            "status: {}",
            status_of(&disp)
        );
    });
}

#[test]
fn empty_query_returns_shared_empty_table() {
    let (res, _) = run(
        inputs(&[("query", Value::str("")), ("documents", Value::list(vec![Value::str("Hello")]))]),
        Arc::new(AtomicBool::new(false)),
    );
    let out = res.unwrap();
    let t = Table::of(&out["results"]).expect("results must be a shared Table");
    assert_eq!(t.height(), 0);
    assert_eq!(t.width(), 6);
}

#[test]
#[ignore = "large-input benchmark: 20,000 small files and one 100 MB file"]
fn bench_large_inputs() {
    use std::time::Instant;

    // 1) 20,000 small files
    let home = TempDir::new("bench-home-20k");
    let docs = TempDir::new("bench-docs-20k");
    for i in 0..20_000usize {
        let bucket = i % 100;
        let rel = format!("b{bucket:02}/doc_{i:05}.md");
        let needle = if i == 12_345 { "uniquebenchneedle" } else { "ordinary" };
        docs.write(
            &rel,
            &format!("# Note {i}\n\nThis is sample document number {i} with {needle} content about optics and search.\n"),
        );
    }

    with_temp_home(home.path(), || {
        let t0 = Instant::now();
        let (r1, d1) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("uniquebenchneedle")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        let first = t0.elapsed();
        assert_eq!(r1.unwrap()["count"], Value::Int(1));

        let t1 = Instant::now();
        let (r2, d2) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("uniquebenchneedle")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        let second = t1.elapsed();
        assert_eq!(r2.unwrap()["count"], Value::Int(1));

        // Change one file
        std::thread::sleep(Duration::from_millis(20));
        docs.write(
            "b45/doc_12345.md",
            "# Note 12345\n\nUpdated content with uniquebenchneedle and extra changedmarker text.\n",
        );
        let t2 = Instant::now();
        let (r3, d3) = run(
            inputs(&[
                ("folder", Value::str(docs.path().to_string_lossy())),
                ("query", Value::str("changedmarker")),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        let after_one = t2.elapsed();
        assert_eq!(r3.unwrap()["count"], Value::Int(1));

        let idx_bytes = dir_size(&index_root_under(home.path()));
        println!(
            "BENCH_20K first={first:?} second={second:?} one_changed={after_one:?} index_bytes={idx_bytes} status1={:?} status2={:?} status3={:?}",
            status_of(&d1),
            status_of(&d2),
            status_of(&d3)
        );
    });

    // 2) One 100 MB file
    let home2 = TempDir::new("bench-home-100m");
    let docs2 = TempDir::new("bench-docs-100m");
    let chunk = "Optics and full text document search benchmark line with ordinary prose words.\n";
    let mut big = String::with_capacity(100 * 1024 * 1024 + 1024);
    while big.len() < 100 * 1024 * 1024 {
        big.push_str(chunk);
    }
    big.push_str("\n# Tail\n\nSpecial tailneedle100mb token at the end.\n");
    let big_path = docs2.write("huge.txt", &big);
    drop(big);

    with_temp_home(home2.path(), || {
        let t0 = Instant::now();
        let (r1, d1) = run(
            inputs(&[
                ("folder", Value::str(docs2.path().to_string_lossy())),
                ("query", Value::str("tailneedle100mb")),
                ("max_file_size_mb", Value::Float(128.0)),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        let first = t0.elapsed();
        assert_eq!(r1.unwrap()["count"], Value::Int(1));

        let t1 = Instant::now();
        let (r2, d2) = run(
            inputs(&[
                ("folder", Value::str(docs2.path().to_string_lossy())),
                ("query", Value::str("tailneedle100mb")),
                ("max_file_size_mb", Value::Float(128.0)),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        let second = t1.elapsed();
        assert_eq!(r2.unwrap()["count"], Value::Int(1));

        // Append a tiny marker to the 100 MB file.
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&big_path).unwrap();
        writeln!(f, "Appended hundredmbchanged marker.").unwrap();
        drop(f);

        let t2 = Instant::now();
        let (r3, d3) = run(
            inputs(&[
                ("folder", Value::str(docs2.path().to_string_lossy())),
                ("query", Value::str("hundredmbchanged")),
                ("max_file_size_mb", Value::Float(128.0)),
            ]),
            Arc::new(AtomicBool::new(false)),
        );
        let after_one = t2.elapsed();
        assert_eq!(r3.unwrap()["count"], Value::Int(1));

        let idx_bytes = dir_size(&index_root_under(home2.path()));
        println!(
            "BENCH_100M first={first:?} second={second:?} one_changed={after_one:?} index_bytes={idx_bytes} status1={:?} status2={:?} status3={:?}",
            status_of(&d1),
            status_of(&d2),
            status_of(&d3)
        );
    });
}

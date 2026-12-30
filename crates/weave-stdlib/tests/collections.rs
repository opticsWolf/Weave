// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Integration tests for the D1 `List`, `Dictionary`, and `JSON` nodes.

use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use indexmap::IndexMap;
use serde_json::json;
use weave_array::Array;
use weave_core::node::{Context, KernelError, KernelOutput, Ui, UiEffect};
use weave_core::value::{Opaque, TableSource, Value, ValueMap};

fn run_with(
    kind: &str,
    inputs: &[(&str, Value)],
    wired: &[&str],
    cancel: bool,
) -> Result<(ValueMap, ValueMap), KernelError> {
    let entry = weave_stdlib::catalog().get(kind).unwrap().clone();
    let mut kernel = (entry.make)();
    let mut ctx = Context::new(
        Arc::new(AtomicBool::new(cancel)),
        entry.spec.outputs.iter().map(|p| p.name.clone()).collect(),
    )
    .with_wired_inputs(wired.iter().map(|s| (*s).to_string()).collect());
    let map: ValueMap = inputs.iter().map(|(k, v)| ((*k).to_string(), v.clone())).collect();
    let out = match kernel.compute(&map, &mut ctx)? {
        KernelOutput::Map(m) => m,
        other => panic!("{kind}: unexpected output {other:?}"),
    };
    Ok((out, ctx.displays().iter().cloned().collect()))
}

fn run(kind: &str, inputs: &[(&str, Value)]) -> (ValueMap, ValueMap) {
    let wired: Vec<&str> = inputs.iter().map(|(k, _)| *k).collect();
    run_with(kind, inputs, &wired, false).unwrap()
}

fn run_err(kind: &str, inputs: &[(&str, Value)]) -> String {
    let wired: Vec<&str> = inputs.iter().map(|(k, _)| *k).collect();
    let err = run_with(kind, inputs, &wired, false).unwrap_err();
    assert!(!err.cancelled, "{kind}: unexpected cancel error");
    err.message
}

fn status(displays: &ValueMap) -> &str {
    displays.get("status").and_then(Value::as_str).unwrap_or("")
}

fn make_map(pairs: &[(&str, Value)]) -> Value {
    let mut m = IndexMap::new();
    for (k, v) in pairs {
        m.insert((*k).to_string(), v.clone());
    }
    Value::map(m)
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("weave-d1-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[derive(Debug)]
struct FakeTable {
    columns: Vec<String>,
    dtypes: Vec<String>,
    rows: Vec<Vec<String>>,
    nulls: Vec<Vec<bool>>,
}

impl TableSource for FakeTable {
    fn rows(&self) -> usize {
        self.rows.len()
    }
    fn columns(&self) -> Vec<String> {
        self.columns.clone()
    }
    fn dtypes(&self) -> Vec<String> {
        self.dtypes.clone()
    }
    fn cell_text(&self, row: usize, col: usize) -> String {
        self.rows[row][col].clone()
    }
    fn is_null(&self, row: usize, col: usize) -> bool {
        self.nulls.get(row).and_then(|r| r.get(col)).copied().unwrap_or(false)
    }
}

impl Opaque for FakeTable {
    fn type_name(&self) -> String {
        "DataFrame".into()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_table(&self) -> Option<&dyn TableSource> {
        Some(self)
    }
}

#[derive(Debug)]
struct UnknownOpaque;

impl Opaque for UnknownOpaque {
    fn type_name(&self) -> String {
        "Widget".into()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[test]
fn waiting_when_required_inputs_missing() {
    let checks: &[(&str, &[&str])] = &[
        ("GetItem", &["value"]),
        ("SetItem", &["data"]),
        ("ItemCount", &["length"]),
        ("SortList", &["list"]),
        ("FilterList", &["list", "rejected"]),
        ("ReverseList", &["list"]),
        ("SliceList", &["list"]),
        ("JoinLists", &["list"]),
        ("UniqueItems", &["list", "counts"]),
        ("DictionaryKeys", &["keys", "values"]),
        ("ReadJson", &["data"]),
        ("WriteJson", &["text", "saved_path"]),
    ];
    for &(kind, outs) in checks {
        let (o, d) = run_with(kind, &[], &[], false).unwrap();
        for &p in outs {
            assert_eq!(o[p], Value::None, "{kind}.{p}");
        }
        assert!(status(&d).starts_with("Waiting for "), "{kind}: {:?}", status(&d));
    }
}

#[test]
fn get_item_covers_index_key_path_default_and_errors() {
    let list = Value::list(vec![Value::str("a"), Value::str("b"), Value::str("c")]);
    assert_eq!(run("GetItem", &[("data", list.clone()), ("key", Value::Int(0))]).0["value"], Value::str("a"));
    assert_eq!(
        run("GetItem", &[("data", list.clone()), ("key", Value::Int(-1))]).0["value"],
        Value::str("c")
    );
    assert_eq!(
        run("GetItem", &[("data", list.clone()), ("key", Value::Int(-3))]).0["value"],
        Value::str("a")
    );
    // Numeric text is never turned into a position.
    let err = run_err("GetItem", &[("data", list.clone()), ("key", Value::str("0"))]);
    assert!(err.contains("not text"), "{err}");
    let err = run_err("GetItem", &[("data", list.clone()), ("key", Value::Float(1.5))]);
    assert!(err.contains("whole number"), "{err}");
    let err = run_err("GetItem", &[("data", list.clone()), ("key", Value::Bool(true))]);
    assert!(err.contains("true/false"), "{err}");
    let err = run_err("GetItem", &[("data", list.clone()), ("key", Value::Int(5))]);
    assert!(err.contains("5") && err.contains("0 to 2"), "{err}");
    // Empty list error.
    let err = run_err("GetItem", &[("data", Value::list(vec![])), ("key", Value::Int(0))]);
    assert!(err.contains("empty"), "{err}");
    // Default returned when missing (including wired None).
    assert_eq!(
        run("GetItem", &[("data", list.clone()), ("key", Value::Int(9)), ("default", Value::Int(42))]).0["value"],
        Value::Int(42)
    );
    assert_eq!(
        run_with(
            "GetItem",
            &[("data", list.clone()), ("key", Value::Int(9)), ("default", Value::None)],
            &["data", "key", "default"],
            false
        )
        .unwrap()
        .0["value"],
        Value::None
    );
    // Missing key on a dict with >5 keys lists at most 5.
    let big_dict = make_map(&[
        ("k1", Value::Int(1)),
        ("k2", Value::Int(2)),
        ("k3", Value::Int(3)),
        ("k4", Value::Int(4)),
        ("k5", Value::Int(5)),
        ("k6", Value::Int(6)),
        ("k7", Value::Int(7)),
    ]);
    let err = run_err("GetItem", &[("data", big_dict), ("key", Value::str("missing"))]);
    assert!(err.contains("missing") && err.contains("first 5 of 7") && !err.contains("k6"), "{err}");
    // Nested path with dots, escaped dots, and quoted keys.
    let nested = make_map(&[
        ("users", Value::list(vec![make_map(&[("name", Value::str("Ada"))])])),
        ("a.b", make_map(&[("x.y", Value::Int(99))])),
    ]);
    assert_eq!(
        run("GetItem", &[("data", nested.clone()), ("path", Value::str("users[0].name"))]).0["value"],
        Value::str("Ada")
    );
    assert_eq!(
        run("GetItem", &[("data", nested.clone()), ("path", Value::str(r#"a\.b["x.y"]"#))]).0["value"],
        Value::Int(99)
    );
    assert_eq!(
        run("GetItem", &[("data", nested.clone()), ("path", Value::str("['a.b']['x.y']"))]).0["value"],
        Value::Int(99)
    );
    // Both key and path errors.
    let err = run_err(
        "GetItem",
        &[("data", nested), ("key", Value::str("users")), ("path", Value::str("users[0]"))],
    );
    assert!(err.contains("not both"), "{err}");
    // Array without wire cast errors plainly.
    let arr = Value::from(Array::from_vec(vec![1.0_f64, 2.0], vec![2]).unwrap());
    let err = run_err("GetItem", &[("data", arr), ("key", Value::Int(0))]);
    assert!(err.contains("array"), "{err}");
}

#[test]
fn get_item_key_drop_down_lists_the_keys_and_picks_one() {
    let names = |d: &ValueMap| -> Vec<String> {
        let Value::List(items) = &d["key"] else { return Vec::new() };
        let name = |v: &Value| match v {
            Value::Map(m) => m["name"].as_str().unwrap().to_string(),
            other => panic!("{other:?}"),
        };
        items.iter().map(name).collect()
    };
    // The key comes from the control: it is not wired.
    let pick = |data: &Value, key: &str| {
        run_with("GetItem", &[("data", data.clone()), ("key", Value::str(key))], &["data"], false)
    };
    let dict = make_map(&[("name", Value::str("Ada")), ("0", Value::Int(7))]);
    let (o, d) = pick(&dict, "name").unwrap();
    assert_eq!(o["value"], Value::str("Ada"));
    assert_eq!(names(&d), ["name", "0"]);
    assert_eq!(pick(&dict, "0").unwrap().0["value"], Value::Int(7), "a dictionary's key stays text");
    // Nothing chosen yet: it waits, and lists what there is.
    let (o, d) = pick(&dict, "").unwrap();
    assert_eq!((&o["value"], status(&d)), (&Value::None, "Waiting for key"));
    assert_eq!(names(&d), ["name", "0"]);
    assert!(pick(&dict, "gone").unwrap_err().message.contains("gone"));
    // A list offers its positions.
    let list = Value::list(vec![Value::str("a"), Value::str("b")]);
    let (o, d) = pick(&list, "1").unwrap();
    assert_eq!((&o["value"], names(&d)), (&Value::str("b"), vec!["0".to_string(), "1".to_string()]));
    assert_eq!(pick(&list, "-1").unwrap().0["value"], Value::str("b"));
    assert!(pick(&list, "name").unwrap_err().message.contains("not text"));
    // A key past the limit is still among the choices.
    let long = Value::list(vec![Value::Int(1); 5_000]);
    let (_, d) = pick(&long, "4999").unwrap();
    assert_eq!((names(&d).len(), names(&d).last().map(String::as_str)), (2_001, Some("4999")));
    // No data: no choices.
    let (_, d) = run_with("GetItem", &[("key", Value::str("a"))], &[], false).unwrap();
    assert_eq!(d["key"], Value::None);
}

#[test]
fn set_item_returns_changed_copy_without_mutating_input() {
    let list = Value::list(vec![Value::Int(10), Value::Int(20)]);
    let (o, _) = run("SetItem", &[("data", list.clone()), ("key", Value::Int(0)), ("value", Value::Int(99))]);
    assert_eq!(o["data"], Value::list(vec![Value::Int(99), Value::Int(20)]));
    assert_eq!(list, Value::list(vec![Value::Int(10), Value::Int(20)]));
    // Negative index and append at length.
    let (o, _) = run("SetItem", &[("data", list.clone()), ("key", Value::Int(-1)), ("value", Value::Int(7))]);
    assert_eq!(o["data"], Value::list(vec![Value::Int(10), Value::Int(7)]));
    let (o, _) = run("SetItem", &[("data", list.clone()), ("key", Value::Int(2)), ("value", Value::Int(30))]);
    assert_eq!(o["data"], Value::list(vec![Value::Int(10), Value::Int(20), Value::Int(30)]));
    // Beyond length errors.
    let err = run_err("SetItem", &[("data", list.clone()), ("key", Value::Int(3)), ("value", Value::Int(1))]);
    assert!(err.contains("out of range"), "{err}");
    // Dict keeps order on replace and appends new key.
    let dict = make_map(&[("b", Value::Int(2)), ("a", Value::Int(1))]);
    let (o, _) =
        run("SetItem", &[("data", dict.clone()), ("key", Value::str("b")), ("value", Value::Int(22))]);
    let Value::Map(m) = &o["data"] else { panic!() };
    assert_eq!(m.keys().map(String::as_str).collect::<Vec<_>>(), ["b", "a"]);
    assert_eq!(m["b"], Value::Int(22));
    let Value::Map(orig) = &dict else { panic!() };
    assert_eq!(orig["b"], Value::Int(2));
}

#[test]
fn item_count_measures_list_dict_and_unicode_text() {
    assert_eq!(run("ItemCount", &[("data", Value::list(vec![]))]).0["length"], Value::Int(0));
    assert_eq!(run("ItemCount", &[("data", make_map(&[]))]).0["length"], Value::Int(0));
    assert_eq!(run("ItemCount", &[("data", Value::str(""))]).0["length"], Value::Int(0));
    assert_eq!(run("ItemCount", &[("data", Value::str("café👋"))]).0["length"], Value::Int(5));
    let err = run_err("ItemCount", &[("data", Value::Int(42))]);
    assert!(err.contains("list, dictionary, text, or table"), "{err}");
}

#[test]
fn sort_list_covers_exact_numbers_nan_natural_case_stability_and_dicts() {
    // Large integers exact (2^53 + 1 > 2^53.0) and NaN last in BOTH directions.
    let big: i64 = 9_007_199_254_740_993;
    let below_i: i64 = 9_007_199_254_740_992;
    let below_f: f64 = 9_007_199_254_740_992.0;
    let nums = Value::list(vec![
        Value::Float(f64::NAN),
        Value::Int(big),
        Value::Float(below_f),
        Value::Int(below_i),
    ]);
    let (asc, _) = run("SortList", &[("list", nums.clone()), ("order", Value::str("ascending"))]);
    let Value::List(asc_items) = &asc["list"] else { panic!() };
    assert!(matches!(asc_items[0], Value::Float(f) if f == below_f));
    assert!(matches!(asc_items[1], Value::Int(i) if i == below_i)); // stability preserved
    assert!(matches!(asc_items[2], Value::Int(i) if i == big));
    assert!(matches!(asc_items[3], Value::Float(f) if f.is_nan()));
    let (desc, _) = run("SortList", &[("list", nums), ("order", Value::str("descending"))]);
    let Value::List(desc_items) = &desc["list"] else { panic!() };
    assert!(matches!(desc_items[0], Value::Int(i) if i == big));
    assert!(matches!(desc_items[3], Value::Float(f) if f.is_nan()));
    // Natural numbers + case sensitivity.
    let files = Value::list(vec![
        Value::str("file10"),
        Value::str("File2"),
        Value::str("file2"),
        Value::str("file1"),
    ]);
    let (o, _) = run(
        "SortList",
        &[("list", files.clone()), ("match_case", Value::Bool(true)), ("natural_numbers", Value::Bool(true))],
    );
    assert_eq!(
        o["list"],
        Value::list(vec![
            Value::str("File2"),
            Value::str("file1"),
            Value::str("file2"),
            Value::str("file10")
        ])
    );
    let (o, _) = run(
        "SortList",
        &[("list", files), ("match_case", Value::Bool(false)), ("natural_numbers", Value::Bool(true))],
    );
    assert_eq!(
        o["list"],
        Value::list(vec![
            Value::str("file1"),
            Value::str("File2"),
            Value::str("file2"),
            Value::str("file10")
        ])
    );
    // Mixed kinds error names both.
    let err = run_err("SortList", &[("list", Value::list(vec![Value::Int(1), Value::str("a")]))]);
    assert!(err.contains("number") && err.contains("text"), "{err}");
    // Bool sorts false before true; mixed bool + int errors naming both.
    let (o, _) = run("SortList", &[("list", Value::list(vec![Value::Bool(true), Value::Bool(false)]))]);
    assert_eq!(o["list"], Value::list(vec![Value::Bool(false), Value::Bool(true)]));
    let err = run_err("SortList", &[("list", Value::list(vec![Value::Bool(true), Value::Int(1)]))]);
    assert!(err.contains("true/false") && err.contains("number"), "{err}");
    // Dicts with Sort by, missing key last in both directions, stable ties.
    let rows = Value::list(vec![
        make_map(&[("id", Value::Int(1)), ("v", Value::Int(2))]),
        make_map(&[("id", Value::Int(2))]),
        make_map(&[("id", Value::Int(3)), ("v", Value::Int(2))]),
        make_map(&[("id", Value::Int(4)), ("v", Value::Int(1))]),
    ]);
    let (o, _) = run("SortList", &[("list", rows.clone()), ("sort_by", Value::str("v"))]);
    let ids = |v: &Value| -> Vec<i64> {
        let Value::List(l) = v else { panic!() };
        l.iter()
            .map(|r| {
                let Value::Map(m) = r else { panic!() };
                match m["id"] {
                    Value::Int(i) => i,
                    _ => panic!(),
                }
            })
            .collect()
    };
    assert_eq!(ids(&o["list"]), vec![4, 1, 3, 2]);
    let (o, _) =
        run("SortList", &[("list", rows), ("sort_by", Value::str("v")), ("order", Value::str("descending"))]);
    assert_eq!(ids(&o["list"]), vec![1, 3, 4, 2]);
}

#[test]
fn filter_list_handles_all_ops_and_rejects_incomparable() {
    let mixed = Value::list(vec![
        Value::Int(1),
        Value::Float(1.0),
        Value::Bool(true),
        Value::Float(f64::NAN),
        Value::str("hello"),
    ]);
    let (o, _) =
        run("FilterList", &[("list", mixed.clone()), ("op", Value::str("equal")), ("value", Value::Int(1))]);
    assert_eq!(o["list"], Value::list(vec![Value::Int(1), Value::Float(1.0)]));
    let Value::List(rej) = &o["rejected"] else { panic!() };
    assert_eq!(rej.len(), 3);
    assert_eq!(rej[0], Value::Bool(true));
    assert!(matches!(rej[1], Value::Float(f) if f.is_nan()));
    assert_eq!(rej[2], Value::str("hello"));
    // Greater rejects NaN and text and records count in status.
    let (o, d) =
        run("FilterList", &[("list", mixed), ("op", Value::str("greater")), ("value", Value::Int(0))]);
    assert_eq!(o["list"], Value::list(vec![Value::Int(1), Value::Float(1.0)]));
    assert!(status(&d).contains("3 could not be compared"), "{:?}", status(&d));
    // Text ops (case-insensitive).
    let words =
        Value::list(vec![Value::str("Alpha"), Value::str("beta"), Value::str("alphabet"), Value::Int(9)]);
    let (o, _) = run(
        "FilterList",
        &[
            ("list", words.clone()),
            ("op", Value::str("contains")),
            ("value", Value::str("PHA")),
            ("match_case", Value::Bool(false)),
        ],
    );
    assert_eq!(o["list"], Value::list(vec![Value::str("Alpha"), Value::str("alphabet")]));
    let (o, _) = run(
        "FilterList",
        &[("list", words.clone()), ("op", Value::str("ends_with")), ("value", Value::str("bet"))],
    );
    assert_eq!(o["list"], Value::list(vec![Value::str("alphabet")]));
    let (o, _) =
        run("FilterList", &[("list", words), ("op", Value::str("starts_with")), ("value", Value::str("b"))]);
    assert_eq!(o["list"], Value::list(vec![Value::str("beta")]));
    // not_empty keeps 0 and false.
    let (o, _) = run(
        "FilterList",
        &[
            (
                "list",
                Value::list(vec![
                    Value::None,
                    Value::str(""),
                    Value::Int(0),
                    Value::Bool(false),
                    Value::list(vec![]),
                ]),
            ),
            ("op", Value::str("not_empty")),
        ],
    );
    assert_eq!(o["list"], Value::list(vec![Value::Int(0), Value::Bool(false)]));
}

#[test]
fn slice_list_takes_what_a_python_slice_takes() {
    let list = |v: &[i64]| Value::list(v.iter().map(|i| Value::Int(*i)).collect());
    let slice = |start: i64, stop: Option<i64>, step: i64| {
        let mut inputs = vec![
            ("list", list(&[0, 1, 2, 3, 4])),
            ("start", Value::Int(start)),
            ("to_end", Value::Bool(stop.is_none())),
            ("step", Value::Int(step)),
        ];
        inputs.extend(stop.map(|s| ("stop", Value::Int(s))));
        run("SliceList", &inputs).0["list"].clone()
    };
    assert_eq!(slice(0, None, 1), list(&[0, 1, 2, 3, 4]));
    assert_eq!(slice(1, Some(3), 1), list(&[1, 2]));
    assert_eq!(slice(-2, None, 1), list(&[3, 4]));
    assert_eq!(slice(0, Some(-1), 2), list(&[0, 2]));
    assert_eq!(slice(-1, None, -1), list(&[4, 3, 2, 1, 0]));
    assert_eq!(slice(3, Some(0), -2), list(&[3, 1]));
    // Beyond the list, nothing left, and numbers at the end of their range.
    assert_eq!(slice(-99, Some(99), 1), list(&[0, 1, 2, 3, 4]));
    assert_eq!(slice(99, None, -4), list(&[4, 0]));
    assert_eq!(slice(4, Some(2), 1), list(&[]));
    assert_eq!(slice(9, None, 1), list(&[]));
    assert_eq!(slice(i64::MIN, Some(i64::MAX), i64::MAX), list(&[0]));
    assert_eq!(slice(i64::MAX, Some(i64::MIN), i64::MIN), list(&[4]));
    assert_eq!(run("SliceList", &[("list", list(&[])), ("step", Value::Int(-1))]).0["list"], list(&[]));

    // The default keeps everything, and says how much; a connected stop counts anyway.
    let (o, d) = run_with("SliceList", &[("list", list(&[7, 8, 9]))], &["list"], false).unwrap();
    assert_eq!((&o["list"], status(&d)), (&list(&[7, 8, 9]), "3 of 3 items"));
    let inputs = [("list", list(&[7, 8, 9])), ("to_end", Value::Bool(true)), ("stop", Value::Int(1))];
    assert_eq!(run_with("SliceList", &inputs, &["list"], false).unwrap().0["list"], list(&[7, 8, 9]));
    assert_eq!(run_with("SliceList", &inputs, &["list", "stop"], false).unwrap().0["list"], list(&[7]));

    let err = run_err("SliceList", &[("list", list(&[1])), ("step", Value::Int(0))]);
    assert_eq!(err, "Step cannot be zero.");
    let err = run_err("SliceList", &[("list", list(&[1])), ("start", Value::Float(0.5))]);
    assert!(err.starts_with("Start must be a whole number"), "{err}");
    let err = run_err("SliceList", &[("list", Value::str("abc"))]);
    assert!(err.starts_with("List must be a list"), "{err}");
}

#[test]
fn reverse_join_unique_make_dict_and_keys() {
    // Reverse.
    let orig = Value::list(vec![Value::Int(1), Value::Int(2), Value::Int(3)]);
    let (o, _) = run("ReverseList", &[("list", orig.clone())]);
    assert_eq!(o["list"], Value::list(vec![Value::Int(3), Value::Int(2), Value::Int(1)]));
    assert_eq!(orig, Value::list(vec![Value::Int(1), Value::Int(2), Value::Int(3)]));
    // JoinLists dynamic shape & skipping unconnected.
    let (o, _) = run(
        "JoinLists",
        &[
            ("count", Value::Int(3)),
            ("list_0", Value::list(vec![Value::Int(1)])),
            ("list_2", Value::list(vec![Value::Int(2), Value::Int(3)])),
        ],
    );
    assert_eq!(o["list"], Value::list(vec![Value::Int(1), Value::Int(2), Value::Int(3)]));
    // UniqueItems: 1 == 1.0, true != 1, -0.0 == 0, 2^53 != 2^53+1, NaN dedups, dicts order-independent.
    let big = 9_007_199_254_740_993_i64;
    let d1 = make_map(&[("a", Value::Int(1)), ("b", Value::Int(2))]);
    let d2 = make_map(&[("b", Value::Float(2.0)), ("a", Value::Int(1))]);
    let (o, _) = run(
        "UniqueItems",
        &[(
            "list",
            Value::list(vec![
                Value::Int(1),
                Value::Float(1.0),
                Value::Bool(true),
                Value::Int(0),
                Value::Float(-0.0),
                Value::Int(big),
                Value::Int(big - 1),
                Value::Float(f64::NAN),
                Value::Float(f64::NAN),
                d1,
                d2,
            ]),
        )],
    );
    assert_eq!(
        o["counts"],
        Value::list(vec![
            Value::Int(2),
            Value::Int(1),
            Value::Int(2),
            Value::Int(1),
            Value::Int(1),
            Value::Int(2),
            Value::Int(2)
        ])
    );
    // MakeDictionary count=0 gives empty dict.
    assert_eq!(run("MakeDictionary", &[("count", Value::Int(0))]).0["dict"], make_map(&[]));
    // Duplicate slot name errors.
    let err = run_err(
        "MakeDictionary",
        &[
            ("count", Value::Int(2)),
            ("key_0", Value::str("x")),
            ("key_1", Value::str("x")),
            ("value_0", Value::Int(1)),
        ],
    );
    assert!(err.contains("Duplicate key"), "{err}");
    // keys + values mode errors on mismatch and duplicates.
    let err = run_err(
        "MakeDictionary",
        &[
            ("keys", Value::list(vec![Value::str("a"), Value::str("a")])),
            ("values", Value::list(vec![Value::Int(1), Value::Int(2)])),
        ],
    );
    assert!(err.contains("Duplicate key"), "{err}");
    let err = run_err(
        "MakeDictionary",
        &[("keys", Value::list(vec![Value::str("a")])), ("values", Value::list(vec![]))],
    );
    assert!(err.contains("same length"), "{err}");
    // DictionaryKeys keeps order.
    let (o, _) = run("DictionaryKeys", &[("dict", make_map(&[("z", Value::Int(1)), ("a", Value::Int(2))]))]);
    assert_eq!(o["keys"], Value::list(vec![Value::str("z"), Value::str("a")]));
    assert_eq!(o["values"], Value::list(vec![Value::Int(1), Value::Int(2)]));
}

#[test]
fn unique_items_is_linear_for_100k_numbers_and_texts() {
    let nums = Value::list((0..100_000_i64).map(|i| Value::Int(i % 10_000)).collect());
    let t0 = Instant::now();
    let (o, _) = run("UniqueItems", &[("list", nums)]);
    let dt_nums = t0.elapsed();
    let Value::List(u) = &o["list"] else { panic!() };
    assert_eq!(u.len(), 10_000);

    let texts = Value::list((0..100_000_usize).map(|i| Value::str(format!("item_{}", i % 10_000))).collect());
    let t1 = Instant::now();
    let (o, _) = run("UniqueItems", &[("list", texts)]);
    let dt_texts = t1.elapsed();
    let Value::List(u) = &o["list"] else { panic!() };
    assert_eq!(u.len(), 10_000);
    assert!(dt_nums.as_secs() < 10 && dt_texts.as_secs() < 10, "too slow: {dt_nums:?}, {dt_texts:?}");
}

#[test]
fn read_json_covers_strict_errors_bom_duplicates_and_deep_nesting() {
    // Key order kept.
    let (o, _) = run("ReadJson", &[("text", Value::str(r#"{"z": 1, "a": {"c": 3, "b": 2}}"#))]);
    let Value::Map(m) = &o["data"] else { panic!() };
    assert_eq!(m.keys().map(String::as_str).collect::<Vec<_>>(), ["z", "a"]);
    // Duplicate key keeps last and warns in status.
    let (o, d) = run("ReadJson", &[("text", Value::str(r#"{"k": 1, "other": 0, "k": 2}"#))]);
    assert_eq!(o["data"], make_map(&[("k", Value::Int(2)), ("other", Value::Int(0))]));
    assert!(status(&d).contains("duplicate key") && status(&d).contains("'k'"), "{:?}", status(&d));
    // BOM file and UTF-8 file.
    let dir = temp_dir("read-json");
    let bom_path = dir.join("café_bom.json");
    let mut raw = vec![0xEF, 0xBB, 0xBF];
    raw.extend_from_slice("{\"city\": \"München\"}".as_bytes());
    std::fs::write(&bom_path, &raw).unwrap();
    let (o, _) = run("ReadJson", &[("filepath", Value::str(bom_path.to_string_lossy()))]);
    assert_eq!(o["data"], make_map(&[("city", Value::str("München"))]));
    // Non-UTF-8 file errors.
    let bad_path = dir.join("bad.json");
    std::fs::write(&bad_path, b"\xff\xfe").unwrap();
    let err = run_err("ReadJson", &[("filepath", Value::str(bad_path.to_string_lossy()))]);
    assert!(err.contains("UTF-8"), "{err}");
    // Both text and filepath errors.
    let err = run_err(
        "ReadJson",
        &[("text", Value::str("{}")), ("filepath", Value::str(bom_path.to_string_lossy()))],
    );
    assert!(err.contains("not both"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
    // Strict errors with line and column.
    let err = run_err("ReadJson", &[("text", Value::str("{\n  \"x\": NaN\n}"))]);
    assert!(err.contains("line 2") && err.contains("column 8") && err.contains("NaN"), "{err}");
    let err = run_err("ReadJson", &[("text", Value::str("{\n  // comment\n  \"a\": 1\n}"))]);
    assert!(err.contains("line 2") && err.contains("comment"), "{err}");
    let err = run_err("ReadJson", &[("text", Value::str(r#"[1, 2,]"#))]);
    assert!(err.contains("trailing comma"), "{err}");
    let err = run_err("ReadJson", &[("text", Value::str("9223372036854775808"))]);
    assert!(err.contains("64-bit integer"), "{err}");
    // Exact i64 extremes succeed.
    assert_eq!(
        run("ReadJson", &[("text", Value::str("9223372036854775807"))]).0["data"],
        Value::Int(i64::MAX)
    );
    assert_eq!(
        run("ReadJson", &[("text", Value::str("-9223372036854775808"))]).0["data"],
        Value::Int(i64::MIN)
    );
    // 100,000 opening brackets must not crash or overflow stack.
    let deep = "[".repeat(100_000);
    let err = run_err("ReadJson", &[("text", Value::str(deep))]);
    assert!(err.contains("nested too deeply"), "{err}");
}

#[test]
fn write_json_formats_arrays_tables_errors_and_saves_only_on_save_now() {
    // Array as nested lists.
    let arr = Value::from(Array::from_vec(vec![1_i64, 2, 3, 4], vec![2, 2]).unwrap());
    let (o, _) = run("WriteJson", &[("data", arr), ("indent", Value::Int(0))]);
    assert_eq!(o["text"], Value::str("[[1,2],[3,4]]"));
    // NaN inside array names path.
    let nan_arr = Value::from(Array::from_vec(vec![1.0_f64, 2.0, f64::NAN, 4.0], vec![2, 2]).unwrap());
    let err = run_err("WriteJson", &[("data", make_map(&[("matrix", nan_arr)]))]);
    assert!(err.contains("matrix[1][0]") && err.contains("not a number"), "{err}");
    // Table via Opaque::as_table.
    let tbl = Value::Opaque(Arc::new(FakeTable {
        columns: vec!["id".into(), "score".into(), "ok".into(), "name".into()],
        dtypes: vec!["Int64".into(), "Float64".into(), "Boolean".into(), "String".into()],
        rows: vec![
            vec!["1".into(), "2.5".into(), "True".into(), "null".into()],
            vec!["null".into(), "null".into(), "False".into(), "null".into()],
        ],
        nulls: vec![vec![false, false, false, false], vec![true, true, false, true]],
    }));
    let (o, _) = run("WriteJson", &[("data", tbl), ("indent", Value::Int(0))]);
    let parsed: serde_json::Value = serde_json::from_str(o["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        parsed,
        json!([
            {"id": 1, "score": 2.5, "ok": true, "name": "null"},
            {"id": null, "score": null, "ok": false, "name": null}
        ])
    );
    // NaN, Infinity, Bytes, and unknown Opaque name exact place.
    let bad = make_map(&[(
        "users",
        Value::list(vec![
            make_map(&[("score", Value::Int(1))]),
            make_map(&[("score", Value::Int(2))]),
            make_map(&[("score", Value::Float(f64::NAN))]),
        ]),
    )]);
    let err = run_err("WriteJson", &[("data", bad)]);
    assert!(err.contains("users[2].score is not a number"), "{err}");
    let err = run_err("WriteJson", &[("data", Value::Float(f64::INFINITY))]);
    assert!(err.contains("infinite"), "{err}");
    let err = run_err("WriteJson", &[("data", Value::Bytes(Arc::from(b"hi".as_slice())))]);
    assert!(err.contains("bytes"), "{err}");
    let err = run_err("WriteJson", &[("data", Value::Opaque(Arc::new(UnknownOpaque)))]);
    assert!(err.contains("Widget"), "{err}");
    // Non-ASCII escaping (off vs on, including emoji surrogate pair).
    let (o, _) = run("WriteJson", &[("data", Value::str("café👋")), ("indent", Value::Int(0))]);
    assert_eq!(o["text"], Value::str("\"café👋\""));
    let (o, _) = run(
        "WriteJson",
        &[("data", Value::str("café👋")), ("indent", Value::Int(0)), ("escape_non_ascii", Value::Bool(true))],
    );
    assert_eq!(o["text"], Value::str("\"caf\\u00e9\\ud83d\\udc4b\""));
    // Writes ONLY on Save now, atomically beside target.
    let dir = temp_dir("write-json");
    let target = dir.join("nested").join("äöü.json");
    let target_s = target.to_string_lossy().into_owned();
    let entry = weave_stdlib::catalog().get("WriteJson").unwrap().clone();
    let mut kernel = (entry.make)();
    let hooks = kernel.hooks().unwrap();
    let inputs: ValueMap = [
        ("data".to_string(), make_map(&[("hello", Value::str("world"))])),
        ("filepath".to_string(), Value::str(&target_s)),
        ("indent".to_string(), Value::Int(0)),
    ]
    .into_iter()
    .collect();
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), vec!["text".into(), "saved_path".into()]);
    let KernelOutput::Map(o) = kernel.compute(&inputs, &mut ctx).unwrap() else { panic!() };
    assert_eq!(o["text"], Value::str(r#"{"hello":"world"}"#));
    assert_eq!(o["saved_path"], Value::None);
    assert!(!target.exists());
    // Press Save now.
    let mut ui = Ui::new(ValueMap::new(), ValueMap::new());
    hooks.on_action("btn_save", &mut ui).unwrap();
    assert!(ui.effects().iter().any(|e| matches!(e, UiEffect::Execute)));
    let mut ctx2 = Context::new(Arc::new(AtomicBool::new(false)), vec!["text".into(), "saved_path".into()]);
    let KernelOutput::Map(o) = kernel.compute(&inputs, &mut ctx2).unwrap() else { panic!() };
    assert_eq!(o["saved_path"], Value::str(&target_s));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), r#"{"hello":"world"}"#);
    // No leftover temp file.
    let entries: Vec<_> =
        std::fs::read_dir(target.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(entries.len(), 1, "leftover temp file: {entries:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn all_collection_nodes_stop_when_cancelled() {
    let list = Value::list(vec![Value::Int(1), Value::Int(2)]);
    let dict = make_map(&[("a", Value::Int(1))]);
    let cases: &[(&str, &[(&str, Value)])] = &[
        ("GetItem", &[("data", list.clone()), ("key", Value::Int(0))]),
        ("SetItem", &[("data", list.clone()), ("key", Value::Int(0)), ("value", Value::Int(9))]),
        ("ItemCount", &[("data", list.clone())]),
        ("SortList", &[("list", list.clone())]),
        ("FilterList", &[("list", list.clone()), ("value", Value::Int(1))]),
        ("ReverseList", &[("list", list.clone())]),
        ("SliceList", &[("list", list.clone())]),
        ("JoinLists", &[("list_0", list.clone()), ("list_1", list.clone())]),
        ("UniqueItems", &[("list", list.clone())]),
        (
            "MakeDictionary",
            &[("keys", Value::list(vec![Value::str("a")])), ("values", Value::list(vec![Value::Int(1)]))],
        ),
        ("DictionaryKeys", &[("dict", dict.clone())]),
        ("ReadJson", &[("text", Value::str("[1, 2]"))]),
        ("WriteJson", &[("data", dict)]),
    ];
    for &(kind, inputs) in cases {
        let wired: Vec<&str> = inputs.iter().map(|(k, _)| *k).collect();
        let err = run_with(kind, inputs, &wired, true).unwrap_err();
        assert!(err.cancelled, "{kind} did not return cancelled error: {err:?}");
    }
}

#[test]
fn review_fixes_cover_all_twelve_points() {
    // 1. Read JSON non-ASCII performance: 2M-char Japanese string + 100k short Japanese strings.
    let big_jp = format!("\"{}\"", "日".repeat(2_000_000));
    let t0 = Instant::now();
    let (o, _) = run("ReadJson", &[("text", Value::str(big_jp))]);
    assert_eq!(o["data"].as_str().unwrap().chars().count(), 2_000_000);
    assert!(t0.elapsed().as_secs() < 10, "2M Japanese string too slow: {:?}", t0.elapsed());

    let many_jp = format!("[{}]", vec!["\"日本語\""; 100_000].join(","));
    let t1 = Instant::now();
    let (o, _) = run("ReadJson", &[("text", Value::str(many_jp))]);
    let Value::List(jp_list) = &o["data"] else { panic!() };
    assert_eq!(jp_list.len(), 100_000);
    assert!(t1.elapsed().as_secs() < 10, "100k Japanese strings too slow: {:?}", t1.elapsed());

    // 2. Error texts show whole UTF-8 characters.
    let err = run_err("ReadJson", &[("text", Value::str("[1 日]"))]);
    assert!(err.contains("found '日'"), "{err}");

    // 3. Error texts shorten huge inputs.
    let huge_int = "9".repeat(100_000);
    let err = run_err("ReadJson", &[("text", Value::str(huge_int))]);
    assert!(
        err.chars().count() < 200 && err.contains('…'),
        "error too long ({}): {}",
        err.len(),
        &err[..100.min(err.len())]
    );

    let huge_key = "k".repeat(1_000);
    let err =
        run_err("GetItem", &[("data", make_map(&[("a", Value::Int(1))])), ("key", Value::str(&huge_key))]);
    assert!(err.chars().count() < 200 && err.contains('…'), "{err}");

    let huge_path = "a.".repeat(500) + "b";
    let err =
        run_err("GetItem", &[("data", make_map(&[("a", Value::Int(1))])), ("path", Value::str(&huge_path))]);
    assert!(err.chars().count() < 200 && err.contains('…'), "{err}");

    let err = run_err(
        "MakeDictionary",
        &[
            ("count", Value::Int(2)),
            ("key_0", Value::str(&huge_key)),
            ("key_1", Value::str(&huge_key)),
            ("value_0", Value::Int(1)),
        ],
    );
    assert!(err.chars().count() < 200 && err.contains('…'), "{err}");

    // 4. SortList puts empty values last in both directions and counts them.
    let (o, d) = run("SortList", &[("list", Value::list(vec![Value::Int(3), Value::None, Value::Int(1)]))]);
    assert_eq!(o["list"], Value::list(vec![Value::Int(1), Value::Int(3), Value::None]));
    assert!(status(&d).contains("1 empty last"), "{:?}", status(&d));
    let (o, d) = run(
        "SortList",
        &[
            ("list", Value::list(vec![Value::Int(3), Value::None, Value::Int(1)])),
            ("order", Value::str("descending")),
        ],
    );
    assert_eq!(o["list"], Value::list(vec![Value::Int(3), Value::Int(1), Value::None]));
    assert!(status(&d).contains("1 empty last"), "{:?}", status(&d));

    // Sort by with null value AND missing key both go last.
    let rows = Value::list(vec![
        make_map(&[("id", Value::Int(1)), ("a", Value::Int(2))]),
        make_map(&[("id", Value::Int(2)), ("a", Value::None)]),
        make_map(&[("id", Value::Int(3))]),
        make_map(&[("id", Value::Int(4)), ("a", Value::Int(1))]),
    ]);
    let (o, d) = run("SortList", &[("list", rows), ("sort_by", Value::str("a"))]);
    let ids: Vec<i64> = match &o["list"] {
        Value::List(l) => l
            .iter()
            .map(|r| match r {
                Value::Map(m) => match m["id"] {
                    Value::Int(i) => i,
                    _ => panic!(),
                },
                _ => panic!(),
            })
            .collect(),
        _ => panic!(),
    };
    assert_eq!(ids, vec![4, 1, 2, 3]);
    assert!(
        status(&d).contains("1 empty last") && status(&d).contains("1 missing 'a' last"),
        "{:?}",
        status(&d)
    );

    // 5. SortList bools with empty values.
    let (o, _) = run(
        "SortList",
        &[
            (
                "list",
                Value::list(vec![Value::Bool(true), Value::None, Value::Bool(false), Value::Bool(true)]),
            ),
            ("order", Value::str("descending")),
        ],
    );
    assert_eq!(
        o["list"],
        Value::list(vec![Value::Bool(true), Value::Bool(true), Value::Bool(false), Value::None])
    );

    // 6. GetItem with default on empty intermediate path vs error naming empty part.
    let with_null_user = make_map(&[("user", Value::None)]);
    assert_eq!(
        run(
            "GetItem",
            &[
                ("data", with_null_user.clone()),
                ("path", Value::str("user.name")),
                ("default", Value::str("anon"))
            ],
        )
        .0["value"],
        Value::str("anon")
    );
    let err = run_err("GetItem", &[("data", with_null_user), ("path", Value::str("user.name"))]);
    assert!(err.contains("'user' is empty"), "{err}");

    // 7. ItemCount counts grapheme clusters (accented letter + family emoji = 2).
    let text = "e\u{0301}👨‍👩‍👧‍👦";
    assert_eq!(run("ItemCount", &[("data", Value::str(text))]).0["length"], Value::Int(2));

    // 8. Wired None on key / value waits instead of erroring.
    let (o, d) = run_with(
        "GetItem",
        &[("data", Value::list(vec![Value::Int(1)])), ("key", Value::None)],
        &["data", "key"],
        false,
    )
    .unwrap();
    assert_eq!(o["value"], Value::None);
    assert_eq!(status(&d), "Waiting for key");

    let (o, d) = run_with(
        "SetItem",
        &[("data", Value::list(vec![Value::Int(1)])), ("key", Value::None), ("value", Value::Int(2))],
        &["data", "key", "value"],
        false,
    )
    .unwrap();
    assert_eq!(o["data"], Value::None);
    assert_eq!(status(&d), "Waiting for key");

    let (o, d) = run_with(
        "FilterList",
        &[("list", Value::list(vec![Value::Int(1)])), ("value", Value::None)],
        &["list", "value"],
        false,
    )
    .unwrap();
    assert_eq!(o["list"], Value::None);
    assert_eq!(o["rejected"], Value::None);
    assert_eq!(status(&d), "Waiting for value");

    // 9. MakeDictionary waiting when nothing connected, partial status, empty key error.
    let (o, d) = run_with("MakeDictionary", &[("count", Value::Int(2))], &[], false).unwrap();
    assert_eq!(o["dict"], Value::None);
    assert_eq!(status(&d), "Waiting for values");

    let (o, d) = run(
        "MakeDictionary",
        &[
            ("count", Value::Int(2)),
            ("key_0", Value::str("a")),
            ("key_1", Value::str("b")),
            ("value_0", Value::Int(1)),
        ],
    );
    assert_eq!(o["dict"], make_map(&[("a", Value::Int(1)), ("b", Value::None)]));
    assert!(status(&d).contains("1 with no value"), "{:?}", status(&d));

    let err = run_err(
        "MakeDictionary",
        &[
            ("count", Value::Int(2)),
            ("key_0", Value::str("a")),
            ("key_1", Value::str("")),
            ("value_0", Value::Int(1)),
        ],
    );
    assert!(err.contains("Key 1") && err.contains("empty"), "{err}");

    // 10. Strict bool_setting rejects arbitrary values.
    let err = run_err(
        "SortList",
        &[("list", Value::list(vec![Value::Int(2), Value::Int(1)])), ("match_case", Value::str("maybe"))],
    );
    assert!(err.contains("Match case") && err.contains("true or false"), "{err}");
    let err = run_err("WriteJson", &[("data", Value::Int(1)), ("sort_keys", Value::Int(1))]);
    assert!(err.contains("Sort keys") && err.contains("true or false"), "{err}");

    // 1b. ReadJson cancels inside a long string and long whitespace run.
    let long_str = format!("\"{}\"", "日".repeat(20_000));
    assert!(run_with("ReadJson", &[("text", Value::str(long_str))], &["text"], true).unwrap_err().cancelled);
    let long_ws = format!("{}1", " ".repeat(20_000));
    assert!(run_with("ReadJson", &[("text", Value::str(long_ws))], &["text"], true).unwrap_err().cancelled);
}

/// One-million-entry benchmark/stress test. Run explicitly with:
/// `cargo test -p weave-stdlib --test collections --release -- --ignored --nocapture`
#[test]
#[ignore]
fn million_entry_timings() {
    const N: usize = 1_000_000;
    let nums = Value::list((0..N as i64).rev().collect::<Vec<_>>().into_iter().map(Value::Int).collect());
    let half_a = Value::list((0..N / 2).map(|i| Value::Int(i as i64)).collect());
    let half_b = Value::list((N / 2..N).map(|i| Value::Int(i as i64)).collect());
    let keys = Value::list((0..N).map(|i| Value::str(format!("k{i}"))).collect());
    let vals = Value::list((0..N).map(|i| Value::Int(i as i64)).collect());

    let t = Instant::now();
    let _ = run("ItemCount", &[("data", nums.clone())]);
    println!("ItemCount (1M list): {:?}", t.elapsed());

    let t = Instant::now();
    let _ = run("GetItem", &[("data", nums.clone()), ("key", Value::Int(N as i64 - 1))]);
    println!("GetItem (1M list): {:?}", t.elapsed());

    let t = Instant::now();
    let _ = run("SetItem", &[("data", nums.clone()), ("key", Value::Int(0)), ("value", Value::Int(0))]);
    println!("SetItem (1M list copy): {:?}", t.elapsed());

    let t = Instant::now();
    let _ = run("ReverseList", &[("list", nums.clone())]);
    println!("ReverseList (1M list): {:?}", t.elapsed());

    let t = Instant::now();
    let _ = run("JoinLists", &[("count", Value::Int(2)), ("list_0", half_a), ("list_1", half_b)]);
    println!("JoinLists (2x500k): {:?}", t.elapsed());

    let t = Instant::now();
    let _ = run("SortList", &[("list", nums.clone())]);
    println!("SortList (1M ints reversed): {:?}", t.elapsed());

    let t = Instant::now();
    let _ = run(
        "FilterList",
        &[("list", nums.clone()), ("op", Value::str("greater")), ("value", Value::Int(500_000))],
    );
    println!("FilterList (1M ints): {:?}", t.elapsed());

    let t = Instant::now();
    let _ = run("UniqueItems", &[("list", nums)]);
    println!("UniqueItems (1M ints): {:?}", t.elapsed());

    let t = Instant::now();
    let (dict_out, _) = run("MakeDictionary", &[("keys", keys), ("values", vals)]);
    let dict = dict_out["dict"].clone();
    println!("MakeDictionary (1M entries): {:?}", t.elapsed());

    let t = Instant::now();
    let _ = run("DictionaryKeys", &[("dict", dict.clone())]);
    println!("DictionaryKeys (1M entries): {:?}", t.elapsed());

    let t = Instant::now();
    let (json_out, _) = run("WriteJson", &[("data", dict), ("indent", Value::Int(0))]);
    let json_text = json_out["text"].clone();
    println!("WriteJson (1M entries compact): {:?}", t.elapsed());

    let t = Instant::now();
    let _ = run("ReadJson", &[("text", json_text)]);
    println!("ReadJson (1M entries compact): {:?}", t.elapsed());
}

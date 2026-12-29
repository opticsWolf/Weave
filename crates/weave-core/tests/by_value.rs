// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Runtime-checked `Generic -> target` wires (`Conversion::ByValue`),
//! native conversions into `Bool`, and graph save/load round-tripping.

use std::any::Any;
use std::sync::Arc;

use serde_json::json;
use weave_core::array::Array;
use weave_core::document::Document;
use weave_core::document::persist::to_text;
use weave_core::engine::Engine;
use weave_core::kernels::Catalog;
use weave_core::node::{Context, FnKernel, KernelOutput, NodeSpec, NodeState, Role};
use weave_core::types::{self, BOOL, Cast, Conversion, DUMMY, EXEC, GENERIC, TypeMeta, TypeRegistry};
use weave_core::value::{Opaque, TableSource, Value, ValueMap};

#[derive(Debug)]
struct FakeTable;
impl TableSource for FakeTable {
    fn rows(&self) -> usize {
        1
    }
    fn columns(&self) -> Vec<String> {
        vec!["c".into()]
    }
    fn dtypes(&self) -> Vec<String> {
        vec!["Int64".into()]
    }
    fn cell_text(&self, _row: usize, _col: usize) -> String {
        "1".into()
    }
    fn is_null(&self, _row: usize, _col: usize) -> bool {
        false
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
struct PluginHandle;
impl Opaque for PluginHandle {
    fn type_name(&self) -> String {
        "my_handle".into()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Debug)]
struct UnknownOpaque;
impl Opaque for UnknownOpaque {
    fn type_name(&self) -> String {
        "totally_unknown".into()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn emit(eng: &mut Engine, out_ty: &str, value: Value) -> weave_core::engine::NodeId {
    let spec = NodeSpec::new("Emit").output("out", out_ty);
    eng.add_node(
        &spec,
        Box::new(FnKernel(move |_: &ValueMap, _: &mut Context| {
            Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), value.clone())])))
        })),
    )
}

fn sink(eng: &mut Engine, in_ty: &str, port: &str) -> weave_core::engine::NodeId {
    let p = port.to_string();
    let spec = NodeSpec::new("Sink").input(port, in_ty).output("got", "any");
    eng.add_node(
        &spec,
        Box::new(FnKernel(move |i: &ValueMap, _: &mut Context| {
            Ok(KernelOutput::Map(ValueMap::from([("got".to_string(), i[&p].clone())])))
        })),
    )
}

#[test]
fn generic_output_connects_to_everything_except_exec_and_dummy() {
    let mut r = TypeRegistry::builtin();
    let custom = r.register_declared("my_handle", None, TypeMeta::default()).unwrap();
    for id in r.ids() {
        let conv = r.conversion(GENERIC, id);
        if id == GENERIC {
            assert!(matches!(conv, Some(Conversion::Keep)));
        } else if id == EXEC || id == DUMMY {
            assert!(conv.is_none(), "Generic must not connect to {}", r.name(id));
        } else {
            assert!(matches!(conv, Some(Conversion::ByValue)), "Generic -> {}", r.name(id));
        }
    }
    assert!(r.can_connect(GENERIC, custom));
    // Typed wires remain strict.
    assert!(!r.can_connect(r.resolve("float"), r.resolve("int")));
    assert!(!r.can_connect(r.resolve("list"), r.resolve("bool")));
    assert!(!r.can_connect(r.resolve("dict"), r.resolve("bool")));
    assert!(matches!(
        r.conversion(r.resolve("int"), r.resolve("float")),
        Some(Conversion::Cast(Cast::Native(_)))
    ));
}

#[test]
fn by_value_matches_typed_wire_across_all_value_kinds_and_targets() {
    let values: Vec<(&str, Value)> = vec![
        ("None", Value::None),
        ("Bool", Value::Bool(true)),
        ("Int", Value::Int(3)),
        ("Float", Value::Float(2.5)),
        ("String", Value::str("true")),
        ("List", Value::list(vec![Value::Int(1)])),
        ("Dict", Value::map([("k".to_string(), Value::Int(1))].into_iter().collect())),
        ("Bytes", Value::Bytes(Arc::from([1_u8, 2]))),
        ("NdArray", Value::from(Array::from_vec(vec![1_i64, 2], vec![2]).unwrap())),
        ("DataFrame", Value::Opaque(Arc::new(FakeTable))),
        ("my_handle", Value::Opaque(Arc::new(PluginHandle))),
        ("totally_unknown", Value::Opaque(Arc::new(UnknownOpaque))),
    ];
    let targets = [
        "Generic",
        "Number",
        "Float",
        "Int",
        "Bool",
        "String",
        "List",
        "Dict",
        "Bytes",
        "NdArray",
        "DataFrame",
        "FilePath",
        "my_handle",
    ];

    for (val_ty, val) in &values {
        for target in targets {
            let mut gen_eng = Engine::new();
            gen_eng.types.register_declared("my_handle", None, TypeMeta::default()).unwrap();
            let g_src = emit(&mut gen_eng, "Generic", val.clone());
            let g_dst = sink(&mut gen_eng, target, "condition");
            gen_eng.connect(g_src, "out", g_dst, "condition", true).unwrap();
            let g_res = gen_eng.request(g_dst, "got").unwrap();
            let g_err = gen_eng.node(g_dst).unwrap().last_error().map(|e| (e.message.clone(), e.upstream));

            // Source node must never be blamed for a receiver's runtime type mismatch.
            assert_eq!(gen_eng.node(g_src).unwrap().state(), NodeState::Normal);

            if val.is_none() {
                assert!(g_err.is_none(), "None -> {target}: {g_err:?}");
                assert_eq!(g_res, Value::None);
                continue;
            }
            if *val_ty == "totally_unknown" {
                if target == "Generic" || target == "my_handle" {
                    assert!(g_err.is_none(), "unknown opaque -> {target}: {g_err:?}");
                } else {
                    assert!(g_err.is_some(), "unknown opaque -> {target} must fail");
                    assert!(!g_err.unwrap().1, "normal node error");
                }
                continue;
            }

            let mut typ_eng = Engine::new();
            typ_eng.types.register_declared("my_handle", None, TypeMeta::default()).unwrap();
            let src_id = typ_eng.types.resolve(val_ty);
            let dst_id = typ_eng.types.resolve(target);
            if typ_eng.types.can_connect(src_id, dst_id) {
                let t_src = emit(&mut typ_eng, val_ty, val.clone());
                let t_dst = sink(&mut typ_eng, target, "condition");
                typ_eng.connect(t_src, "out", t_dst, "condition", true).unwrap();
                let t_res = typ_eng.request(t_dst, "got").unwrap();
                let t_err =
                    typ_eng.node(t_dst).unwrap().last_error().map(|e| (e.message.clone(), e.upstream));
                assert_eq!(g_err, t_err, "{val_ty} -> {target} error mismatch");
                if g_err.is_none() {
                    if let (Value::Opaque(a), Value::Opaque(b)) = (&g_res, &t_res) {
                        assert_eq!(a.type_name(), b.type_name(), "{val_ty} -> {target}");
                    } else {
                        assert_eq!(g_res, t_res, "{val_ty} -> {target} value mismatch");
                    }
                }
            } else if types::is_custom_type(dst_id) && !matches!(val, Value::Opaque(_)) {
                // Plain values pass unchanged into custom stdlib/plugin types
                // so the receiving node judges them.
                assert!(g_err.is_none(), "{val_ty} -> {target}: {g_err:?}");
                assert_eq!(&g_res, val, "{val_ty} -> {target} must pass unchanged");
            } else {
                let (msg, upstream) = g_err.unwrap_or_else(|| panic!("{val_ty} -> {target} should fail"));
                assert!(!upstream, "{val_ty} -> {target}: must be normal error, got {msg}");
                assert!(msg.starts_with("Condition needs "), "{val_ty} -> {target}: {msg}");
                if dst_id == BOOL && (*val_ty == "List" || *val_ty == "Dict") {
                    assert!(msg.contains("Is Empty"), "{val_ty} -> Bool: {msg}");
                }
            }
        }
    }
}

#[test]
fn bool_native_conversions_cover_every_case() {
    let run_bool = |v: Value| -> Result<Value, String> {
        let mut eng = Engine::new();
        let src = emit(&mut eng, "Generic", v);
        let dst = sink(&mut eng, "Bool", "condition");
        eng.connect(src, "out", dst, "condition", true).unwrap();
        let out = eng.request(dst, "got").unwrap();
        match eng.node(dst).unwrap().last_error() {
            Some(e) => Err(e.message.clone()),
            None => Ok(out),
        }
    };

    assert_eq!(run_bool(Value::Bool(true)), Ok(Value::Bool(true)));
    assert_eq!(run_bool(Value::Bool(false)), Ok(Value::Bool(false)));
    assert_eq!(run_bool(Value::Int(0)), Ok(Value::Bool(false)));
    assert_eq!(run_bool(Value::Int(1)), Ok(Value::Bool(true)));
    assert_eq!(run_bool(Value::Int(-7)), Ok(Value::Bool(true)));
    assert_eq!(run_bool(Value::Float(0.0)), Ok(Value::Bool(false)));
    assert_eq!(run_bool(Value::Float(-0.0)), Ok(Value::Bool(false)));
    assert_eq!(run_bool(Value::Float(0.25)), Ok(Value::Bool(true)));
    assert_eq!(run_bool(Value::Float(f64::INFINITY)), Ok(Value::Bool(true)));
    assert!(run_bool(Value::Float(f64::NAN)).unwrap_err().contains("NaN"));

    assert_eq!(run_bool(Value::str("true")), Ok(Value::Bool(true)));
    assert_eq!(run_bool(Value::str("  TrUe \n")), Ok(Value::Bool(true)));
    assert_eq!(run_bool(Value::str("false")), Ok(Value::Bool(false)));
    assert_eq!(run_bool(Value::str("\tFALSE\r\n")), Ok(Value::Bool(false)));

    let bad = run_bool(Value::str("maybe")).unwrap_err();
    assert!(bad.contains("\"maybe\""), "{bad}");
    let long = "x".repeat(80);
    let long_err = run_bool(Value::str(&long)).unwrap_err();
    assert!(long_err.contains(&format!("\"{}...\"", "x".repeat(40))), "{long_err}");

    let list_err = run_bool(Value::list(vec![])).unwrap_err();
    assert_eq!(list_err, "Condition needs true or false, got a list. Use Is Empty to check if it is empty.");
    let dict_err = run_bool(Value::map(Default::default())).unwrap_err();
    assert_eq!(
        dict_err,
        "Condition needs true or false, got a dictionary. Use Is Empty to check if it is empty."
    );
    let arr_err = run_bool(Value::from(Array::from_vec(vec![true], vec![1]).unwrap())).unwrap_err();
    assert_eq!(arr_err, "Condition needs true or false, got an array. Use Array Logic to test each element.");
    let tbl_err = run_bool(Value::Opaque(Arc::new(FakeTable))).unwrap_err();
    assert_eq!(tbl_err, "Condition needs true or false, got a table.");
}

#[test]
fn saved_graph_with_generic_to_typed_wire_round_trips() {
    let mut eng = Engine::new();
    let mut doc = Document::new(Arc::new(Catalog::builtin()));
    let c = doc.add_node(&mut eng, "Constant", (0.0, 0.0), 0).unwrap();
    let m = doc.add_node(&mut eng, "ScalarMath", (250.0, 0.0), 0).unwrap();
    doc.set_param(&mut eng, &c, "value", Value::Int(7), weave_core::history::Coalesce::Window, 0).unwrap();
    doc.set_param(&mut eng, &m, "B", Value::Float(3.0), weave_core::history::Coalesce::Window, 0).unwrap();
    doc.connect(&mut eng, &c, "out", &m, "A", 0).unwrap();
    let cid = doc.resolve(&eng, &c).unwrap();
    let mid = doc.resolve(&eng, &m).unwrap();
    assert_eq!(eng.request(mid, "result").unwrap(), Value::Int(10));
    assert_eq!(eng.node(cid).unwrap().state(), NodeState::Normal);

    let saved = doc.save(&eng, json!({})).unwrap();
    let first = to_text(&saved);

    let mut eng2 = Engine::new();
    let mut doc2 = Document::new(Arc::new(Catalog::builtin()));
    let loaded = doc2.load(&mut eng2, &saved).unwrap();
    assert!(loaded.dropped_wires.is_empty(), "{:?}", loaded.dropped_wires);
    let mid2 = doc2.resolve(&eng2, &m).unwrap();
    assert_eq!(eng2.request(mid2, "result").unwrap(), Value::Int(10));
    let second = to_text(&doc2.save(&eng2, loaded.sections).unwrap());
    assert_eq!(second, first);

    // Silence unused import warning if Role is kept for clarity.
    let _ = Role::Internal;
}

#[test]
fn list_to_array_cast_preserves_int_bool_and_rejects_bad_lists() {
    let run_arr = |v: Value| -> Result<Value, String> {
        let mut eng = Engine::new();
        let src = emit(&mut eng, "Generic", v);
        let dst = sink(&mut eng, "NdArray", "array");
        eng.connect(src, "out", dst, "array", true).unwrap();
        let out = eng.request(dst, "got").unwrap();
        match eng.node(dst).unwrap().last_error() {
            Some(e) => Err(e.message.clone()),
            None => Ok(out),
        }
    };

    let big = 9_007_199_254_740_993_i64;
    let Value::Array(ints) = run_arr(Value::list(vec![Value::Int(big), Value::Int(2)])).unwrap() else {
        panic!("expected int array");
    };
    assert_eq!(ints.as_slice::<i64>().unwrap(), &[big, 2]);

    let Value::Array(grid) = run_arr(Value::list(vec![
        Value::list(vec![Value::Int(1), Value::Float(2.5)]),
        Value::list(vec![Value::Int(3), Value::Int(4)]),
    ]))
    .unwrap() else {
        panic!("expected float array");
    };
    assert_eq!(grid.shape(), &[2, 2]);
    assert_eq!(grid.to_f64(), vec![1.0, 2.5, 3.0, 4.0]);

    let Value::Array(bools) = run_arr(Value::list(vec![Value::Bool(true), Value::Bool(false)])).unwrap()
    else {
        panic!("expected bool array");
    };
    assert_eq!(bools.as_slice::<bool>().unwrap(), &[true, false]);

    assert!(
        run_arr(Value::list(vec![Value::list(vec![Value::Int(1)]), Value::list(vec![])]))
            .unwrap_err()
            .contains("ragged")
    );
    assert!(run_arr(Value::list(vec![Value::Int(1), Value::str("x")])).unwrap_err().contains("text"));

    // Missing values next to numbers become NaN in a Float array.
    let Value::Array(with_gap) =
        run_arr(Value::list(vec![Value::Int(1), Value::None, Value::Int(3)])).unwrap()
    else {
        panic!("expected float array for list with missing value");
    };
    assert_eq!(with_gap.dtype(), weave_core::array::DType::F64);
    let vals = with_gap.as_slice::<f64>().unwrap();
    assert_eq!(vals.len(), 3);
    assert_eq!(vals[0], 1.0);
    assert!(vals[1].is_nan());
    assert_eq!(vals[2], 3.0);

    // 2-D list with a leading missing value promotes to Float with NaN.
    let Value::Array(grid_gap) = run_arr(Value::list(vec![
        Value::list(vec![Value::None, Value::Int(2)]),
        Value::list(vec![Value::Int(3), Value::Float(4.5)]),
    ]))
    .unwrap() else {
        panic!("expected float array for 2-D list with missing value");
    };
    assert_eq!(grid_gap.dtype(), weave_core::array::DType::F64);
    let gvals = grid_gap.as_slice::<f64>().unwrap();
    assert!(gvals[0].is_nan());
    assert_eq!(&gvals[1..], &[2.0, 3.0, 4.5]);

    // Only missing values, or missing beside booleans only, stays an error.
    let only_none = run_arr(Value::list(vec![Value::None, Value::None])).unwrap_err();
    assert!(only_none.contains("only missing values"), "unexpected error: {only_none}");
    let bool_none =
        run_arr(Value::list(vec![Value::Bool(true), Value::None, Value::Bool(false)])).unwrap_err();
    assert!(bool_none.contains("missing values beside true/false only"), "unexpected error: {bool_none}");
}

#[test]
fn every_connectable_builtin_pair_works_without_host() {
    let sample = |name: &str| -> Value {
        match name {
            "Bool" => Value::Bool(true),
            "Int" | "Number" => Value::Int(5),
            "Float" => Value::Float(2.5),
            "String" | "FilePath" | "DirPath" | "PathBase" => Value::str("true"),
            "List" | "dirpath_list" => Value::list(vec![Value::str("/tmp")]),
            "Dict" | "JSON" => Value::map([("k".to_string(), Value::Int(1))].into_iter().collect()),
            "Bytes" => Value::Bytes(Arc::from(&b"hello"[..])),
            "NdArray" => Value::from(Array::from_vec(vec![1_i64, 2], vec![2]).unwrap()),
            "DataFrame" => Value::Opaque(Arc::new(FakeTable)),
            "Tuple" | "Set" | "Collection" => Value::list(vec![Value::Int(1)]),
            _ => Value::None,
        }
    };
    let r = TypeRegistry::builtin();
    for src in r.ids() {
        for dst in r.ids() {
            let Some(conv) = r.conversion(src, dst) else { continue };
            assert!(
                !matches!(conv, Conversion::Cast(Cast::Host)),
                "{} -> {} still uses Cast::Host",
                r.name(src),
                r.name(dst)
            );
            let mut eng = Engine::new();
            let s = emit(&mut eng, r.name(src), sample(r.name(src)));
            let d = sink(&mut eng, r.name(dst), "value");
            eng.connect(s, "out", d, "value", true).unwrap();
            let _ = eng.request(d, "got").unwrap();
            if let Some(err) = eng.node(d).unwrap().last_error() {
                assert!(
                    !err.message.contains("no host")
                        && !err.message.contains("host function")
                        && !err.message.contains("no converter is available"),
                    "{} -> {}: {}",
                    r.name(src),
                    r.name(dst),
                    err.message
                );
            }
        }
    }
}

#[test]
fn native_g2_conversions_and_custom_by_value() {
    let run_pair = |src_ty: &str, dst_ty: &str, v: Value| -> Result<Value, String> {
        let mut eng = Engine::new();
        eng.types.register(1214, "file_permissions", -1);
        let src = emit(&mut eng, src_ty, v);
        let dst = sink(&mut eng, dst_ty, "value");
        eng.connect(src, "out", dst, "value", true).unwrap();
        let out = eng.request(dst, "got").unwrap();
        match eng.node(dst).unwrap().last_error() {
            Some(e) => Err(e.message.clone()),
            None => Ok(out),
        }
    };

    // Text and paths.
    assert_eq!(run_pair("String", "FilePath", Value::str("a/b.csv")), Ok(Value::str("a/b.csv")));
    assert_eq!(run_pair("Generic", "FilePath", Value::str("a/b.csv")), Ok(Value::str("a/b.csv")));
    assert_eq!(run_pair("String", "DirPath", Value::str("a/b")), Ok(Value::str("a/b")));
    assert_eq!(run_pair("String", "PathBase", Value::str("a/b")), Ok(Value::str("a/b")));
    assert_eq!(run_pair("String", "dirpath_list", Value::str("")), Ok(Value::list(vec![])));
    assert_eq!(
        run_pair("String", "dirpath_list", Value::str("/tmp")),
        Ok(Value::list(vec![Value::str("/tmp")]))
    );
    assert_eq!(
        run_pair("Generic", "dirpath_list", Value::list(vec![Value::str("/a"), Value::str("/b")])),
        Ok(Value::list(vec![Value::str("/a"), Value::str("/b")]))
    );
    assert!(run_pair("List", "dirpath_list", Value::list(vec![Value::Int(1)])).is_err());
    assert_eq!(
        run_pair("dirpath_list", "String", Value::list(vec![Value::str("/a"), Value::str("/b")])),
        Ok(Value::str("/a\n/b"))
    );

    // JSON <-> Dict / List / String / scalars.
    let map = Value::map([("k".to_string(), Value::Int(1))].into_iter().collect());
    assert_eq!(run_pair("Dict", "JSON", map.clone()), Ok(map.clone()));
    assert_eq!(run_pair("JSON", "Dict", map.clone()), Ok(map.clone()));
    assert_eq!(run_pair("JSON", "String", map.clone()), Ok(Value::str("{\"k\":1}")));
    assert!(run_pair("JSON", "List", map).is_err());
    let list = Value::list(vec![Value::Int(1), Value::Bool(false)]);
    assert_eq!(run_pair("List", "JSON", list.clone()), Ok(list.clone()));
    assert_eq!(run_pair("JSON", "List", list.clone()), Ok(list));
    assert!(run_pair("Float", "JSON", Value::Float(f64::NAN)).is_err());
    assert_eq!(run_pair("Generic", "JSON", Value::Int(42)), Ok(Value::Int(42)));

    // Bytes -> String / List.
    assert_eq!(run_pair("Bytes", "String", Value::Bytes(Arc::from(&b"hi"[..]))), Ok(Value::str("hi")));
    assert!(run_pair("Bytes", "String", Value::Bytes(Arc::from(&[0xff_u8][..]))).is_err());
    assert_eq!(
        run_pair("Bytes", "List", Value::Bytes(Arc::from(&[0_u8, 255][..]))),
        Ok(Value::list(vec![Value::Int(0), Value::Int(255)]))
    );

    // Array -> List (nested, exact ints, bools stay bools, 0-D, u64 overflow).
    let big = 9_007_199_254_740_993_i64;
    let iarr = Value::from(Array::from_vec(vec![big, 2, 3, 4], vec![2, 2]).unwrap());
    assert_eq!(
        run_pair("NdArray", "List", iarr),
        Ok(Value::list(vec![
            Value::list(vec![Value::Int(big), Value::Int(2)]),
            Value::list(vec![Value::Int(3), Value::Int(4)]),
        ]))
    );
    let barr = Value::from(Array::from_vec(vec![true, false], vec![2]).unwrap());
    assert_eq!(
        run_pair("NdArray", "List", barr),
        Ok(Value::list(vec![Value::Bool(true), Value::Bool(false)]))
    );
    let scalar = Value::from(Array::from_vec(vec![7_i64], vec![]).unwrap());
    assert_eq!(run_pair("NdArray", "List", scalar), Ok(Value::list(vec![Value::Int(7)])));
    let huge = Value::from(Array::from_vec(vec![u64::MAX], vec![1]).unwrap());
    assert!(run_pair("NdArray", "List", huge).unwrap_err().contains("too large"));

    // Plain values pass through Generic -> custom type (e.g. file_permissions).
    let perms = Value::list(vec![Value::map(
        [("path".to_string(), Value::str("/tmp")), ("mode".to_string(), Value::str("read"))]
            .into_iter()
            .collect(),
    )]);
    assert_eq!(run_pair("Generic", "file_permissions", perms.clone()), Ok(perms));
}

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Rule-by-rule, edge-case, and differential tests for Select Columns,
//! Filter Rows, and Sort Rows (`docs/TABLES_PLAN.md` §2).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use weave_core::node::{Context, Kernel, KernelOutput};
use weave_core::table::{Column, Table, days_from_civil};
use weave_core::value::{Value, ValueMap};
use weave_nodes_table::filter_rows::{FilterRows, parse_csv_list};
use weave_nodes_table::select_columns::SelectColumns;
use weave_nodes_table::sort_rows::SortRows;

fn run_node(
    kernel: &mut dyn Kernel,
    inputs: ValueMap,
    cancelled: bool,
) -> (Result<ValueMap, String>, Vec<(String, Value)>) {
    let flag = Arc::new(AtomicBool::new(cancelled));
    let mut ctx = Context::new(flag, vec![]);
    let res = kernel.compute(&inputs, &mut ctx).map(|out| match out {
        KernelOutput::Map(m) => m,
        KernelOutput::Scalar(v) => {
            let mut m = ValueMap::new();
            m.insert("out".into(), v);
            m
        }
        KernelOutput::Nothing | KernelOutput::Detached { .. } => ValueMap::new(),
    });
    let displays = ctx.displays().to_vec();
    (res.map_err(|e| e.message), displays)
}

fn latest_display<'a>(displays: &'a [(String, Value)], name: &str) -> Option<&'a Value> {
    displays.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v)
}

fn map(items: impl IntoIterator<Item = (&'static str, Value)>) -> ValueMap {
    items.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn table_of(outputs: &ValueMap, port: &str) -> Table {
    Table::of(outputs.get(port).unwrap_or_else(|| panic!("missing output port {port}"))).unwrap().clone()
}

fn display_col_names(displays: &[(String, Value)], control: &str) -> Vec<(String, String)> {
    let Some(Value::List(items)) = latest_display(displays, control) else {
        panic!("expected column list display on {control:?}, got {:?}", latest_display(displays, control));
    };
    items
        .iter()
        .map(|v| match v {
            Value::Map(m) => {
                (m["name"].as_str().unwrap().to_string(), m["type"].as_str().unwrap().to_string())
            }
            _ => panic!("expected column entry map"),
        })
        .collect()
}

// --- Select Columns ---------------------------------------------------------

#[test]
fn select_columns_keeps_reorders_removes_and_handles_empty_and_errors() {
    let t = Table::new(
        vec!["a".into(), "b".into(), "c".into()],
        vec![
            Column::Int(vec![Some(1), Some(2)]),
            Column::Str(vec![Some("x".into()), Some("y".into())]),
            Column::Float(vec![Some(1.5), None]),
        ],
    )
    .unwrap();
    let mut node = SelectColumns;

    // Unconnected: no output, calm status, cleared column display.
    let (res, disp) = run_node(&mut node, map([]), false);
    assert!(res.unwrap().is_empty());
    assert_eq!(latest_display(&disp, "columns"), Some(&Value::None));
    assert_eq!(latest_display(&disp, "status"), Some(&Value::str("Waiting for a table")));

    // Keep reorders columns and shares Arc pointers.
    let (res, disp) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("mode", Value::str("keep")),
            ("columns", Value::list(vec![Value::str("c"), Value::str("a")])),
        ]),
        false,
    );
    let kept = table_of(&res.unwrap(), "table");
    assert_eq!(kept.names(), ["c", "a"]);
    assert!(Arc::ptr_eq(&kept.columns()[0], &t.columns()[2]));
    assert!(Arc::ptr_eq(&kept.columns()[1], &t.columns()[0]));
    assert_eq!(
        display_col_names(&disp, "columns"),
        [("a".into(), "Integer".into()), ("b".into(), "Text".into()), ("c".into(), "Float".into())]
    );

    // Empty Keep list passes all columns and says so in status.
    let (res, disp) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("mode", Value::str("keep")),
            ("columns", Value::list(vec![])),
        ]),
        false,
    );
    assert_eq!(table_of(&res.unwrap(), "table"), t);
    let status = latest_display(&disp, "status").unwrap().as_str().unwrap();
    assert!(status.contains("all 3 columns kept"), "{status}");

    // Remove drops named column and preserves order of remaining.
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("mode", Value::str("remove")),
            ("columns", Value::list(vec![Value::str("b")])),
        ]),
        false,
    );
    assert_eq!(table_of(&res.unwrap(), "table").names(), ["a", "c"]);

    // Missing name errors AND STILL publishes columns so the UI can flag it.
    let (res, disp) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("mode", Value::str("keep")),
            ("columns", Value::list(vec![Value::str("missing")])),
        ]),
        false,
    );
    let err = res.unwrap_err();
    assert!(err.contains("missing") && err.contains("a, b, c"), "{err}");
    assert_eq!(display_col_names(&disp, "columns").len(), 3);
}

// --- Filter Rows ------------------------------------------------------------

#[test]
fn filter_missing_nan_and_signed_zero_follow_plan_rules() {
    let t = Table::new(
        vec!["id".into(), "x".into()],
        vec![
            Column::Int(vec![Some(0), Some(1), Some(2), Some(3), Some(4)]),
            Column::Float(vec![Some(-0.0), Some(0.0), Some(1.5), Some(f64::NAN), None]),
        ],
    )
    .unwrap();
    let mut node = FilterRows;

    let mut ids_for = |op: &str, val: &str| -> (Vec<i64>, Vec<i64>) {
        let (res, _) = run_node(
            &mut node,
            map([
                ("table", t.clone().into_value()),
                ("count", Value::Int(1)),
                ("match_mode", Value::str("all")),
                ("col_0", Value::str("x")),
                ("op_0", Value::str(op)),
                ("val_0", Value::str(val)),
            ]),
            false,
        );
        let out = res.unwrap();
        let m = table_of(&out, "matched");
        let n = table_of(&out, "not_matched");
        let take = |tb: &Table| match tb.columns()[0].as_ref() {
            Column::Int(v) => v.iter().map(|i| i.unwrap()).collect::<Vec<_>>(),
            _ => unreachable!(),
        };
        assert_eq!(m.height() + n.height(), t.height());
        (take(&m), take(&n))
    };

    // -0.0 == +0.0; NaN and missing never match eq or ne.
    assert_eq!(ids_for("eq", "0.0"), (vec![0, 1], vec![2, 3, 4]));
    assert_eq!(ids_for("eq", "-0.0"), (vec![0, 1], vec![2, 3, 4]));
    assert_eq!(ids_for("ne", "0.0"), (vec![2], vec![0, 1, 3, 4]));
    assert_eq!(ids_for("gt", "-1.0"), (vec![0, 1, 2], vec![3, 4]));
    assert_eq!(ids_for("lt", "1.0"), (vec![0, 1], vec![2, 3, 4]));
    assert_eq!(ids_for("one_of", "0.0, 1.5"), (vec![0, 1, 2], vec![3, 4]));
    assert_eq!(ids_for("is_missing", ""), (vec![4], vec![0, 1, 2, 3]));
    assert_eq!(ids_for("is_not_missing", ""), (vec![0, 1, 2, 3], vec![4]));
    assert_eq!(ids_for("is_nan", ""), (vec![3], vec![0, 1, 2, 4]));

    // Between inclusive.
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(1)),
            ("col_0", Value::str("x")),
            ("op_0", Value::str("between")),
            ("val_0", Value::str("0.0")),
            ("val_hi_0", Value::str("1.5")),
        ]),
        false,
    );
    let out = res.unwrap();
    assert_eq!(table_of(&out, "matched").height(), 3);
    assert_eq!(table_of(&out, "not_matched").height(), 2);

    // With "any", a row missing in col_0 can still match via col_1.
    let t2 = Table::new(
        vec!["a".into(), "b".into()],
        vec![Column::Float(vec![None, None]), Column::Int(vec![Some(10), Some(1)])],
    )
    .unwrap();
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t2.into_value()),
            ("count", Value::Int(2)),
            ("match_mode", Value::str("any")),
            ("col_0", Value::str("a")),
            ("op_0", Value::str("gt")),
            ("val_0", Value::str("0")),
            ("col_1", Value::str("b")),
            ("op_1", Value::str("eq")),
            ("val_1", Value::str("10")),
        ]),
        false,
    );
    let out = res.unwrap();
    assert_eq!(table_of(&out, "matched").height(), 1);
    assert_eq!(table_of(&out, "not_matched").height(), 1);
}

#[test]
fn filter_integers_are_exact_above_2_53_and_against_fractions() {
    let big = 9_007_199_254_740_993_i64; // 2^53 + 1
    let t = Table::new(
        vec!["n".into()],
        vec![Column::Int(vec![Some(-3), Some(-2), Some(2), Some(3), Some(big - 1), Some(big)])],
    )
    .unwrap();
    let mut node = FilterRows;
    let mut check = |op: &str, val: &str, expected: &[i64]| {
        let (res, _) = run_node(
            &mut node,
            map([
                ("table", t.clone().into_value()),
                ("count", Value::Int(1)),
                ("col_0", Value::str("n")),
                ("op_0", Value::str(op)),
                ("val_0", Value::str(val)),
            ]),
            false,
        );
        let m = table_of(&res.unwrap(), "matched");
        let got: Vec<i64> = match m.columns()[0].as_ref() {
            Column::Int(v) => v.iter().map(|i| i.unwrap()).collect(),
            _ => unreachable!(),
        };
        assert_eq!(got, expected, "op={op} val={val}");
    };

    check("eq", "9007199254740993", &[big]);
    check("gt", "9007199254740992", &[big]);
    check("gt", "2.5", &[3, big - 1, big]);
    check("lt", "2.5", &[-3, -2, 2]);
    check("eq", "2.5", &[]);
    check("gt", "-2.5", &[-2, 2, 3, big - 1, big]);
    check("lt", "-2.5", &[-3]);
    check("gt", "9007199254740992.0", &[big]);
}

#[test]
fn filter_types_dates_text_csv_and_errors() {
    assert_eq!(parse_csv_list("\"a, b\",c,\"d\"\"e\"").unwrap(), vec!["a, b", "c", "d\"e"]);
    assert!(parse_csv_list("\"unclosed").is_err());

    let d1 = days_from_civil(2026, 12, 28) as i32;
    let d2 = days_from_civil(2026, 12, 29) as i32;
    let ms1 = i64::from(d1) * 86_400_000 + 3_600_000;
    let ms2 = i64::from(d2) * 86_400_000 + 7_200_000;
    let t = Table::new(
        vec!["txt".into(), "flag".into(), "day".into(), "ts".into()],
        vec![
            Column::Str(vec![Some("Alpha".into()), Some("a, b".into()), Some("beta".into())]),
            Column::Bool(vec![Some(true), Some(false), None]),
            Column::Date(vec![Some(d1), Some(d2), None]),
            Column::Datetime(vec![Some(ms1), Some(ms2), None]),
        ],
    )
    .unwrap();
    let mut node = FilterRows;

    // Text one_of with quoted comma.
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(1)),
            ("col_0", Value::str("txt")),
            ("op_0", Value::str("one_of")),
            ("val_0", Value::str("\"a, b\",beta")),
        ]),
        false,
    );
    assert_eq!(table_of(&res.unwrap(), "matched").height(), 2);

    // Date comparison.
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(1)),
            ("col_0", Value::str("day")),
            ("op_0", Value::str("eq")),
            ("val_0", Value::str("2026-12-29")),
        ]),
        false,
    );
    assert_eq!(table_of(&res.unwrap(), "matched").height(), 1);

    // Datetime comparison.
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(1)),
            ("col_0", Value::str("ts")),
            ("op_0", Value::str("ge")),
            ("val_0", Value::str("2026-12-29 02:00:00")),
        ]),
        false,
    );
    assert_eq!(table_of(&res.unwrap(), "matched").height(), 1);

    // Text matching on non-text column errors and still publishes columns.
    let (res, disp) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(1)),
            ("col_0", Value::str("day")),
            ("op_0", Value::str("contains")),
            ("val_0", Value::str("2026")),
        ]),
        false,
    );
    let err = res.unwrap_err();
    assert!(err.contains("Test 1") && err.contains("day") && err.contains("Date"), "{err}");
    assert_eq!(display_col_names(&disp, "col_0").len(), 4);

    // Bool rejects "yes".
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(1)),
            ("col_0", Value::str("flag")),
            ("op_0", Value::str("eq")),
            ("val_0", Value::str("yes")),
        ]),
        false,
    );
    let err = res.unwrap_err();
    assert!(err.contains("flag") && err.contains("True/False"), "{err}");

    // Incomplete test is ignored and status says so; with none complete all rows match.
    let (res, disp) = run_node(
        &mut node,
        map([("table", t.clone().into_value()), ("count", Value::Int(1)), ("col_0", Value::str(""))]),
        false,
    );
    let out = res.unwrap();
    assert_eq!(table_of(&out, "matched").height(), 3);
    assert_eq!(table_of(&out, "not_matched").height(), 0);
    assert!(latest_display(&disp, "status").unwrap().as_str().unwrap().contains("Test 1 has no column yet"));

    // Unconnected input: no output, calm status.
    let (res, disp) = run_node(&mut node, map([]), false);
    assert!(res.unwrap().is_empty());
    assert_eq!(latest_display(&disp, "col_0"), Some(&Value::None));
}

// --- Sort Rows --------------------------------------------------------------

#[test]
fn sort_rules_stability_missing_nan_and_case() {
    let t = Table::new(
        vec!["id".into(), "x".into(), "s".into()],
        vec![
            Column::Int(vec![Some(0), Some(1), Some(2), Some(3), Some(4), Some(5), Some(6)]),
            Column::Float(vec![
                None,
                Some(f64::NAN),
                Some(f64::INFINITY),
                Some(-0.0),
                Some(0.0),
                Some(-2.0),
                None,
            ]),
            Column::Str(vec![
                Some("b".into()),
                Some("A".into()),
                Some("a".into()),
                Some("é".into()),
                Some("B".into()),
                None,
                Some("c".into()),
            ]),
        ],
    )
    .unwrap();
    let mut node = SortRows;

    let ids = |tb: &Table| match tb.columns()[0].as_ref() {
        Column::Int(v) => v.iter().map(|i| i.unwrap()).collect::<Vec<_>>(),
        _ => unreachable!(),
    };

    // Asc: -2.0, -0.0, 0.0 (stable!), inf, nan, null, null (stable!).
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(1)),
            ("col_0", Value::str("x")),
            ("dir_0", Value::str("asc")),
        ]),
        false,
    );
    assert_eq!(ids(&table_of(&res.unwrap(), "table")), [5, 3, 4, 2, 1, 0, 6]);

    // Desc: nan, inf, -0.0, 0.0 (stable!), -2.0, null, null (missing still last!).
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(1)),
            ("col_0", Value::str("x")),
            ("dir_0", Value::str("desc")),
        ]),
        false,
    );
    assert_eq!(ids(&table_of(&res.unwrap(), "table")), [1, 2, 3, 4, 5, 0, 6]);

    // Text case-insensitive preserves order of ("A", "a") and ("b", "B").
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(1)),
            ("col_0", Value::str("s")),
            ("dir_0", Value::str("asc")),
            ("ignore_case", Value::Bool(true)),
        ]),
        false,
    );
    assert_eq!(ids(&table_of(&res.unwrap(), "table")), [1, 2, 0, 4, 6, 3, 5]);

    // Missing column errors and still publishes columns.
    let (res, disp) = run_node(
        &mut node,
        map([("table", t.into_value()), ("count", Value::Int(1)), ("col_0", Value::str("nope"))]),
        false,
    );
    assert!(res.unwrap_err().contains("nope"));
    assert_eq!(display_col_names(&disp, "col_0").len(), 3);

    // Unconnected input: no output, calm status.
    let (res, disp) = run_node(&mut node, map([]), false);
    assert!(res.unwrap().is_empty());
    assert_eq!(latest_display(&disp, "col_0"), Some(&Value::None));
}

// --- Differential random tests against simple reference ---------------------

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn choice(&mut self, n: usize) -> usize {
        (self.next() as usize) % n
    }
}

fn assert_tables_same(got: &Table, expected: &Table) {
    assert_eq!(got.names(), expected.names());
    assert_eq!(got.height(), expected.height());
    for (c, (a, b)) in got.columns().iter().zip(expected.columns()).enumerate() {
        match (a.as_ref(), b.as_ref()) {
            (Column::Float(va), Column::Float(vb)) => {
                assert_eq!(va.len(), vb.len(), "col {c} len");
                for (r, (xa, xb)) in va.iter().zip(vb).enumerate() {
                    match (xa, xb) {
                        (None, None) => {}
                        (Some(fa), Some(fb)) if fa.is_nan() && fb.is_nan() => {}
                        (Some(fa), Some(fb)) if fa.to_bits() == fb.to_bits() => {}
                        _ => panic!("col {c} row {r}: got {xa:?}, expected {xb:?}"),
                    }
                }
            }
            _ => assert_eq!(a, b, "col {c}"),
        }
    }
}

#[test]
fn random_tables_match_simple_reference_for_filter_and_sort() {
    let mut rng = Rng(0x5EED_B1B0_1234_5678);
    let mut filter = FilterRows;
    let mut sorter = SortRows;

    for _trial in 0..40 {
        let rows = 30 + rng.choice(80);
        let mut k1 = Vec::with_capacity(rows);
        let mut k2 = Vec::with_capacity(rows);
        let mut fcol = Vec::with_capacity(rows);
        let mut scol = Vec::with_capacity(rows);
        let pool = [Some(-0.0), Some(0.0), Some(1.5), Some(-2.5), Some(f64::NAN), None, Some(10.0)];
        let sp = [Some("a"), Some("A"), Some("b"), Some("B"), Some(""), None];
        for r in 0..rows {
            k1.push(Some(r as i64));
            k2.push(match rng.choice(5) {
                0 => None,
                1 => Some(0),
                2 => Some(1),
                3 => Some(2),
                _ => Some((rng.next() % 5) as i64 - 2),
            });
            fcol.push(pool[rng.choice(pool.len())]);
            scol.push(sp[rng.choice(sp.len())].map(Arc::from));
        }
        let t = Table::new(
            vec!["id".into(), "k".into(), "f".into(), "s".into()],
            vec![
                Column::Int(k1),
                Column::Int(k2.clone()),
                Column::Float(fcol.clone()),
                Column::Str(scol.clone()),
            ],
        )
        .unwrap();

        // Filter: (f == 0.0) OR (k > 0) — compare row by row with reference.
        let (res, _) = run_node(
            &mut filter,
            map([
                ("table", t.clone().into_value()),
                ("count", Value::Int(2)),
                ("match_mode", Value::str("any")),
                ("col_0", Value::str("f")),
                ("op_0", Value::str("eq")),
                ("val_0", Value::str("0.0")),
                ("col_1", Value::str("k")),
                ("op_1", Value::str("gt")),
                ("val_1", Value::str("0")),
            ]),
            false,
        );
        let out = res.unwrap();
        let m = table_of(&out, "matched");
        let n = table_of(&out, "not_matched");
        let expected_yes: Vec<usize> = (0..rows)
            .filter(|&r| {
                matches!(fcol[r], Some(x) if !x.is_nan() && x == 0.0) || matches!(k2[r], Some(x) if x > 0)
            })
            .collect();
        let expected_no: Vec<usize> = (0..rows).filter(|r| !expected_yes.contains(r)).collect();
        assert_tables_same(&m, &t.take_rows(&expected_yes).unwrap());
        assert_tables_same(&n, &t.take_rows(&expected_no).unwrap());

        // Sort: by (f desc, k asc, s asc ignore_case) — compare against explicit index sort.
        let (res, _) = run_node(
            &mut sorter,
            map([
                ("table", t.clone().into_value()),
                ("count", Value::Int(3)),
                ("ignore_case", Value::Bool(true)),
                ("col_0", Value::str("f")),
                ("dir_0", Value::str("desc")),
                ("col_1", Value::str("k")),
                ("dir_1", Value::str("asc")),
                ("col_2", Value::str("s")),
                ("dir_2", Value::str("asc")),
            ]),
            false,
        );
        let got = table_of(&res.unwrap(), "table");
        let mut expected_idx: Vec<usize> = (0..rows).collect();
        expected_idx.sort_by(|&a, &b| {
            t.columns()[2]
                .cmp_rows(a, b, true, true)
                .then_with(|| t.columns()[1].cmp_rows(a, b, false, true))
                .then_with(|| t.columns()[3].cmp_rows(a, b, false, true))
        });
        assert_tables_same(&got, &t.take_rows(&expected_idx).unwrap());
    }
}

#[test]
fn unfinished_tests_unicode_case_datetime_midnight_and_weird_column_names() {
    let mut filter = FilterRows;
    let mut sorter = SortRows;
    let mut select = SelectColumns;

    let d1 = days_from_civil(2026, 12, 28) as i32;
    let d2 = days_from_civil(2026, 12, 29) as i32;
    let ms_before = i64::from(d2) * 86_400_000 - 1;
    let ms_midnight = i64::from(d2) * 86_400_000;
    let ms_later = i64::from(d2) * 86_400_000 + 3_600_000;

    let t = Table::new(
        vec![" price ".into(), "Price".into(), "price".into(), "txt".into(), "ts".into(), "n".into()],
        vec![
            Column::Int(vec![Some(1), Some(2), Some(3), Some(4)]),
            Column::Int(vec![Some(10), Some(20), Some(30), Some(40)]),
            Column::Int(vec![Some(100), Some(200), Some(300), Some(400)]),
            Column::Str(vec![
                Some("ΟΔΟΣ".into()),
                Some("Straße".into()),
                Some("İstanbul".into()),
                Some("".into()),
            ]),
            Column::Datetime(vec![
                Some(i64::from(d1) * 86_400_000),
                Some(ms_before),
                Some(ms_midnight),
                Some(ms_later),
            ]),
            Column::Int(vec![Some(5), Some(15), Some(25), Some(35)]),
        ],
    )
    .unwrap();

    // Unfinished number test + unfinished between + valid empty-text eq.
    let (res, disp) = run_node(
        &mut filter,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(4)),
            ("match_mode", Value::str("all")),
            ("col_0", Value::str("txt")),
            ("op_0", Value::str("eq")),
            ("val_0", Value::str("")),
            ("col_1", Value::str("n")),
            ("op_1", Value::str("gt")),
            ("val_1", Value::str("")),
            ("col_2", Value::str("n")),
            ("op_2", Value::str("between")),
            ("val_2", Value::str("10")),
            ("val_hi_2", Value::str("")),
            ("col_3", Value::str("txt")),
            ("op_3", Value::str("contains")),
            ("val_3", Value::str("")),
        ]),
        false,
    );
    let out = res.unwrap();
    assert_eq!(table_of(&out, "matched").height(), 1, "empty Text eq still matches row 3");
    let status = latest_display(&disp, "status").unwrap().as_str().unwrap();
    assert!(
        status.contains("Test 2 has no value yet")
            && status.contains("Test 3 has no value yet")
            && status.contains("Test 4 has no value yet"),
        "{status}"
    );

    // Unicode case folding: Greek final sigma ("ΟΔΟΣ" == "οδος"), ß, İ.
    for (needle, expected_rows) in [("οδος", 1), ("straße", 1), ("i\u{307}stanbul", 1)] {
        let (res, _) = run_node(
            &mut filter,
            map([
                ("table", t.clone().into_value()),
                ("count", Value::Int(1)),
                ("ignore_case", Value::Bool(true)),
                ("col_0", Value::str("txt")),
                ("op_0", Value::str("eq")),
                ("val_0", Value::str(needle)),
            ]),
            false,
        );
        assert_eq!(table_of(&res.unwrap(), "matched").height(), expected_rows, "eq {needle:?}");
    }
    let (res, _) = run_node(
        &mut filter,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(1)),
            ("ignore_case", Value::Bool(true)),
            ("col_0", Value::str("txt")),
            ("op_0", Value::str("one_of")),
            ("val_0", Value::str("οδος,straße,i\u{307}stanbul")),
        ]),
        false,
    );
    assert_eq!(table_of(&res.unwrap(), "matched").height(), 3);

    // Date alone on a Date and time column reads as midnight (with surrounding spaces trimmed).
    let (res, _) = run_node(
        &mut filter,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(1)),
            ("col_0", Value::str("ts")),
            ("op_0", Value::str("ge")),
            ("val_0", Value::str("  2026-12-29  ")),
        ]),
        false,
    );
    assert_eq!(table_of(&res.unwrap(), "matched").height(), 2);

    let (res, _) = run_node(
        &mut filter,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(1)),
            ("col_0", Value::str("ts")),
            ("op_0", Value::str("between")),
            ("val_0", Value::str("2026-12-29")),
            ("val_hi_0", Value::str("2026-12-29 00:30:00")),
        ]),
        false,
    );
    assert_eq!(table_of(&res.unwrap(), "matched").height(), 1);

    // Column names differing only in leading/trailing space or case stay distinct.
    let (res, _) = run_node(
        &mut select,
        map([
            ("table", t.clone().into_value()),
            ("mode", Value::str("keep")),
            ("columns", Value::list(vec![Value::str(" price "), Value::str("Price")])),
        ]),
        false,
    );
    assert_eq!(table_of(&res.unwrap(), "table").names(), [" price ", "Price"]);

    let (res, _) = run_node(
        &mut sorter,
        map([
            ("table", t.into_value()),
            ("count", Value::Int(1)),
            ("col_0", Value::str(" price ")),
            ("dir_0", Value::str("desc")),
        ]),
        false,
    );
    let sorted = table_of(&res.unwrap(), "table");
    assert_eq!(sorted.columns()[0].value(0), Value::Int(4));
}

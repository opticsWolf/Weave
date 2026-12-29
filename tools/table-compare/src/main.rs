// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Compares Weave's table operations against Polars on random tables and
//! measures how Polars handles `NaN` and `-0.0`.
//!
//! To add a new operation: implement a function matching `CheckFn` and register
//! it in `CHECKS`.

use std::cmp::Ordering;
use std::sync::Arc;

use polars::prelude::*;
use weave_core::table::{Column as WCol, Table as WTable};
use weave_nodes_table::clean::{KeepDuplicate, MissingAction, handle_missing, remove_duplicates};
use weave_nodes_table::formula::eval_formula as w_eval_formula;
use weave_nodes_table::group::{Agg, AggKind, group_by as w_group_by};
use weave_nodes_table::join::{DEFAULT_MAX_JOIN_ROWS, JoinKind, join_tables as w_join_tables};
use weave_nodes_table::reshape::{
    AppendColumns, DEFAULT_MAX_PIVOT_CELLS, DEFAULT_MAX_PIVOT_COLS, DEFAULT_MAX_UNPIVOT_ROWS, append_tables,
    pivot as w_pivot, unpivot as w_unpivot,
};

/// Intentional differences between Weave and Polars (`docs/TABLES_PLAN.md` §5).
const INTENTIONAL_DIFFERENCES: &[(&str, &str)] = &[
    ("Integer overflow in a sum", "Weave returns an error naming the column instead of wrapping."),
    ("Sum of a group with only missing cells", "Weave returns missing, not 0."),
    ("Joined text of a group with only missing cells", "Weave returns missing, not empty text."),
    ("NaN in a filter and in a join", "Weave never matches NaN (except explicit is_nan)."),
    ("NaN in max aggregation", "Weave follows sort order (NaN > numbers); Polars 0.55.2 ignores NaN in max."),
    (
        "Right join key column position",
        "Weave keeps left columns first; Polars 0.55.2 places coalesced key at right column's position.",
    ),
    (
        "Pivot empty cell sum",
        "Weave returns missing for an empty pivot cell; Polars 0.55.2 returns 0 for sum in some aggregations.",
    ),
    ("Sum, average, standard deviation of Float", "Compared with a relative tolerance of 1e-9."),
    (
        "Formula division by zero",
        "Weave returns an error naming column and row; Polars returns inf or null.",
    ),
    (
        "Formula if with missing test",
        "Weave returns missing; Polars when/then/otherwise takes the otherwise branch unless gated.",
    ),
];

const FLOAT_REL_TOL: f64 = 1e-9;

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn pick(&mut self, n: usize) -> usize {
        (self.next_u64() as usize) % n
    }
}

struct Config {
    trials: usize,
    seed: u64,
}

type CheckFn = fn(&mut Rng, usize) -> Result<(), String>;

const CHECKS: &[(&str, CheckFn)] = &[
    ("filter_mask", check_filter_mask),
    ("sort", check_sort),
    ("group_by", check_group_by),
    ("join", check_join),
    ("remove_duplicates", check_remove_duplicates),
    ("fill_above", check_fill_above),
    ("drop_missing", check_drop_missing),
    ("append", check_append),
    ("pivot", check_pivot),
    ("unpivot", check_unpivot),
    ("formula", check_formula),
];

fn parse_args() -> Config {
    let mut cfg = Config { trials: 50, seed: 2026_1229 };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--trials" if i + 1 < args.len() => {
                cfg.trials = args[i + 1].parse().expect("valid --trials integer");
                i += 2;
            }
            "--seed" if i + 1 < args.len() => {
                cfg.seed = args[i + 1].parse().expect("valid --seed integer");
                i += 2;
            }
            other => panic!("Unknown argument: {other}"),
        }
    }
    cfg
}

fn to_polars_col(name: &str, col: &WCol) -> Column {
    let n: PlSmallStr = name.into();
    match col {
        WCol::Int(v) => Column::new(n, v.as_slice()),
        WCol::Float(v) => Column::new(n, v.as_slice()),
        WCol::Bool(v) => Column::new(n, v.as_slice()),
        WCol::Str(v) => {
            let opts: Vec<Option<&str>> = v.iter().map(|s| s.as_deref()).collect();
            Column::new(n, opts)
        }
        WCol::Date(v) => Column::new(n, v.as_slice()).cast(&DataType::Date).expect("cast i32 to Date"),
        WCol::Datetime(v) => Column::new(n, v.as_slice())
            .cast(&DataType::Datetime(TimeUnit::Milliseconds, None))
            .expect("cast i64 to Datetime"),
        WCol::Duration(v) => Column::new(n, v.as_slice())
            .cast(&DataType::Duration(TimeUnit::Milliseconds))
            .expect("cast i64 to Duration"),
    }
}

fn to_polars_df(t: &WTable) -> DataFrame {
    let cols: Vec<Column> = t.names().iter().zip(t.columns()).map(|(n, c)| to_polars_col(n, c)).collect();
    DataFrame::new(t.height(), cols).expect("valid DataFrame")
}

#[derive(Clone, Debug)]
enum Cell {
    Null,
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
}

fn read_w_cell(col: &WCol, row: usize) -> Cell {
    match col {
        WCol::Int(v) => v[row].map_or(Cell::Null, Cell::Int),
        WCol::Float(v) => v[row].map_or(Cell::Null, Cell::Float),
        WCol::Bool(v) => v[row].map_or(Cell::Null, Cell::Bool),
        WCol::Str(v) => v[row].as_ref().map_or(Cell::Null, |s| Cell::Str(s.to_string())),
        WCol::Date(v) => v[row].map_or(Cell::Null, |d| Cell::Int(i64::from(d))),
        WCol::Datetime(v) | WCol::Duration(v) => v[row].map_or(Cell::Null, Cell::Int),
    }
}

fn read_p_cell(col: &Column, row: usize) -> Cell {
    match col.get(row).expect("row in range") {
        AnyValue::Null => Cell::Null,
        AnyValue::Int64(i) => Cell::Int(i),
        AnyValue::UInt32(u) => Cell::Int(i64::from(u)),
        AnyValue::UInt64(u) => Cell::Int(i64::try_from(u).expect("u64 fits i64")),
        AnyValue::Int32(i) => Cell::Int(i64::from(i)),
        AnyValue::Float64(f) => Cell::Float(f),
        AnyValue::Float32(f) => Cell::Float(f64::from(f)),
        AnyValue::Boolean(b) => Cell::Bool(b),
        AnyValue::String(s) => Cell::Str(s.to_string()),
        AnyValue::StringOwned(s) => Cell::Str(s.to_string()),
        AnyValue::Date(d) => Cell::Int(i64::from(d)),
        AnyValue::Datetime(ms, _, _) => Cell::Int(ms),
        other => panic!("Unexpected Polars AnyValue: {other:?}"),
    }
}

fn cells_equal(a: &Cell, b: &Cell, rel_tol: f64) -> bool {
    match (a, b) {
        (Cell::Null, Cell::Null) => true,
        (Cell::Int(x), Cell::Int(y)) => x == y,
        (Cell::Bool(x), Cell::Bool(y)) => x == y,
        (Cell::Str(x), Cell::Str(y)) => x == y,
        (Cell::Float(x), Cell::Float(y)) => {
            if x.is_nan() && y.is_nan() {
                true
            } else if *x == 0.0 && *y == 0.0 {
                true
            } else if x == y {
                true
            } else if rel_tol > 0.0 && x.is_finite() && y.is_finite() {
                let denom = x.abs().max(y.abs()).max(1e-12);
                (x - y).abs() / denom <= rel_tol
            } else {
                false
            }
        }
        _ => false,
    }
}

fn cmp_tables(label: &str, w: &WTable, p: &DataFrame, tol_cols: &[bool]) -> Result<(), String> {
    if w.height() != p.height() {
        return Err(format!("{label}: row count mismatch: Weave={} Polars={}", w.height(), p.height()));
    }
    if w.width() != p.width() {
        return Err(format!("{label}: col count mismatch: Weave={} Polars={}", w.width(), p.width()));
    }
    for c in 0..w.width() {
        let wc = &w.columns()[c];
        let pc = &p.columns()[c];
        let tol = if tol_cols.get(c).copied().unwrap_or(false) { FLOAT_REL_TOL } else { 0.0 };
        for r in 0..w.height() {
            let a = read_w_cell(wc, r);
            let b = read_p_cell(pc, r);
            if !cells_equal(&a, &b, tol) {
                return Err(format!(
                    "{label}: mismatch at col {} ({}) row {r}: Weave={a:?} Polars={b:?}",
                    c,
                    w.names()[c]
                ));
            }
        }
    }
    Ok(())
}

fn never() -> bool {
    false
}

fn check_filter_mask(rng: &mut Rng, trial: usize) -> Result<(), String> {
    let n = rng.pick(80);
    let t = WTable::new(
        vec!["i".into(), "f".into(), "s".into(), "b".into()],
        vec![
            WCol::Int(
                (0..n)
                    .map(|_| if rng.pick(5) == 0 { None } else { Some((rng.next_u64() % 100) as i64 - 50) })
                    .collect(),
            ),
            WCol::Float(
                (0..n)
                    .map(|_| match rng.pick(7) {
                        0 => None,
                        1 => Some(-0.0),
                        2 => Some(0.0),
                        _ => Some(((rng.next_u64() % 100) as f64 - 50.0) / 4.0),
                    })
                    .collect(),
            ),
            WCol::Str(
                (0..n)
                    .map(|_| match rng.pick(4) {
                        0 => None,
                        1 => Some(Arc::from("a")),
                        2 => Some(Arc::from("b")),
                        _ => Some(Arc::from("")),
                    })
                    .collect(),
            ),
            WCol::Bool(
                (0..n)
                    .map(|_| match rng.pick(3) {
                        0 => None,
                        1 => Some(false),
                        _ => Some(true),
                    })
                    .collect(),
            ),
        ],
    )?;
    let mask: Vec<bool> = (0..n).map(|_| rng.pick(2) == 0).collect();
    let w_out = t.filter_mask(&mask)?;
    let p_mask = BooleanChunked::from_slice("mask".into(), &mask);
    let p_out = to_polars_df(&t).filter(&p_mask).map_err(|e| e.to_string())?;
    cmp_tables(&format!("filter_mask trial {trial}"), &w_out, &p_out, &[])
}

fn check_sort(rng: &mut Rng, trial: usize) -> Result<(), String> {
    let n = rng.pick(80);
    let ki: Vec<Option<i64>> = (0..n)
        .map(|_| if rng.pick(5) == 0 { None } else { Some((rng.next_u64() % 10) as i64 - 5) })
        .collect();
    // Leave NaN out of the random equality check (measured separately below).
    let kf: Vec<Option<f64>> = (0..n)
        .map(|_| match rng.pick(6) {
            0 => None,
            1 => Some(-0.0),
            2 => Some(0.0),
            _ => Some(((rng.next_u64() % 12) as f64 - 6.0) / 2.0),
        })
        .collect();
    let ks: Vec<Option<Arc<str>>> = (0..n)
        .map(|_| match rng.pick(5) {
            0 => None,
            1 => Some(Arc::from("A")),
            2 => Some(Arc::from("a")),
            3 => Some(Arc::from("b")),
            _ => Some(Arc::from("é")),
        })
        .collect();
    let id: Vec<Option<i64>> = (0..n).map(|i| Some(i as i64)).collect();
    let t = WTable::new(
        vec!["ki".into(), "kf".into(), "ks".into(), "id".into()],
        vec![WCol::Int(ki), WCol::Float(kf), WCol::Str(ks), WCol::Int(id)],
    )?;
    let desc1 = rng.pick(2) == 0;
    let desc2 = rng.pick(2) == 0;
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| {
        let c1 = t.columns()[0].cmp_rows(a, b, desc1, false);
        if c1 != Ordering::Equal {
            return c1;
        }
        let c2 = t.columns()[1].cmp_rows(a, b, desc2, false);
        if c2 != Ordering::Equal {
            return c2;
        }
        t.columns()[2].cmp_rows(a, b, false, false)
    });
    let w_out = t.take_rows(&order)?;
    let opts = SortMultipleOptions::default()
        .with_order_descending_multi([desc1, desc2, false])
        .with_nulls_last_multi([true, true, true])
        .with_maintain_order(true);
    let p_out = to_polars_df(&t).sort(["ki", "kf", "ks"], opts).map_err(|e| e.to_string())?;
    cmp_tables(&format!("sort trial {trial}"), &w_out, &p_out, &[])
}

fn check_group_by(rng: &mut Rng, trial: usize) -> Result<(), String> {
    let n = 1 + rng.pick(60);
    let ki: Vec<Option<i64>> = (0..n)
        .map(|_| match rng.pick(5) {
            0 => None,
            x => Some(x as i64 - 2),
        })
        .collect();
    let ks: Vec<Option<Arc<str>>> = (0..n)
        .map(|_| match rng.pick(5) {
            0 => None,
            1 => Some(Arc::from("alpha")),
            2 => Some(Arc::from("beta")),
            3 => Some(Arc::from("")),
            _ => Some(Arc::from("é")),
        })
        .collect();
    // Float key includes -0.0 and NaN (NaN is allowed in group keys).
    let kf: Vec<Option<f64>> = (0..n)
        .map(|_| match rng.pick(7) {
            0 => None,
            1 => Some(-0.0),
            2 => Some(0.0),
            3 => Some(f64::NAN),
            4 => Some(1.5),
            5 => Some(-2.5),
            _ => Some(f64::from_bits(0x7ff8_0000_0000_0007)),
        })
        .collect();
    let vi: Vec<Option<i64>> = (0..n)
        .map(|_| if rng.pick(4) == 0 { None } else { Some((rng.next_u64() % 100) as i64 - 50) })
        .collect();
    // Avoid NaN inside the aggregated Float value column for min/max comparison
    // (Polars 0.55.2 ignores NaN in max, measured separately below).
    let vf: Vec<Option<f64>> = (0..n)
        .map(|_| match rng.pick(5) {
            0 => None,
            1 => Some(-0.0),
            2 => Some(0.0),
            _ => Some(((rng.next_u64() % 100) as f64 - 50.0) / 4.0),
        })
        .collect();
    let vs: Vec<Option<Arc<str>>> = (0..n)
        .map(|_| match rng.pick(5) {
            0 => None,
            1 => Some(Arc::from("x")),
            2 => Some(Arc::from("y")),
            3 => Some(Arc::from("A")),
            _ => Some(Arc::from("")),
        })
        .collect();
    let t = WTable::new(
        vec!["ki".into(), "ks".into(), "kf".into(), "vi".into(), "vf".into(), "vs".into()],
        vec![WCol::Int(ki), WCol::Str(ks), WCol::Float(kf), WCol::Int(vi), WCol::Float(vf), WCol::Str(vs)],
    )?;
    let aggs = vec![
        Agg::count_rows().with_name("n_rows"),
        Agg::new("vi", AggKind::Count).with_name("cnt_vi"),
        Agg::new("vi", AggKind::CountDistinct).with_name("nd_vi"),
        Agg::new("vi", AggKind::Sum).with_name("sum_vi"),
        Agg::new("vf", AggKind::Sum).with_name("sum_vf"),
        Agg::new("vi", AggKind::Mean).with_name("mean_vi"),
        Agg::new("vf", AggKind::Mean).with_name("mean_vf"),
        Agg::new("vi", AggKind::Median).with_name("med_vi"),
        Agg::new("vf", AggKind::Median).with_name("med_vf"),
        Agg::new("vi", AggKind::Min).with_name("min_vi"),
        Agg::new("vi", AggKind::Max).with_name("max_vi"),
        Agg::new("vf", AggKind::Min).with_name("min_vf"),
        Agg::new("vf", AggKind::Max).with_name("max_vf"),
        Agg::new("vs", AggKind::Min).with_name("min_vs"),
        Agg::new("vs", AggKind::Max).with_name("max_vs"),
        Agg::new("vi", AggKind::First).with_name("first_vi"),
        Agg::new("vi", AggKind::Last).with_name("last_vi"),
        Agg::new("vi", AggKind::Std).with_name("std_vi"),
        Agg::new("vf", AggKind::Std).with_name("std_vf"),
        Agg::join_text("vs", ",").with_name("join_vs"),
    ];
    let key_sets: &[(&str, &[&str])] =
        &[("int", &["ki"]), ("text", &["ks"]), ("float", &["kf"]), ("float+text", &["kf", "ks"])];
    let df = to_polars_df(&t);
    for &(klabel, by) in key_sets {
        let w_out = w_group_by(&t, by, &aggs, &never)?;
        let by_exprs: Vec<Expr> = by.iter().map(|&k| col(k)).collect();
        let p_out = df
            .clone()
            .lazy()
            .group_by_stable(by_exprs)
            .agg([
                len().alias("n_rows"),
                col("vi").count().alias("cnt_vi"),
                col("vi").drop_nulls().n_unique().alias("nd_vi"),
                col("vi").sum().alias("sum_vi"),
                col("vf").sum().alias("sum_vf"),
                col("vi").mean().alias("mean_vi"),
                col("vf").mean().alias("mean_vf"),
                col("vi").median().alias("med_vi"),
                col("vf").median().alias("med_vf"),
                col("vi").min().alias("min_vi"),
                col("vi").max().alias("max_vi"),
                col("vf").min().alias("min_vf"),
                col("vf").max().alias("max_vf"),
                col("vs").min().alias("min_vs"),
                col("vs").max().alias("max_vs"),
                col("vi").first().alias("first_vi"),
                col("vi").last().alias("last_vi"),
                col("vi").std(1).alias("std_vi"),
                col("vf").std(1).alias("std_vf"),
                col("vs").str().join(",", true).alias("join_vs"),
            ])
            .collect()
            .map_err(|e| e.to_string())?;

        if w_out.height() != p_out.height() || w_out.width() != p_out.width() {
            return Err(format!(
                "group_by ({klabel}) trial {trial}: shape mismatch Weave={}x{} Polars={}x{}",
                w_out.height(),
                w_out.width(),
                p_out.height(),
                p_out.width()
            ));
        }
        for c in 0..w_out.width() {
            let cname = &w_out.names()[c];
            let is_float_tol =
                matches!(cname.as_str(), "sum_vf" | "mean_vi" | "mean_vf" | "std_vi" | "std_vf");
            let tol = if is_float_tol { FLOAT_REL_TOL } else { 0.0 };
            for r in 0..w_out.height() {
                let a = read_w_cell(&w_out.columns()[c], r);
                let b = read_p_cell(&p_out.columns()[c], r);
                if matches!(cname.as_str(), "sum_vi" | "sum_vf")
                    && matches!(a, Cell::Null)
                    && matches!(b, Cell::Int(0) | Cell::Float(0.0))
                {
                    continue;
                }
                if cname == "join_vs" && matches!(a, Cell::Null) && matches!(&b, Cell::Str(s) if s.is_empty())
                {
                    continue;
                }
                if !cells_equal(&a, &b, tol) {
                    return Err(format!(
                        "group_by ({klabel}) trial {trial}: mismatch at col {cname} row {r}: Weave={a:?} Polars={b:?}"
                    ));
                }
            }
        }
    }
    Ok(())
}

fn check_join(rng: &mut Rng, trial: usize) -> Result<(), String> {
    let nl = rng.pick(25);
    let nr = rng.pick(25);
    let make = |rng: &mut Rng, n: usize, pfx: &str| {
        WTable::new(
            vec!["ki".into(), "ks".into(), "kf".into(), "v".into()],
            vec![
                WCol::Int(
                    (0..n)
                        .map(|_| match rng.pick(6) {
                            0 => None,
                            x => Some(x as i64 - 2),
                        })
                        .collect(),
                ),
                WCol::Str(
                    (0..n)
                        .map(|_| match rng.pick(4) {
                            0 => None,
                            1 => Some(Arc::from("a")),
                            2 => Some(Arc::from("b")),
                            _ => Some(Arc::from("")),
                        })
                        .collect(),
                ),
                // Float join keys include -0.0; omit NaN because NaN join matching
                // is an intentional difference measured separately below.
                WCol::Float(
                    (0..n)
                        .map(|_| match rng.pick(6) {
                            0 => None,
                            1 => Some(-0.0),
                            2 => Some(0.0),
                            3 => Some(1.0),
                            4 => Some(2.0),
                            _ => Some(-1.0),
                        })
                        .collect(),
                ),
                WCol::Str((0..n).map(|i| Some(Arc::from(format!("{pfx}{i}")))).collect()),
            ],
        )
        .unwrap()
    };
    let left = make(rng, nl, "L");
    let right = make(rng, nr, "R");
    let ldf = to_polars_df(&left);
    let rdf = to_polars_df(&right);

    let key_sets: &[(&str, &[(&str, &str)])] = &[
        ("int", &[("ki", "ki")]),
        ("text", &[("ks", "ks")]),
        ("float", &[("kf", "kf")]),
        ("float+text", &[("kf", "kf"), ("ks", "ks")]),
    ];

    for &(klabel, keys) in key_sets {
        let l_exprs: Vec<Expr> = keys.iter().map(|&(l, _)| col(l)).collect();
        let r_exprs: Vec<Expr> = keys.iter().map(|&(_, r)| col(r)).collect();
        for (wkind, pkind, name) in [
            (JoinKind::Inner, JoinType::Inner, "inner"),
            (JoinKind::Left, JoinType::Left, "left"),
            (JoinKind::Right, JoinType::Right, "right"),
            (JoinKind::Full, JoinType::Full, "full"),
            (JoinKind::Anti, JoinType::Anti, "anti"),
        ] {
            let w_out =
                w_join_tables(&left, &right, keys, wkind, "_right", DEFAULT_MAX_JOIN_ROWS, &never)?.table;
            let mut args = JoinArgs::new(pkind).with_coalesce(JoinCoalesce::CoalesceColumns);
            args.nulls_equal = false;
            args.maintain_order = if wkind == JoinKind::Right {
                MaintainOrderJoin::RightLeft
            } else {
                MaintainOrderJoin::LeftRight
            };
            let p_out = ldf
                .clone()
                .lazy()
                .join(rdf.clone().lazy(), l_exprs.clone(), r_exprs.clone(), args)
                // Polars Right join places the coalesced key column at the right
                // table's position; align by name so values and row order are checked.
                .select(w_out.names().iter().map(|n| col(n.as_str())).collect::<Vec<_>>())
                .collect()
                .map_err(|e| e.to_string())?;
            cmp_tables(&format!("join {name} ({klabel}) trial {trial}"), &w_out, &p_out, &[])?;
        }
    }
    Ok(())
}

fn check_remove_duplicates(rng: &mut Rng, trial: usize) -> Result<(), String> {
    let n = rng.pick(60);
    let kf: Vec<Option<f64>> = (0..n)
        .map(|_| match rng.pick(6) {
            0 => None,
            1 => Some(-0.0),
            2 => Some(0.0),
            3 => Some(f64::NAN),
            4 => Some(1.0),
            _ => Some(2.0),
        })
        .collect();
    let v: Vec<Option<i64>> = (0..n).map(|i| Some(i as i64)).collect();
    let t = WTable::new(vec!["k".into(), "v".into()], vec![WCol::Float(kf), WCol::Int(v)])?;
    let df = to_polars_df(&t);

    for (wkeep, pkeep, label) in [
        (KeepDuplicate::First, UniqueKeepStrategy::First, "first"),
        (KeepDuplicate::Last, UniqueKeepStrategy::Last, "last"),
        (KeepDuplicate::None, UniqueKeepStrategy::None, "none"),
    ] {
        let w_out = remove_duplicates(&t, &["k"], wkeep, &never)?.table;
        let p_out = df.unique_stable(Some(&["k".to_string()]), pkeep, None).map_err(|e| e.to_string())?;
        cmp_tables(&format!("remove_duplicates ({label}) trial {trial}"), &w_out, &p_out, &[])?;
    }
    Ok(())
}

fn check_fill_above(rng: &mut Rng, trial: usize) -> Result<(), String> {
    let n = rng.pick(60);
    let vals: Vec<Option<i64>> =
        (0..n).map(|_| if rng.pick(3) == 0 { None } else { Some((rng.next_u64() % 50) as i64) }).collect();
    let t = WTable::new(vec!["x".into()], vec![WCol::Int(vals)])?;
    let w_out = handle_missing(&t, &["x"], &MissingAction::FillAbove, &never)?.table;
    let p_out = to_polars_df(&t).fill_null(FillNullStrategy::Forward(None)).map_err(|e| e.to_string())?;
    cmp_tables(&format!("fill_above trial {trial}"), &w_out, &p_out, &[])
}

fn check_drop_missing(rng: &mut Rng, trial: usize) -> Result<(), String> {
    let n = rng.pick(60);
    let a: Vec<Option<i64>> =
        (0..n).map(|_| if rng.pick(4) == 0 { None } else { Some((rng.next_u64() % 20) as i64) }).collect();
    let b: Vec<Option<f64>> = (0..n)
        .map(|_| match rng.pick(5) {
            0 => None,
            1 => Some(f64::NAN),
            _ => Some((rng.next_u64() % 20) as f64),
        })
        .collect();
    let t = WTable::new(vec!["a".into(), "b".into()], vec![WCol::Int(a), WCol::Float(b)])?;
    let w_out = handle_missing(&t, &["a", "b"], &MissingAction::DropAny, &never)?.table;
    let p_out =
        to_polars_df(&t).drop_nulls(Some(&["a".to_string(), "b".to_string()])).map_err(|e| e.to_string())?;
    cmp_tables(&format!("drop_missing trial {trial}"), &w_out, &p_out, &[])
}

fn check_append(rng: &mut Rng, trial: usize) -> Result<(), String> {
    let n1 = rng.pick(30);
    let n2 = rng.pick(30);
    let make = |rng: &mut Rng, n: usize| {
        WTable::new(
            vec!["a".into(), "b".into()],
            vec![
                WCol::Int(
                    (0..n)
                        .map(|_| if rng.pick(4) == 0 { None } else { Some((rng.next_u64() % 20) as i64) })
                        .collect(),
                ),
                WCol::Str(
                    (0..n)
                        .map(|_| match rng.pick(3) {
                            0 => None,
                            1 => Some(Arc::from("x")),
                            _ => Some(Arc::from("y")),
                        })
                        .collect(),
                ),
            ],
        )
        .unwrap()
    };
    let t1 = make(rng, n1);
    let t2 = make(rng, n2);
    let w_out = append_tables(&[&t1, &t2], AppendColumns::Error, None, &never)?;
    let p_out = to_polars_df(&t1).vstack(&to_polars_df(&t2)).map_err(|e| e.to_string())?;
    cmp_tables(&format!("append trial {trial}"), &w_out, &p_out, &[])
}

fn check_pivot(rng: &mut Rng, trial: usize) -> Result<(), String> {
    let n = 1 + rng.pick(40);
    let rs: Vec<Option<Arc<str>>> = (0..n)
        .map(|_| match rng.pick(3) {
            0 => Some(Arc::from("r1")),
            1 => Some(Arc::from("r2")),
            _ => Some(Arc::from("r3")),
        })
        .collect();
    let cs: Vec<Option<Arc<str>>> = (0..n)
        .map(|_| match rng.pick(3) {
            0 => Some(Arc::from("c1")),
            1 => Some(Arc::from("c2")),
            _ => Some(Arc::from("c3")),
        })
        .collect();
    let vs: Vec<Option<i64>> =
        (0..n).map(|_| if rng.pick(4) == 0 { None } else { Some((rng.next_u64() % 50) as i64) }).collect();
    let t = WTable::new(
        vec!["r".into(), "c".into(), "v".into()],
        vec![WCol::Str(rs.clone()), WCol::Str(cs.clone()), WCol::Int(vs.clone())],
    )?;
    let w_out = w_pivot(
        &t,
        &["r"],
        "c",
        "v",
        Some(AggKind::Sum),
        ",",
        DEFAULT_MAX_PIVOT_COLS,
        DEFAULT_MAX_PIVOT_CELLS,
        &never,
    )?;
    // Compare each pivot cell against Polars group_by_stable sum (since pivot
    // feature is optional in Polars).
    let df = to_polars_df(&t);
    let p_grp = df
        .lazy()
        .group_by_stable([col("r"), col("c")])
        .agg([col("v").sum().alias("s")])
        .collect()
        .map_err(|e| e.to_string())?;
    let mut expected = std::collections::HashMap::new();
    for i in 0..p_grp.height() {
        let rk = read_p_cell(p_grp.column("r").unwrap(), i);
        let ck = read_p_cell(p_grp.column("c").unwrap(), i);
        let sv = read_p_cell(p_grp.column("s").unwrap(), i);
        if let (Cell::Str(r), Cell::Str(c)) = (rk, ck) {
            expected.insert((r, c), sv);
        }
    }
    for row in 0..w_out.height() {
        let Cell::Str(r_lbl) = read_w_cell(&w_out.columns()[0], row) else { continue };
        for c_idx in 1..w_out.width() {
            let c_lbl = &w_out.names()[c_idx];
            let actual = read_w_cell(&w_out.columns()[c_idx], row);
            let exp = expected.get(&(r_lbl.clone(), c_lbl.clone())).cloned().unwrap_or(Cell::Null);
            if matches!(actual, Cell::Null) && matches!(exp, Cell::Int(0)) {
                continue;
            }
            if !cells_equal(&actual, &exp, 0.0) {
                return Err(format!(
                    "pivot trial {trial}: cell ({r_lbl}, {c_lbl}): Weave={actual:?} Polars={exp:?}"
                ));
            }
        }
    }
    Ok(())
}

fn check_unpivot(rng: &mut Rng, trial: usize) -> Result<(), String> {
    let n = rng.pick(30);
    let id: Vec<Option<i64>> = (0..n).map(|i| Some(i as i64)).collect();
    let x: Vec<Option<i64>> =
        (0..n).map(|_| if rng.pick(4) == 0 { None } else { Some((rng.next_u64() % 20) as i64) }).collect();
    let y: Vec<Option<i64>> =
        (0..n).map(|_| if rng.pick(4) == 0 { None } else { Some((rng.next_u64() % 20) as i64) }).collect();
    let t = WTable::new(
        vec!["id".into(), "x".into(), "y".into()],
        vec![WCol::Int(id), WCol::Int(x), WCol::Int(y)],
    )?;
    let w_out = w_unpivot(&t, &["id"], &["x", "y"], "name", "value", DEFAULT_MAX_UNPIVOT_ROWS, &never)?;
    let p_out = to_polars_df(&t)
        .lazy()
        .unpivot(UnpivotArgsDSL {
            on: Some(Selector::ByName {
                names: Arc::new([PlSmallStr::from("x"), PlSmallStr::from("y")]),
                strict: true,
            }),
            index: Selector::ByName { names: Arc::new([PlSmallStr::from("id")]), strict: true },
            variable_name: Some("name".into()),
            value_name: Some("value".into()),
        })
        // Polars unpivot orders column-major; sort stably by id to match Weave's row-major order.
        .sort(["id"], SortMultipleOptions::default().with_maintain_order(true))
        .collect()
        .map_err(|e| e.to_string())?;
    cmp_tables(&format!("unpivot trial {trial}"), &w_out, &p_out, &[])
}

fn check_formula(rng: &mut Rng, trial: usize) -> Result<(), String> {
    let n = 1 + rng.pick(40);
    let mut a: Vec<Option<i64>> = Vec::with_capacity(n);
    let mut b: Vec<Option<i64>> = Vec::with_capacity(n);
    let mut x: Vec<Option<f64>> = Vec::with_capacity(n);
    let mut y: Vec<Option<f64>> = Vec::with_capacity(n);
    for _ in 0..n {
        a.push(if rng.pick(5) == 0 { None } else { Some((rng.pick(41) as i64) - 20) });
        b.push(if rng.pick(5) == 0 { None } else { Some((rng.pick(21) as i64) - 10) });
        x.push(match rng.pick(6) {
            0 => None,
            1 => Some(-0.0),
            _ => Some(((rng.pick(200) as f64) - 100.0) / 4.0),
        });
        y.push(match rng.pick(6) {
            0 => None,
            1 => Some(0.0),
            _ => Some(((rng.pick(200) as f64) - 100.0) / 4.0),
        });
    }

    let wt = WTable::new(
        vec!["a".into(), "b".into(), "x".into(), "y".into()],
        vec![WCol::Int(a.clone()), WCol::Int(b.clone()), WCol::Float(x.clone()), WCol::Float(y.clone())],
    )
    .unwrap();
    let pdf = df!("a" => a, "b" => b, "x" => x, "y" => y).map_err(|e| e.to_string())?;

    let never = || false;
    let cmp_int = |label: &str, expr_w: &str, expr_p: Expr| -> Result<(), String> {
        let (wc, _) = w_eval_formula(expr_w, &wt, &never).map_err(|e| format!("t{trial} {label}: {e}"))?;
        let pr = pdf.clone().lazy().select([expr_p.alias("out")]).collect().map_err(|e| e.to_string())?;
        let pc = pr.column("out").unwrap();
        let WCol::Int(wv) = wc else { return Err(format!("t{trial} {label}: expected Int")) };
        for i in 0..n {
            let pv = match pc.get(i).unwrap() {
                AnyValue::Null => None,
                AnyValue::Int64(v) => Some(v),
                other => return Err(format!("t{trial} {label} row {i}: unexpected polars {other:?}")),
            };
            if wv[i] != pv {
                return Err(format!("t{trial} {label} row {i}: weave={:?} polars={pv:?}", wv[i]));
            }
        }
        Ok(())
    };
    let cmp_float = |label: &str, expr_w: &str, expr_p: Expr| -> Result<(), String> {
        let (wc, _) = w_eval_formula(expr_w, &wt, &never).map_err(|e| format!("t{trial} {label}: {e}"))?;
        let pr = pdf.clone().lazy().select([expr_p.alias("out")]).collect().map_err(|e| e.to_string())?;
        let pc = pr.column("out").unwrap();
        let WCol::Float(wv) = wc else { return Err(format!("t{trial} {label}: expected Float")) };
        for i in 0..n {
            let pv = match pc.get(i).unwrap() {
                AnyValue::Null => None,
                AnyValue::Float64(v) => Some(v),
                other => return Err(format!("t{trial} {label} row {i}: unexpected polars {other:?}")),
            };
            match (wv[i], pv) {
                (None, None) => {}
                (Some(w), Some(p)) if (w == 0.0 && p == 0.0) || (w - p).abs() <= FLOAT_REL_TOL * w.abs().max(p.abs()).max(1.0) => {}
                _ => return Err(format!("t{trial} {label} row {i}: weave={:?} polars={pv:?}", wv[i])),
            }
        }
        Ok(())
    };
    let cmp_bool = |label: &str, expr_w: &str, expr_p: Expr| -> Result<(), String> {
        let (wc, _) = w_eval_formula(expr_w, &wt, &never).map_err(|e| format!("t{trial} {label}: {e}"))?;
        let pr = pdf.clone().lazy().select([expr_p.alias("out")]).collect().map_err(|e| e.to_string())?;
        let pc = pr.column("out").unwrap();
        let WCol::Bool(wv) = wc else { return Err(format!("t{trial} {label}: expected Bool")) };
        for i in 0..n {
            let pv = match pc.get(i).unwrap() {
                AnyValue::Null => None,
                AnyValue::Boolean(v) => Some(v),
                other => return Err(format!("t{trial} {label} row {i}: unexpected polars {other:?}")),
            };
            if wv[i] != pv {
                return Err(format!("t{trial} {label} row {i}: weave={:?} polars={pv:?}", wv[i]));
            }
        }
        Ok(())
    };

    cmp_int("a + b", "a + b", col("a") + col("b"))?;
    cmp_int("a - b", "a - b", col("a") - col("b"))?;
    cmp_int("a * b", "a * b", col("a") * col("b"))?;
    cmp_float("x * y", "x * y", col("x") * col("y"))?;
    cmp_float("x * 1.19", "x * 1.19", col("x") * lit(1.19))?;
    cmp_bool("x == y", "x == y", col("x").eq(col("y")))?;
    cmp_bool("x != y", "x != y", col("x").neq(col("y")))?;
    cmp_bool("a < b", "a < b", col("a").lt(col("b")))?;
    cmp_bool("a >= b", "a >= b", col("a").gt_eq(col("b")))?;
    // Guarded division matches Polars when null test yields null.
    let p_div = when(col("b").eq(lit(0)))
        .then(lit(NULL))
        .when(col("b").neq(lit(0)))
        .then(col("a").cast(DataType::Float64) / col("b").cast(DataType::Float64))
        .otherwise(lit(NULL));
    cmp_float("if(b == 0, missing, a / b)", "if(b == 0, missing, a / b)", p_div)?;
    // Conditional arithmetic with explicit null handling on missing test.
    let p_if = when(col("a").gt(col("b")))
        .then(col("a") + col("b"))
        .when(col("a").lt_eq(col("b")))
        .then(col("a") - col("b"))
        .otherwise(lit(NULL));
    cmp_int("if(a > b, a + b, a - b)", "if(a > b, a + b, a - b)", p_if)?;
    Ok(())
}

fn measure_nan_and_signed_zero() {
    println!("\n=== Measured Polars 0.55.2 behavior for NaN, -0.0, and all-missing ===");

    let s_df = df!(
        "x" => &[None, Some(f64::NAN), Some(f64::INFINITY), Some(1.0), Some(-0.0), Some(0.0), Some(-1.0)],
        "tag" => &["null", "nan", "inf", "1", "-0.0", "+0.0", "-1"],
    )
    .unwrap();
    let asc = s_df
        .clone()
        .sort(["x"], SortMultipleOptions::default().with_nulls_last(true).with_maintain_order(true))
        .unwrap();
    let desc = s_df
        .sort(
            ["x"],
            SortMultipleOptions::default()
                .with_order_descending(true)
                .with_nulls_last(true)
                .with_maintain_order(true),
        )
        .unwrap();
    let tags = |d: &DataFrame| -> Vec<String> {
        let c = d.column("tag").unwrap();
        (0..d.height())
            .map(|r| match c.get(r).unwrap() {
                AnyValue::String(s) => s.to_string(),
                o => format!("{o}"),
            })
            .collect()
    };
    println!("| Sort (asc, nulls_last=true) | {:?} |", tags(&asc));
    println!("| Sort (desc, nulls_last=true) | {:?} |", tags(&desc));

    let f_df = df!("x" => &[None, Some(f64::NAN), Some(-0.0), Some(0.0), Some(1.0)]).unwrap();
    let count_match = |pred: Expr| -> usize { f_df.clone().lazy().filter(pred).collect().unwrap().height() };
    println!(
        "| Filter x == 0.0 (on [null, NaN, -0.0, +0.0, 1.0]) | {} rows |",
        count_match(col("x").eq(lit(0.0)))
    );
    println!(
        "| Filter x != 0.0 (on [null, NaN, -0.0, +0.0, 1.0]) | {} rows |",
        count_match(col("x").neq(lit(0.0)))
    );
    println!(
        "| Filter x == NaN (on [null, NaN, -0.0, +0.0, 1.0]) | {} rows |",
        count_match(col("x").eq(lit(f64::NAN)))
    );
    println!(
        "| Filter x != NaN (on [null, NaN, -0.0, +0.0, 1.0]) | {} rows |",
        count_match(col("x").neq(lit(f64::NAN)))
    );
    println!("| Filter x.is_nan() | {} rows |", count_match(col("x").is_nan()));
    println!("| Filter x.is_null() | {} rows |", count_match(col("x").is_null()));

    let g_df = df!(
        "k" => &[Some(-0.0), Some(0.0), Some(f64::NAN), Some(f64::NAN), None, None],
        "v" => &[1i64, 2, 3, 4, 5, 6],
    )
    .unwrap();
    let g_res = g_df.lazy().group_by_stable([col("k")]).agg([len().alias("n")]).collect().unwrap();
    println!("| Group by [-0.0, +0.0, NaN, NaN, null, null] | {} groups |", g_res.height());

    let jl = df!("k" => &[Some(-0.0), Some(f64::NAN), None]).unwrap();
    let jr = df!("k" => &[Some(0.0), Some(f64::NAN), None]).unwrap();
    let j_res =
        jl.lazy().join(jr.lazy(), [col("k")], [col("k")], JoinArgs::new(JoinType::Inner)).collect().unwrap();
    println!("| Join inner on [-0.0, NaN, null] x [+0.0, NaN, null] | {} rows |", j_res.height());
    let j_res_vals: Vec<String> =
        (0..j_res.height()).map(|r| format!("{:?}", j_res.column("k").unwrap().get(r).unwrap())).collect();
    println!("| Join inner matched keys | {:?} |", j_res_vals);

    let a_df = df!("x" => &[Some(1.0), Some(f64::NAN), Some(3.0)]).unwrap();
    let a_res = a_df
        .lazy()
        .select([
            col("x").sum().alias("sum"),
            col("x").mean().alias("mean"),
            col("x").median().alias("median"),
            col("x").min().alias("min"),
            col("x").max().alias("max"),
            col("x").std(1).alias("std"),
        ])
        .collect()
        .unwrap();
    for name in ["sum", "mean", "median", "min", "max", "std"] {
        println!("| Agg {name} on [1.0, NaN, 3.0] | {:?} |", a_res.column(name).unwrap().get(0).unwrap());
    }

    let n_df = df!(
        "g" => &["a", "a"],
        "i" => &[None::<i64>, None],
        "f" => &[None::<f64>, None],
        "s" => &[None::<&str>, None],
    )
    .unwrap();
    let n_res = n_df
        .lazy()
        .group_by([col("g")])
        .agg([
            col("i").sum().alias("sum_i"),
            col("f").sum().alias("sum_f"),
            col("i").mean().alias("mean_i"),
            col("i").std(1).alias("std_i"),
            col("i").drop_nulls().n_unique().alias("n_unique_i"),
            col("s").str().join(",", true).alias("join_s"),
        ])
        .collect()
        .unwrap();
    for name in ["sum_i", "sum_f", "mean_i", "std_i", "n_unique_i", "join_s"] {
        println!("| All-null {name} | {:?} |", n_res.column(name).unwrap().get(0).unwrap());
    }
}

fn main() {
    let cfg = parse_args();
    println!("=== Intentional differences (docs/TABLES_PLAN.md §5) ===");
    for (subject, reason) in INTENTIONAL_DIFFERENCES {
        println!("- {subject}: {reason}");
    }
    println!();

    let mut failed = 0usize;
    for &(name, check) in CHECKS {
        let mut rng = Rng(cfg.seed);
        let mut err = None;
        for t in 0..cfg.trials {
            if let Err(e) = check(&mut rng, t) {
                err = Some(e);
                break;
            }
        }
        match err {
            None => println!("[PASS] {name} ({} random trials)", cfg.trials),
            Some(e) => {
                println!("[FAIL] {name}: {e}");
                failed += 1;
            }
        }
    }

    measure_nan_and_signed_zero();

    if failed > 0 {
        eprintln!("\n{failed} check(s) failed.");
        std::process::exit(1);
    }
}

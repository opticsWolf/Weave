// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Summary statistics for every column of a [`Table`], reusing
//! [`crate::group::GroupIndex`] and [`crate::group::aggregate`].

use std::sync::Arc;

use weave_core::table::{Column, Table};
use weave_core::value::Value;

use crate::group::{AggKind, ColumnType, GroupIndex, aggregate, check_cancel};

fn single_group_index(n_rows: usize) -> GroupIndex {
    let (first_row, last_row) =
        if n_rows > 0 { (vec![Some(0)], vec![Some(n_rows - 1)]) } else { (vec![None], vec![None]) };
    GroupIndex {
        n_groups: 1,
        row_group: Vec::new(),
        single_group: true,
        first_row,
        last_row,
        counts: vec![n_rows],
    }
}

fn as_i64_cell(col: &Column) -> Option<i64> {
    match col.value(0) {
        Value::Int(i) => Some(i),
        _ => None,
    }
}

fn as_f64_cell(col: &Column) -> Option<f64> {
    match col.value(0) {
        Value::Float(f) => Some(f),
        _ => None,
    }
}

/// Produce a summary table with one row per column of *table*:
/// `column`, `type`, `rows`, `missing`, `NaN`, `different values`, `smallest`,
/// `largest`, `average`, `median`, and `standard deviation`.
pub fn describe(table: &Table, cancelled: &dyn Fn() -> bool) -> Result<Table, String> {
    let w = table.width();
    let h = table.height();
    let groups = single_group_index(h);

    let mut names_col = Vec::with_capacity(w);
    let mut types_col = Vec::with_capacity(w);
    let mut rows_col = Vec::with_capacity(w);
    let mut missing_col = Vec::with_capacity(w);
    let mut nan_col = Vec::with_capacity(w);
    let mut distinct_col = Vec::with_capacity(w);
    let mut min_col = Vec::with_capacity(w);
    let mut max_col = Vec::with_capacity(w);
    let mut mean_col = Vec::with_capacity(w);
    let mut median_col = Vec::with_capacity(w);
    let mut std_col = Vec::with_capacity(w);

    for (name, col_arc) in table.names().iter().zip(table.columns()) {
        let col = col_arc.as_ref();
        names_col.push(Some(Arc::from(name.as_str())));
        types_col.push(Some(Arc::from(ColumnType::of(col).label())));
        rows_col.push(Some(h as i64));

        let mut missing = 0_i64;
        for r in 0..h {
            check_cancel(r, cancelled)?;
            if col.is_null(r) {
                missing += 1;
            }
        }
        missing_col.push(Some(missing));

        let nans = match col {
            Column::Float(v) => {
                let mut c = 0_i64;
                for (r, item) in v.iter().enumerate() {
                    check_cancel(r, cancelled)?;
                    if item.is_some_and(f64::is_nan) {
                        c += 1;
                    }
                }
                Some(c)
            }
            _ => None,
        };
        nan_col.push(nans);

        let distinct = aggregate(AggKind::CountDistinct, Some(name), Some(col), &groups, "", cancelled)?;
        distinct_col.push(as_i64_cell(&distinct));

        let min_v = aggregate(AggKind::Min, Some(name), Some(col), &groups, "", cancelled)?;
        min_col.push(min_v.text(0).map(Arc::from));

        let max_v = aggregate(AggKind::Max, Some(name), Some(col), &groups, "", cancelled)?;
        max_col.push(max_v.text(0).map(Arc::from));

        if matches!(col, Column::Int(_) | Column::Float(_) | Column::Bool(_)) {
            let mean_v = aggregate(AggKind::Mean, Some(name), Some(col), &groups, "", cancelled)?;
            let med_v = aggregate(AggKind::Median, Some(name), Some(col), &groups, "", cancelled)?;
            let std_v = aggregate(AggKind::Std, Some(name), Some(col), &groups, "", cancelled)?;
            mean_col.push(as_f64_cell(&mean_v));
            median_col.push(as_f64_cell(&med_v));
            std_col.push(as_f64_cell(&std_v));
        } else {
            mean_col.push(None);
            median_col.push(None);
            std_col.push(None);
        }
    }

    Table::new(
        vec![
            "column".into(),
            "type".into(),
            "rows".into(),
            "missing".into(),
            "NaN".into(),
            "different values".into(),
            "smallest".into(),
            "largest".into(),
            "average".into(),
            "median".into(),
            "standard deviation".into(),
        ],
        vec![
            Column::Str(names_col),
            Column::Str(types_col),
            Column::Int(rows_col),
            Column::Int(missing_col),
            Column::Int(nan_col),
            Column::Int(distinct_col),
            Column::Str(min_col),
            Column::Str(max_col),
            Column::Float(mean_col),
            Column::Float(median_col),
            Column::Float(std_col),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use weave_core::table::days_from_civil;

    fn never() -> bool {
        false
    }

    #[test]
    fn describe_covers_all_types_missing_and_nan() {
        let d = days_from_civil(2024, 5, 6) as i32;
        let t = Table::new(
            vec!["i".into(), "f".into(), "s".into(), "d".into(), "empty".into()],
            vec![
                Column::Int(vec![Some(1), Some(3), None]),
                Column::Float(vec![Some(1.0), Some(f64::NAN), Some(3.0)]),
                Column::Str(vec![Some("b".into()), Some("a".into()), Some("b".into())]),
                Column::Date(vec![Some(d), Some(d + 2), None]),
                Column::Float(vec![None, None, None]),
            ],
        )
        .unwrap();

        let out = describe(&t, &never).unwrap();
        assert_eq!(out.height(), 5);
        assert_eq!(out.width(), 11);

        // Int row
        assert_eq!(out.columns()[0].value(0), Value::str("i"));
        assert_eq!(out.columns()[1].value(0), Value::str("Integer"));
        assert_eq!(out.columns()[2].value(0), Value::Int(3));
        assert_eq!(out.columns()[3].value(0), Value::Int(1));
        assert!(out.columns()[4].is_null(0));
        assert_eq!(out.columns()[5].value(0), Value::Int(2));
        assert_eq!(out.columns()[6].value(0), Value::str("1"));
        assert_eq!(out.columns()[7].value(0), Value::str("3"));
        assert_eq!(out.columns()[8].value(0), Value::Float(2.0));
        assert_eq!(out.columns()[9].value(0), Value::Float(2.0));

        // Float row with NaN
        assert_eq!(out.columns()[4].value(1), Value::Int(1));
        assert_eq!(out.columns()[5].value(1), Value::Int(3));
        assert_eq!(out.columns()[6].value(1), Value::str("1.0"));
        assert_eq!(out.columns()[7].value(1), Value::str("nan"));
        assert!(matches!(out.columns()[8].value(1), Value::Float(f) if f.is_nan()));

        // Text row
        assert_eq!(out.columns()[6].value(2), Value::str("a"));
        assert_eq!(out.columns()[7].value(2), Value::str("b"));
        assert!(out.columns()[8].is_null(2));
        assert!(out.columns()[9].is_null(2));
        assert!(out.columns()[10].is_null(2));

        // Date row
        assert_eq!(out.columns()[6].value(3), Value::str("2024-05-06"));
        assert_eq!(out.columns()[7].value(3), Value::str("2024-05-08"));
        assert!(out.columns()[8].is_null(3));

        // All-missing Float row
        assert_eq!(out.columns()[3].value(4), Value::Int(3));
        assert_eq!(out.columns()[4].value(4), Value::Int(0));
        assert_eq!(out.columns()[5].value(4), Value::Int(0));
        assert!(out.columns()[6].is_null(4));
        assert!(out.columns()[8].is_null(4));
    }

    #[test]
    fn describe_empty_table_and_cancellation() {
        let empty =
            Table::new(vec!["i".into(), "f".into()], vec![Column::Int(vec![]), Column::Float(vec![])])
                .unwrap();
        let out = describe(&empty, &never).unwrap();
        assert_eq!(out.height(), 2);
        assert_eq!(out.columns()[2].value(0), Value::Int(0));
        assert_eq!(out.columns()[3].value(0), Value::Int(0));
        assert!(out.columns()[4].is_null(0));
        assert_eq!(out.columns()[4].value(1), Value::Int(0));
        assert_eq!(out.columns()[5].value(0), Value::Int(0));
        assert!(out.columns()[6].is_null(0));

        let big = Table::new(vec!["i".into()], vec![Column::Int((0..150_000).map(Some).collect())]).unwrap();
        let calls = std::cell::Cell::new(0usize);
        let err = describe(&big, &|| {
            let c = calls.get() + 1;
            calls.set(c);
            c >= 2
        })
        .unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(calls.get(), 2);
    }
}

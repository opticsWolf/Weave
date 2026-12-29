// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

use weave_core::table::{Column, ColumnType, Table, days_from_civil};

use super::{MAX_FORMULA_LEN, MAX_NESTING_DEPTH, MAX_OPEN_OPERANDS, MAX_STEPS, check_formula, eval_formula};

fn never() -> bool {
    false
}

fn sample_table() -> Table {
    let d1 = days_from_civil(2024, 3, 15) as i32;
    let d2 = days_from_civil(2024, 3, 20) as i32;
    let dt1 = i64::from(d1) * 86_400_000 + 3_600_000;
    let dt2 = i64::from(d2) * 86_400_000 + 7_200_000;
    Table::new(
        vec![
            "a".into(),
            "b".into(),
            "x".into(),
            "y".into(),
            "ok".into(),
            "flag".into(),
            "s".into(),
            "Unit Price".into(),
            "d".into(),
            "d2".into(),
            "dt".into(),
            "dt2".into(),
            "dur".into(),
            "dur2".into(),
            "key]1".into(),
        ],
        vec![
            Column::Int(vec![Some(10), Some(0), Some(-3), None]),
            Column::Int(vec![Some(2), Some(0), Some(2), Some(5)]),
            Column::Float(vec![Some(1.5), Some(f64::NAN), Some(-0.0), None]),
            Column::Float(vec![Some(2.0), Some(0.0), Some(0.0), Some(4.0)]),
            Column::Bool(vec![Some(true), Some(false), None, Some(true)]),
            Column::Bool(vec![Some(false), Some(true), Some(false), None]),
            Column::Str(vec![
                Some("  Hello, World!  ".into()),
                Some("café".into()),
                Some("a.b*c".into()),
                None,
            ]),
            Column::Float(vec![Some(10.0), Some(20.0), Some(5.0), Some(1.0)]),
            Column::Date(vec![Some(d1), Some(d2), None, Some(d1)]),
            Column::Date(vec![Some(d2), Some(d1), Some(d1), None]),
            Column::Datetime(vec![Some(dt1), Some(dt2), None, Some(dt1)]),
            Column::Datetime(vec![Some(dt2), Some(dt1), Some(dt1), None]),
            Column::Duration(vec![Some(3_600_000), Some(-1_500), None, Some(86_400_000)]),
            Column::Duration(vec![Some(1_800_000), Some(500), Some(1_000), None]),
            Column::Int(vec![Some(7), Some(8), Some(9), Some(10)]),
        ],
    )
    .unwrap()
}

fn eval_ok(src: &str, t: &Table) -> (Column, ColumnType) {
    eval_formula(src, t, &never).unwrap_or_else(|e| panic!("formula {src:?} failed: {e}"))
}

fn eval_err(src: &str, t: &Table) -> String {
    eval_formula(src, t, &never).unwrap_err().message
}

#[test]
fn precedence_and_column_refs() {
    let t = sample_table();
    // not a == b and c or d  ==  (((not (a == b)) and c) or d)
    let (c, ty) = eval_ok("not a == b and ok or flag", &t);
    assert_eq!(ty, ColumnType::Bool);
    assert_eq!(c, Column::Bool(vec![Some(true), Some(true), None, None]));

    // -x * y  ==  ((-x) * y)
    let (c, _) = eval_ok("-a * b", &t);
    assert_eq!(c, Column::Int(vec![Some(-20), Some(0), Some(6), None]));

    // a - b - c  ==  ((a - b) - c)
    let (c, _) = eval_ok("a - b - 1", &t);
    assert_eq!(c, Column::Int(vec![Some(7), Some(-1), Some(-6), None]));

    // Bracketed column with space and escaped `]]`
    let (c, ty) = eval_ok("[Unit Price] * [key]]1]", &t);
    assert_eq!(ty, ColumnType::Float);
    assert_eq!(c, Column::Float(vec![Some(70.0), Some(160.0), Some(45.0), Some(10.0)]));

    // Unknown column suggests closest match and lists available columns
    let err = eval_err("[Unit Pric] * 2", &t);
    assert!(err.contains("Unknown column \"Unit Pric\""), "{err}");
    assert!(err.contains("Did you mean \"Unit Price\"?"), "{err}");
    assert!(err.contains("Columns:"), "{err}");
}

#[test]
fn arithmetic_types_div_zero_and_overflow() {
    let t = sample_table();
    // Int + Float -> Float; / always Float
    assert_eq!(eval_ok("a + x", &t).1, ColumnType::Float);
    assert_eq!(
        eval_ok(
            "a / b",
            &Table::new(
                vec!["a".into(), "b".into()],
                vec![Column::Int(vec![Some(6)]), Column::Int(vec![Some(2)])]
            )
            .unwrap()
        ),
        (Column::Float(vec![Some(3.0)]), ColumnType::Float)
    );

    // Text with + is an error with concat hint
    let err = eval_err("\"1\" + 2", &t);
    assert!(err.contains("Text") && err.contains("concat"), "{err}");
    let err = eval_err("s + \"!\"", &t);
    assert!(err.contains("\"s\" is Text") && err.contains("concat"), "{err}");

    // Division by zero names column or slice and 1-based row
    let err = eval_err("a / b", &t);
    assert!(err.contains("column \"b\"") && err.contains("row 2"), "{err}");
    let err = eval_err("a % b", &t);
    assert!(err.contains("column \"b\"") && err.contains("row 2"), "{err}");
    let err = eval_err("x / (y + 0.0)", &t);
    assert!(err.contains("y + 0.0") && err.contains("row 2"), "{err}");

    // Integer overflow names column/expr and row
    let ovf = Table::new(vec!["big".into()], vec![Column::Int(vec![Some(i64::MAX)])]).unwrap();
    let err = eval_err("big + 1", &ovf);
    assert!(err.contains("overflow") && err.contains("row 1"), "{err}");
    let neg_min = Table::new(vec!["n".into()], vec![Column::Int(vec![Some(i64::MIN)])]).unwrap();
    assert!(eval_err("-n", &neg_min).contains("overflow"));
    assert!(eval_err("abs(n)", &neg_min).contains("overflow"));
}

#[test]
fn missing_if_and_short_circuit_rules() {
    let t = sample_table();
    // Bare missing has no type
    let err = eval_err("missing", &t);
    assert!(err.contains("no type"), "{err}");

    // Lazy if: unused division by zero never fires
    let (c, ty) = eval_ok("if(b == 0, missing, a / b)", &t);
    assert_eq!(ty, ColumnType::Float);
    assert_eq!(c, Column::Float(vec![Some(5.0), None, Some(-1.5), None]));

    // if unifies Int and Float to Float, refuses Int and Text
    assert_eq!(eval_ok("if(ok, 1, 2.5)", &t).1, ColumnType::Float);
    assert!(eval_err("if(ok, 1, \"no\")", &t).contains("fit together"));

    // Kleene 3-valued and / or in either order
    assert_eq!(eval_ok("false and missing", &t).0, Column::Bool(vec![Some(false); 4]));
    assert_eq!(eval_ok("missing and false", &t).0, Column::Bool(vec![Some(false); 4]));
    assert_eq!(eval_ok("true or missing", &t).0, Column::Bool(vec![Some(true); 4]));
    assert_eq!(eval_ok("missing or true", &t).0, Column::Bool(vec![Some(true); 4]));
    assert_eq!(eval_ok("false and (a / b == 1)", &t).0, Column::Bool(vec![Some(false); 4]));
    assert_eq!(eval_ok("true or (a / b == 1)", &t).0, Column::Bool(vec![Some(true); 4]));

    // is_missing & is_nan & coalesce
    assert_eq!(
        eval_ok("is_missing(a)", &t).0,
        Column::Bool(vec![Some(false), Some(false), Some(false), Some(true)])
    );
    assert_eq!(
        eval_ok("is_nan(x)", &t).0,
        Column::Bool(vec![Some(false), Some(true), Some(false), Some(false)])
    );
    let (co, _) = eval_ok("coalesce(a, b, 99)", &t);
    assert_eq!(co, Column::Int(vec![Some(10), Some(0), Some(-3), Some(5)]));
    // coalesce is lazy
    let (co2, _) = eval_ok("coalesce(a, a / b)", &t);
    assert_eq!(co2, Column::Float(vec![Some(10.0), Some(0.0), Some(-3.0), None]));
}

#[test]
fn comparisons_nan_signed_zero_and_exact_int_float() {
    let t = sample_table();
    // NaN comparisons are ALL false, including !=
    assert_eq!(eval_ok("x == x", &t).0, Column::Bool(vec![Some(true), Some(false), Some(true), None]));
    assert_eq!(eval_ok("x != x", &t).0, Column::Bool(vec![Some(false), Some(false), Some(false), None]));
    assert_eq!(eval_ok("x < 0", &t).0, Column::Bool(vec![Some(false), Some(false), Some(false), None]));
    // -0.0 == +0.0
    assert_eq!(eval_ok("x == 0.0", &t).0, Column::Bool(vec![Some(false), Some(false), Some(true), None]));

    // Exact Int vs Float comparison above 2^53
    let exact_t = Table::new(
        vec!["i".into(), "f".into()],
        vec![
            Column::Int(vec![Some(9_007_199_254_740_993)]),
            Column::Float(vec![Some(9_007_199_254_740_992.0)]),
        ],
    )
    .unwrap();
    assert_eq!(eval_ok("i == f", &exact_t).0, Column::Bool(vec![Some(false)]));
    assert_eq!(eval_ok("i > f", &exact_t).0, Column::Bool(vec![Some(true)]));

    // Incompatible comparison errors
    assert!(eval_err("a == s", &t).contains("Cannot compare"));
}

#[test]
fn numeric_and_text_functions() {
    let t = sample_table();
    // round halves away from zero, digits 0..=15, Int vs Float return type
    let nt =
        Table::new(vec!["v".into()], vec![Column::Float(vec![Some(2.5), Some(-2.5), Some(1.235), None])])
            .unwrap();
    assert_eq!(
        eval_ok("round(v)", &nt),
        (Column::Int(vec![Some(3), Some(-3), Some(1), None]), ColumnType::Int)
    );
    assert_eq!(
        eval_ok("floor(v)", &nt),
        (Column::Int(vec![Some(2), Some(-3), Some(1), None]), ColumnType::Int)
    );
    assert_eq!(
        eval_ok("ceil(v)", &nt),
        (Column::Int(vec![Some(3), Some(-2), Some(2), None]), ColumnType::Int)
    );
    assert_eq!(
        eval_ok("round(v, 2)", &nt),
        (Column::Float(vec![Some(2.5), Some(-2.5), Some(1.24), None]), ColumnType::Float)
    );
    assert!(eval_err("round(v, -1)", &nt).contains("0 to 15"));
    assert!(eval_err("round(v, 16)", &nt).contains("0 to 15"));

    // min / max missing -> missing; NaN follows sort order (largest)
    let (mn, _) = eval_ok("min(x, y)", &t);
    assert_eq!(mn, Column::Float(vec![Some(1.5), Some(0.0), Some(-0.0), None]));
    let Column::Float(mx_v) = eval_ok("max(x, y)", &t).0 else { panic!() };
    assert!(mx_v[1].unwrap().is_nan());
    assert!(mx_v[3].is_none());

    // Text functions
    assert_eq!(
        eval_ok("trim(s)", &t).0,
        Column::Str(vec![Some("Hello, World!".into()), Some("café".into()), Some("a.b*c".into()), None])
    );
    assert_eq!(
        eval_ok("lower(trim(s))", &t).0,
        Column::Str(vec![Some("hello, world!".into()), Some("café".into()), Some("a.b*c".into()), None])
    );
    assert_eq!(
        eval_ok("upper(trim(s))", &t).0,
        Column::Str(vec![Some("HELLO, WORLD!".into()), Some("CAFÉ".into()), Some("A.B*C".into()), None])
    );
    // len counts Unicode chars (café = 4 chars, 5 bytes)
    assert_eq!(eval_ok("len(s)", &t).0, Column::Int(vec![Some(17), Some(4), Some(5), None]));
    // contains and replace are plain text (no regex)
    assert_eq!(
        eval_ok("contains(s, \".b*\")", &t).0,
        Column::Bool(vec![Some(false), Some(false), Some(true), None])
    );
    assert_eq!(
        eval_ok("replace(s, \".\", \"_\")", &t).0,
        Column::Str(vec![Some("  Hello, World!  ".into()), Some("café".into()), Some("a_b*c".into()), None])
    );
    assert!(eval_err("replace(s, \"\", \"x\")", &t).contains("must not be empty"));
    // concat accepts mixed types
    assert_eq!(
        eval_ok("concat(b, \":\", ok)", &t).0,
        Column::Str(vec![Some("2:true".into()), Some("0:false".into()), None, Some("5:true".into())])
    );
}

#[test]
fn date_datetime_and_duration_rules() {
    let t = sample_table();
    let d1 = days_from_civil(2024, 3, 15) as i32;
    let d2 = days_from_civil(2024, 3, 20) as i32;

    // Date - Date -> Duration
    assert_eq!(
        eval_ok("d2 - d", &t),
        (
            Column::Duration(vec![Some(5 * 86_400_000), Some(-5 * 86_400_000), None, None]),
            ColumnType::Duration
        )
    );
    // Date + days(n) -> Date
    assert_eq!(
        eval_ok("d + days(5)", &t),
        (Column::Date(vec![Some(d1 + 5), Some(d2 + 5), None, Some(d1 + 5)]), ColumnType::Date)
    );
    // Date + hours/minutes/seconds -> Datetime
    assert_eq!(eval_ok("d + hours(2)", &t).1, ColumnType::Datetime);
    assert_eq!(eval_ok("d + minutes(30)", &t).1, ColumnType::Datetime);
    assert_eq!(eval_ok("d + seconds(10)", &t).1, ColumnType::Datetime);
    assert_eq!(eval_ok("d + dur", &t).1, ColumnType::Datetime);
    // Datetime - Datetime -> Duration, Datetime + Duration -> Datetime
    assert_eq!(eval_ok("dt2 - dt", &t).1, ColumnType::Duration);
    assert_eq!(eval_ok("dt + dur", &t).1, ColumnType::Datetime);
    // Duration arithmetic
    assert_eq!(eval_ok("dur + dur2", &t).1, ColumnType::Duration);
    assert_eq!(eval_ok("dur - dur2", &t).1, ColumnType::Duration);
    assert_eq!(eval_ok("dur * 2", &t).1, ColumnType::Duration);
    assert_eq!(eval_ok("dur / 2", &t).1, ColumnType::Duration);
    assert_eq!(eval_ok("dur / dur2", &t).1, ColumnType::Float);
    assert_eq!(eval_ok("-dur", &t).1, ColumnType::Duration);
    // date, year, month, day
    assert_eq!(eval_ok("year(d)", &t).0, Column::Int(vec![Some(2024), Some(2024), None, Some(2024)]));
    assert_eq!(eval_ok("month(d)", &t).0, Column::Int(vec![Some(3), Some(3), None, Some(3)]));
    assert_eq!(eval_ok("day(d)", &t).0, Column::Int(vec![Some(15), Some(20), None, Some(15)]));
    assert_eq!(eval_ok("year(date(2024, 2, 29))", &t).0, Column::Int(vec![Some(2024); 4]));

    // Invalid calendar date errors with 1-based row
    let bad = eval_err("date(2023, 2, 29)", &t);
    assert!(bad.contains("row 1") && bad.contains("Date"), "{bad}");
    assert!(eval_err("d + days(99999999)", &t).contains("range"));
}

#[test]
fn refused_combinations_and_empty_table() {
    let t = sample_table();
    let refused = [
        "-ok",
        "not a",
        "a * s",
        "a / s",
        "a % s",
        "d - dt",
        "a and ok",
        "a or ok",
        "is_nan(a)",
        "abs(s)",
        "round(s)",
        "round(x, 1.5)",
        "floor(s)",
        "ceil(s)",
        "min(a, s)",
        "max(a, s)",
        "lower(a)",
        "upper(a)",
        "trim(a)",
        "len(a)",
        "contains(a, \"x\")",
        "replace(a, \"x\", \"y\")",
        "date(s, 1, 1)",
        "year(a)",
        "month(a)",
        "day(a)",
        "days(s)",
        "hours(s)",
        "minutes(s)",
        "seconds(s)",
        "unknown_fn(1)",
    ];
    for expr in refused {
        assert!(eval_formula(expr, &t, &never).is_err(), "expected error for {expr:?}");
    }

    // Empty table preserves output type and still type-checks.
    let empty =
        Table::new(vec!["a".into(), "x".into()], vec![Column::Int(vec![]), Column::Float(vec![])]).unwrap();
    assert_eq!(eval_ok("a * x", &empty), (Column::Float(vec![]), ColumnType::Float));
    assert!(eval_formula("a + \"no\"", &empty, &never).is_err());

    // Branch unification and leading missing in coalesce.
    assert_eq!(eval_ok("coalesce(missing, a)", &t).1, ColumnType::Int);
    assert_eq!(eval_ok("if(ok, a, 2.5)", &t).1, ColumnType::Float);
    assert_eq!(eval_ok("round(1e300, 5)", &t).0, Column::Float(vec![Some(1e300); 4]));
}

#[test]
fn limits_cancel_and_fuzz_no_panic() {
    let t = sample_table();
    let schema: Vec<(String, ColumnType)> =
        t.names().iter().zip(t.columns()).map(|(n, c)| (n.clone(), c.column_type())).collect();

    // Formula length limit
    let long_src = "1+".repeat(MAX_FORMULA_LEN / 2 + 5) + "1";
    assert!(check_formula(&long_src, &schema).unwrap_err().message.contains("too long"));

    // Nesting depth limit
    let deep = "(".repeat(MAX_NESTING_DEPTH + 5) + "1" + &")".repeat(MAX_NESTING_DEPTH + 5);
    assert!(check_formula(&deep, &schema).unwrap_err().message.contains("too deeply"));

    // Cancel stops evaluation
    let big = Table::new(vec!["a".into()], vec![Column::Int((0..150_000).map(Some).collect())]).unwrap();
    let calls = std::cell::Cell::new(0usize);
    let err = eval_formula("a + 1", &big, &|| {
        calls.set(calls.get() + 1);
        calls.get() >= 2
    })
    .unwrap_err();
    assert!(err.message.contains("cancelled"), "{}", err.message);

    // Fixed-seed xorshift64 fuzz: 3,000 random strings must never panic.
    let alphabet: Vec<char> = "abcxyz0123456789+-*/%()[]\"\\,.!<>=\n\t _é🦀".chars().collect();
    let mut rng = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next_u64 = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    for _ in 0..3_000 {
        let len = (next_u64() as usize) % 48;
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let idx = (next_u64() as usize) % alphabet.len();
            s.push(alphabet[idx]);
        }
        let _ = check_formula(&s, &schema);
    }

    // 500 random well-formed arithmetic/logic formulas must evaluate without panic.
    let atoms = ["a", "b", "x", "y", "1", "2.5", "missing"];
    let ops = ["+", "-", "*", "/", "%"];
    for _ in 0..500 {
        let mut f = atoms[(next_u64() as usize) % atoms.len()].to_string();
        let steps = 1 + (next_u64() as usize) % 4;
        for _ in 0..steps {
            let op = ops[(next_u64() as usize) % ops.len()];
            let rhs = atoms[(next_u64() as usize) % atoms.len()];
            f = format!("({f} {op} {rhs})");
        }
        let _ = eval_formula(&f, &t, &never);
    }
}

#[test]
fn a_value_has_the_type_the_check_gave_it() {
    let t = sample_table();
    let all = |b| Column::Bool(vec![Some(b); 4]);
    // Integer constants and columns where the check says Float.
    assert_eq!(eval_ok("is_nan(if(true, 1, 2.5))", &t).0, all(false));
    assert_eq!(eval_ok("is_nan(if(true, a, 2.5))", &t).0, all(false));
    assert_eq!(eval_ok("is_nan(coalesce(1, 2.5))", &t).0, all(false));
    assert_eq!(eval_ok("is_nan(coalesce(a, 2.5))", &t).0, all(false));
    // The same number has the same text, however the branch was chosen.
    let one = |n| Column::Str(vec![Some("1.0".into()); n]);
    assert_eq!(eval_ok("concat(if(true, 1, 2.5))", &t).0, one(4));
    assert_eq!(eval_ok("concat(if(b >= 0, 1, 2.5))", &t).0, one(4));
    assert_eq!(eval_ok("concat(coalesce(1, 2.5))", &t).0, one(4));
}

/// Stack of a small thread; the window and the workers have more.
const SMALL_STACK: usize = 1 << 20;

fn on_a_small_stack(formulas: Vec<String>) {
    std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(move || {
            let t = sample_table();
            for f in formulas {
                let start: String = f.chars().take(40).collect();
                if let Err(e) = eval_formula(&f, &t, &never) {
                    panic!("{start}...: {}", e.message);
                }
            }
        })
        .unwrap()
        .join()
        .expect("no overflow");
}

#[test]
fn long_and_deep_formulas_fit_a_small_stack() {
    let chain = |first: &str, rest: &str, n: usize| format!("{first}{}", rest.repeat(n));
    let nest = |open: &str, inner: &str, close: &str, n: usize| {
        format!("{}{inner}{}", open.repeat(n), close.repeat(n))
    };
    let steps = MAX_STEPS - 1;
    let deep = MAX_NESTING_DEPTH;
    on_a_small_stack(vec![
        chain("b", "+1", steps),
        chain("b", "*1", steps),
        chain("ok", " or ok", steps),
        chain("ok", " and ok", steps),
        chain("ok", " == ok", steps),
        chain("(b+1)", "-(b+1)", steps - 1),
        nest("(", "a", ")", deep),
        nest("abs(", "a", ")", deep),
        nest("-", "a", "", deep),
        nest("not ", "ok", "", deep),
        nest("if(ok, 1, ", "a", ")", deep),
        nest("coalesce(missing, ", "a", ")", deep),
        nest("concat(1, ", "a", ")", deep),
        // Every strength once on every level.
        nest("0 + 1 * abs(", "b", ")", deep),
        nest("if(ok or ok and 1 == 1 + 1 * ", "b", ", 1, 2)", MAX_OPEN_OPERANDS / 6 - 1),
        nest("coalesce(missing, 0 + 1 * ", "b", ")", deep),
    ]);

    let schema = vec![("a".to_string(), ColumnType::Int)];
    let long = chain("a", "+1", 4_900);
    let checked = std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(move || check_formula(&long, &schema).unwrap_err().message)
        .unwrap()
        .join()
        .expect("no overflow");
    assert!(checked.contains("too many steps") && checked.contains("Split it"), "{checked}");
}

#[test]
fn names_with_letters_of_any_language() {
    let t = Table::new(
        vec!["größe".into(), "価格".into()],
        vec![Column::Int(vec![Some(2)]), Column::Int(vec![Some(5)])],
    )
    .unwrap();
    assert_eq!(eval_ok("größe * 価格", &t).0, Column::Int(vec![Some(10)]));
}

#[test]
fn messages_name_the_value_and_the_way_out() {
    let t = sample_table();
    for (formula, message) in [
        (
            "\"No. \" + a",
            "\"No. \" is Text; + needs numbers, dates or durations. Use concat(...) to join text.",
        ),
        ("d + d2", "Cannot use + with Date and Date."),
        ("abs(trim(s))", "trim(s) is Text; abs needs a number or duration."),
        (
            "abs(\"a text that is much too long to repeat\")",
            "\"a text that is much too long\u{2026} is Text; abs needs a number or duration.",
        ),
        ("IF(ok, 1, 2)", "Unknown function \"IF\". Did you mean \"if\"?"),
        ("Round(x, 1)", "Unknown function \"Round\". Did you mean \"round\"?"),
        ("a == missing", "A comparison with missing is always missing. Use is_missing(x)."),
        ("if(missing != a, 0, a)", "A comparison with missing is always missing. Use is_missing(x)."),
        ("ok && flag", "Unexpected \"&\" in the formula. Use \"and\"."),
        ("ok || flag", "Unexpected \"|\" in the formula. Use \"or\"."),
        ("concat('x')", "Unexpected \"'\" in the formula. Put text in double quotes: \"text\"."),
        ("ok AND flag", "Unexpected \"AND\" after a complete formula. Write \"and\" in lower case."),
    ] {
        assert_eq!(eval_err(formula, &t), message, "{formula}");
    }
    assert!(eval_err("total(a)", &t).contains("Functions: if, is_missing"));
    assert!(eval_err("TRUE", &t).contains("Write \"true\" in lower case."));
}

#[test]
fn missing_does_not_turn_days_into_a_time_of_day() {
    let t = sample_table();
    for f in [
        "d + if(ok, days(3), missing)",
        "d + if(ok, missing, days(3))",
        "d + coalesce(missing, days(3))",
        "d - max(days(3), missing)",
        "d + (days(3) + missing)",
    ] {
        assert_eq!(eval_ok(f, &t).1, ColumnType::Date, "{f}");
    }
    assert_eq!(eval_ok("d + if(ok, days(3), hours(1))", &t).1, ColumnType::Datetime);
}

/// Writes random formulas that pass the check: values of one kind, with every
/// function around them, and Integer and Float mixed wherever both may stand.
struct Writer(u64);

#[derive(Clone, Copy)]
enum Kind {
    Number,
    Float,
    Integer,
    Truth,
    Text,
    Day,
    Span,
}

impl Writer {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn pick(&mut self, from: &[&str]) -> String {
        from[self.below(from.len())].to_string()
    }

    fn write(&mut self, kind: Kind, depth: usize) -> String {
        use Kind::*;
        if depth == 0 {
            return match kind {
                Number => self.pick(&["a", "b", "x", "y", "1", "0", "2.5", "missing"]),
                Float => self.pick(&["x", "y", "2.5", "[Unit Price]"]),
                Integer => self.pick(&["a", "b", "1", "3", "12"]),
                Truth => self.pick(&["ok", "flag", "true", "false"]),
                Text => self.pick(&["s", "\"ab\"", "\"\""]),
                Day => self.pick(&["d", "d2", "date(2024, 2, 29)"]),
                Span => self.pick(&["dur", "dur2", "days(2)", "hours(a)"]),
            };
        }
        // Any kind may come out of a branch.
        match self.below(5) {
            0 => {
                let (c, l, r) =
                    (self.write(Truth, depth - 1), self.write(kind, depth - 1), self.write(kind, depth - 1));
                return format!("if({c}, {l}, {r})");
            }
            1 => {
                let (l, r) = (self.write(kind, depth - 1), self.write(kind, depth - 1));
                return format!("coalesce({l}, {r})");
            }
            _ => {}
        }
        let d = depth - 1;
        let which = self.below(6);
        match kind {
            Number => match which {
                0 | 1 => {
                    let op = self.pick(&["+", "-", "*", "/", "%"]);
                    format!("({} {op} {})", self.write(Number, d), self.write(Number, d))
                }
                2 => format!("-{}", self.write(Integer, 0)),
                3 => format!("abs({})", self.write(Number, d)),
                4 => format!("min({}, {})", self.write(Number, d), self.write(Number, d)),
                _ => format!("({} / {})", self.write(Span, d), self.write(Span, d)),
            },
            Float => match which {
                0..=2 => format!("if({}, {}, 2.5)", self.write(Truth, d), self.write(Integer, d)),
                3 => format!("coalesce({}, 2.5)", self.write(Integer, d)),
                4 => format!("round({}, 2)", self.write(Float, d)),
                _ => format!("max({}, {})", self.write(Integer, d), self.write(Float, d)),
            },
            Integer => match which {
                0 => format!("round({})", self.write(Float, d)),
                1 => format!("floor({})", self.write(Float, d)),
                2 => format!("ceil({})", self.write(Integer, d)),
                3 => format!("len({})", self.write(Text, d)),
                4 => format!("month({})", self.write(Day, d)),
                _ => format!("({} - {})", self.write(Integer, d), self.write(Integer, d)),
            },
            Truth => match which {
                0 => format!("is_nan({})", self.write(Float, d)),
                1 => format!("is_missing({})", self.write(Number, d)),
                2 => {
                    let op = self.pick(&["==", "!=", "<", "<=", ">", ">="]);
                    format!("({} {op} {})", self.write(Float, d), self.write(Integer, d))
                }
                3 => format!("contains({}, {})", self.write(Text, d), self.write(Text, d)),
                4 => format!("(not {})", self.write(Truth, d)),
                _ => {
                    let op = self.pick(&["and", "or"]);
                    format!("({} {op} {})", self.write(Truth, d), self.write(Truth, d))
                }
            },
            Text => match which {
                0 | 1 => format!("concat({}, {})", self.write(Float, d), self.write(Span, d)),
                2 => format!("upper({})", self.write(Text, d)),
                3 => format!("replace({}, \"a\", {})", self.write(Text, d), self.write(Text, d)),
                _ => format!("trim({})", self.write(Text, d)),
            },
            Day => format!("({} + days({}))", self.write(Day, d), self.write(Integer, 0)),
            Span => match which {
                0 => format!("({} - {})", self.write(Day, d), self.write(Day, 0)),
                1 => format!("({} * {})", self.write(Span, d), self.write(Float, d)),
                2 => format!("(-{})", self.write(Span, d)),
                3 => format!("minutes({})", self.write(Integer, d)),
                _ => format!("({} + {})", self.write(Span, d), self.write(Span, d)),
            },
        }
    }
}

#[test]
fn random_formulas_of_every_kind_keep_their_type() {
    let t = sample_table();
    let mut w = Writer(0x2545_F491_4F6C_DD1D);
    let mut calculated = 0;
    for i in 0..4_000 {
        let kind =
            [Kind::Number, Kind::Float, Kind::Integer, Kind::Truth, Kind::Text, Kind::Day, Kind::Span][i % 7];
        let formula = w.write(kind, 1 + i % 4);
        // Division by zero, a number that is too large and a day that is a
        // time of day are errors; a panic or a wrong type is what this finds.
        if let Ok((col, ty)) = eval_formula(&formula, &t, &never) {
            assert_eq!(col.column_type(), ty, "{formula}");
            assert_eq!(col.len(), t.height(), "{formula}");
            calculated += 1;
        }
    }
    assert!(calculated > 2_500, "only {calculated} formulas gave a column");
}

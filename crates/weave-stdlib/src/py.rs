// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Plain-English conversions for node inputs and settings, plus Python
//! formatting helpers (`str`, `repr`, `float_repr`, `truthy`, `type_name`).
//!
//! Known difference: a Python `int` has no bound; here an integer beyond
//! `i64` is an error.

use weave_core::value::Value;

/// A plain-English name for a value's type, used in error messages.
pub fn value_type_name(v: &Value) -> String {
    match v {
        Value::None => "empty value".into(),
        Value::Bool(_) => "true/false value".into(),
        Value::Int(_) | Value::Float(_) => "number".into(),
        Value::Str(_) => "text".into(),
        Value::List(_) => "list".into(),
        Value::Map(_) => "dictionary".into(),
        Value::Bytes(_) => "bytes".into(),
        Value::Array(_) => "array".into(),
        Value::Opaque(o) => o.type_name(),
    }
}

fn type_with_article(v: &Value) -> String {
    match v {
        Value::None => "an empty value".into(),
        Value::Bool(_) => "a true/false value".into(),
        Value::Int(_) | Value::Float(_) => "a number".into(),
        Value::Str(_) => "text".into(),
        Value::List(_) => "a list".into(),
        Value::Map(_) => "a dictionary".into(),
        Value::Bytes(_) => "bytes".into(),
        Value::Array(_) => "an array".into(),
        Value::Opaque(o) => {
            let name = o.type_name();
            let article = match name.chars().next().map(|c| c.to_ascii_lowercase()) {
                Some('a' | 'e' | 'i' | 'o' | 'u') => "an",
                _ => "a",
            };
            format!("{article} {name}")
        }
    }
}

/// Convert *v* to a float, naming *label* in any error message.
pub fn float_for(label: &str, v: &Value) -> Result<f64, String> {
    match v {
        Value::Float(f) => Ok(*f),
        Value::Int(i) => Ok(*i as f64),
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Str(s) => {
            let t = s.trim();
            let clean = t.replace('_', "");
            clean.parse::<f64>().map_err(|_| format!("{label} must be a number, got {}.", str_repr(s)))
        }
        Value::Opaque(_) => match v.native() {
            Value::Opaque(o) => {
                Err(format!("{label} must be a number, got {}.", type_with_article(&Value::Opaque(o))))
            }
            native => float_for(label, &native),
        },
        other => Err(format!("{label} must be a number, got {}.", type_with_article(other))),
    }
}

/// Convert *v* to a float (`"Value"` in error messages).
pub fn float(v: &Value) -> Result<f64, String> {
    float_for("Value", v)
}

/// Convert *v* to a whole number, naming *label* in any error message.
pub fn int_for(label: &str, v: &Value) -> Result<i64, String> {
    match v {
        Value::Int(i) => Ok(*i),
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Float(f) => float_to_int_for(label, *f),
        Value::Str(s) => {
            let t = s.trim();
            let clean = t.replace('_', "");
            let ok = !t.starts_with('_') && !t.ends_with('_') && !t.contains("__");
            match clean.parse::<i64>() {
                Ok(i) if ok => Ok(i),
                _ => Err(format!("{label} must be a whole number, got {}.", str_repr(s))),
            }
        }
        Value::Opaque(_) => match v.native() {
            Value::Opaque(o) => {
                Err(format!("{label} must be a whole number, got {}.", type_with_article(&Value::Opaque(o))))
            }
            native => int_for(label, &native),
        },
        other => Err(format!("{label} must be a whole number, got {}.", type_with_article(other))),
    }
}

/// Convert *v* to a whole number (`"Value"` in error messages).
pub fn int(v: &Value) -> Result<i64, String> {
    int_for("Value", v)
}

/// Truncate float *x* toward zero into an `i64`, naming *label* in any error message.
pub fn float_to_int_for(label: &str, x: f64) -> Result<i64, String> {
    if x.is_nan() {
        return Err(format!("{label} must be a whole number, got NaN."));
    }
    if x.is_infinite() {
        return Err(format!("{label} must be a finite whole number, got infinity."));
    }
    let t = x.trunc();
    // i64's range is [-2^63, 2^63).
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    if !(-LIMIT..LIMIT).contains(&t) {
        return Err(format!("{label} is too large to fit in a 64-bit whole number."));
    }
    Ok(t as i64)
}

/// Truncate float *x* toward zero into an `i64` (`"Value"` in error messages).
pub fn float_to_int(x: f64) -> Result<i64, String> {
    float_to_int_for("Value", x)
}

/// Python's truthiness, `bool(x)`.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::None => false,
        Value::Bool(b) => *b,
        Value::Int(i) => *i != 0,
        Value::Float(f) => *f != 0.0,
        Value::Str(s) => !s.is_empty(),
        Value::List(l) => !l.is_empty(),
        Value::Map(m) => !m.is_empty(),
        Value::Bytes(b) => !b.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Opaque(_) => match v.native() {
            Value::Opaque(_) => true,
            native => truthy(&native),
        },
    }
}

/// The name Python's `type(x).__name__` gives.
pub fn type_name(v: &Value) -> String {
    match v {
        Value::None => "NoneType".into(),
        Value::Bool(_) => "bool".into(),
        Value::Int(_) => "int".into(),
        Value::Float(_) => "float".into(),
        Value::Str(_) => "str".into(),
        Value::List(_) => "list".into(),
        Value::Map(_) => "dict".into(),
        Value::Bytes(_) => "bytes".into(),
        Value::Array(_) => "ndarray".into(),
        Value::Opaque(o) => o.type_name().to_string(),
    }
}

/// Python's `repr(float)`: the shortest text that reads back as *x*, in
/// fixed notation for exponents -4..16, else `1e+16` style.
pub fn float_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    // Rust's `{:e}` is the shortest round-trip form: "-1.2345e3".
    let sci = format!("{x:e}");
    let (mantissa, exp) = sci.split_once('e').expect("{:e} has an exponent");
    let exp: i32 = exp.parse().expect("an integer exponent");
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(m) => ("-", m),
        None => ("", mantissa),
    };
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    if (-4..16).contains(&exp) {
        let point = exp + 1; // digits before the decimal point
        let text = if point <= 0 {
            format!("0.{}{}", "0".repeat((-point) as usize), digits)
        } else if point as usize >= digits.len() {
            format!("{}{}.0", digits, "0".repeat(point as usize - digits.len()))
        } else {
            let (a, b) = digits.split_at(point as usize);
            format!("{a}.{b}")
        };
        format!("{sign}{text}")
    } else {
        let (head, tail) = digits.split_at(1);
        let mant = if tail.is_empty() { head.to_string() } else { format!("{head}.{tail}") };
        let esign = if exp < 0 { '-' } else { '+' };
        format!("{sign}{mant}e{esign}{:02}", exp.abs())
    }
}

/// A string as Python's `repr` quotes it.
pub fn str_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Python's `repr(x)`.
pub fn repr(v: &Value) -> String {
    match v {
        Value::Str(s) => str_repr(s),
        Value::List(items) => format!("[{}]", items.iter().map(repr).collect::<Vec<_>>().join(", ")),
        Value::Map(m) => format!(
            "{{{}}}",
            m.iter().map(|(k, v)| format!("{}: {}", str_repr(k), repr(v))).collect::<Vec<_>>().join(", ")
        ),
        Value::Bytes(b) => {
            let mut out = String::from("b'");
            for &byte in b.iter() {
                match byte {
                    b'\\' => out.push_str("\\\\"),
                    b'\'' => out.push_str("\\'"),
                    b'\n' => out.push_str("\\n"),
                    b'\r' => out.push_str("\\r"),
                    b'\t' => out.push_str("\\t"),
                    0x20..=0x7e => out.push(byte as char),
                    _ => out.push_str(&format!("\\x{byte:02x}")),
                }
            }
            out.push('\'');
            out
        }
        other => str(other),
    }
}

/// Python's `str(x)`.
pub fn str(v: &Value) -> String {
    match v {
        Value::None => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => float_repr(*f),
        Value::Str(s) => s.to_string(),
        Value::List(_) | Value::Map(_) | Value::Bytes(_) => repr(v),
        Value::Array(a) => format!("<ndarray {:?}>", a.shape()),
        Value::Opaque(_) => match v.native() {
            Value::Opaque(o) => format!("<{} object>", o.type_name()),
            native => str(&native),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_print_as_python_prints_them() {
        let cases = [
            (1.0, "1.0"),
            (0.1, "0.1"),
            (-2.5, "-2.5"),
            (1e16, "1e+16"),
            (1.5e16, "1.5e+16"),
            (123456789012345.6, "123456789012345.6"),
            (1e-5, "1e-05"),
            (0.0001, "0.0001"),
            (1.0 / 3.0, "0.3333333333333333"),
            (-0.0, "-0.0"),
            (2e300, "2e+300"),
            (f64::INFINITY, "inf"),
        ];
        for (x, want) in cases {
            assert_eq!(float_repr(x), want, "{x:e}");
        }
    }

    #[test]
    fn int_and_float_report_plain_english_errors() {
        assert_eq!(int(&Value::Float(-3.9)), Ok(-3));
        assert_eq!(int(&Value::str(" 1_000 ")), Ok(1000));
        assert_eq!(int(&Value::str("3.5")).unwrap_err(), "Value must be a whole number, got '3.5'.");
        assert_eq!(
            int_for("Count", &Value::None).unwrap_err(),
            "Count must be a whole number, got an empty value."
        );
        assert_eq!(int(&Value::Float(f64::NAN)).unwrap_err(), "Value must be a whole number, got NaN.");
        assert_eq!(
            int_for("Limit", &Value::Float(f64::INFINITY)).unwrap_err(),
            "Limit must be a finite whole number, got infinity."
        );
        assert_eq!(int(&Value::Bool(true)), Ok(1));
        assert_eq!(
            float_for("Start", &Value::list(vec![Value::Int(1)])).unwrap_err(),
            "Start must be a number, got a list."
        );
        assert_eq!(float_for("Stop", &Value::str("abc")).unwrap_err(), "Stop must be a number, got 'abc'.");
        assert_eq!(float(&Value::str("2.5")), Ok(2.5));
        assert_eq!(float(&Value::Bool(true)), Ok(1.0));
        assert_eq!(value_type_name(&Value::None), "empty value");
        assert_eq!(value_type_name(&Value::Bool(false)), "true/false value");
        assert_eq!(value_type_name(&Value::Int(1)), "number");
        assert_eq!(value_type_name(&Value::str("x")), "text");
        assert_eq!(value_type_name(&Value::list(vec![])), "list");
    }

    #[test]
    fn str_and_repr_follow_python() {
        let list = Value::list(vec![Value::Int(1), Value::str("a'b"), Value::None, Value::Float(2.0)]);
        assert_eq!(str(&list), "[1, \"a'b\", None, 2.0]");
        assert_eq!(str(&Value::Bool(false)), "False");
        assert_eq!(repr(&Value::str("x\ny")), "'x\\ny'");
        assert!(!truthy(&Value::str("")) && truthy(&Value::Float(0.5)));
    }
}

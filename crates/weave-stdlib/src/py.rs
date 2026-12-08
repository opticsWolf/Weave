// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Python's conversions, as the V6 nodes applied them to their inputs:
//! `int(x)`, `float(x)`, `str(x)`, `bool(x)` and `repr(x)`, with
//! CPython's results and error messages, so a native node shows the same
//! status text its Python original did.
//!
//! Known difference: a Python `int` has no bound; here an integer beyond
//! `i64` is an `OverflowError`-style error.

use weave_core::value::Value;

pub use weave_core::kernels::math::py_float as float;

/// Python's `int(x)`.
pub fn int(v: &Value) -> Result<i64, String> {
    match v {
        Value::Int(i) => Ok(*i),
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Float(f) => float_to_int(*f),
        Value::Str(s) => {
            let t = s.trim();
            let clean = t.replace('_', "");
            let ok = !t.starts_with('_') && !t.ends_with('_') && !t.contains("__");
            match clean.parse::<i64>() {
                Ok(i) if ok => Ok(i),
                _ => Err(format!("invalid literal for int() with base 10: {}", repr(v))),
            }
        }
        Value::Opaque(_) => match v.native() {
            Value::Opaque(o) => Err(format!(
                "int() argument must be a string, a bytes-like object or a real number, not '{}'",
                o.type_name()
            )),
            native => int(&native),
        },
        other => Err(format!(
            "int() argument must be a string, a bytes-like object or a real number, not '{}'",
            type_name(other)
        )),
    }
}

/// `int(x)` of a float: truncation toward zero.
pub fn float_to_int(x: f64) -> Result<i64, String> {
    if x.is_nan() {
        return Err("cannot convert float NaN to integer".into());
    }
    if x.is_infinite() {
        return Err("cannot convert float infinity to integer".into());
    }
    let t = x.trunc();
    // i64's range is [-2^63, 2^63).
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    if !(-LIMIT..LIMIT).contains(&t) {
        return Err("Python int too large to convert to C long".into());
    }
    Ok(t as i64)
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
    fn int_follows_python() {
        assert_eq!(int(&Value::Float(-3.9)), Ok(-3));
        assert_eq!(int(&Value::str(" 1_000 ")), Ok(1000));
        assert_eq!(int(&Value::str("3.5")).unwrap_err(), "invalid literal for int() with base 10: '3.5'");
        assert!(int(&Value::None).unwrap_err().ends_with("not 'NoneType'"));
        assert_eq!(int(&Value::Float(f64::NAN)).unwrap_err(), "cannot convert float NaN to integer");
        assert_eq!(int(&Value::Bool(true)), Ok(1));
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

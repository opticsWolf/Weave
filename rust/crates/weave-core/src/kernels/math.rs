// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Native versions of `weave/library/python_math.py`.
//!
//! Same class names, ports, controls and operation labels, so a graph
//! saved with the Python nodes loads onto these kernels, and the same
//! results -- CPython's float semantics included: `%` takes the sign of
//! the divisor, `**` follows `float_pow`'s special cases and raises on
//! overflow, `math` functions raise "math domain error" / "math range
//! error" where CPython does, and `floor`/`ceil`/`round` return ints.
//! An error is caught like the Python `compute` catches it: the status
//! shows `Error: <message>` and the result is `0.0`.
//!
//! Known differences (documented in `docs/RUST_CORE_DRAFT.md`): a
//! negative base to a fractional power is complex in Python -- the
//! status matches, the result is `NaN`; integer results beyond `i64`
//! (floor of 1e300) are floats; `Hypot` may differ in the last bit
//! (CPython has its own algorithm).

use serde_json::json;

use crate::declaration::{ControlDecl, Declaration, Meta, OptionDecl, PortDecl, FORMAT};
use crate::kernels::Entry;
use crate::node::{Context, Kernel, KernelError, KernelOutput};
use crate::value::{Value, ValueMap};

pub const ARITHMETIC_OPS: &[&str] = &[
    "Add (A + B)",
    "Subtract (A - B)",
    "Multiply (A * B)",
    "True Divide (A / B)",
    "Floor Divide (A // B)",
    "Modulo (A % B)",
    "Power (A ** B)",
    "Minimum",
    "Maximum",
    "Arctan2 (y=A, x=B)",
    "Hypot",
    "Copysign",
    "Fmod",
    "GCD (int)",
    "LCM (int)",
];

pub const UNARY_OPS: &[&str] = &[
    "Sin",
    "Cos",
    "Tan",
    "Asin",
    "Acos",
    "Atan",
    "Sinh",
    "Cosh",
    "Tanh",
    "Exp",
    "Exp2",
    "Log",
    "Log2",
    "Log10",
    "Sqrt",
    "Abs",
    "Ceil",
    "Floor",
    "Trunc",
    "Round",
    "Factorial",
];

const DOMAIN: &str = "math domain error";
const RANGE: &str = "math range error";

/// A number as Python formats it with `:.6f`.
pub fn py_f6(x: f64) -> String {
    if x.is_nan() {
        "nan".into()
    } else if x.is_infinite() {
        if x > 0.0 {
            "inf".into()
        } else {
            "-inf".into()
        }
    } else {
        format!("{x:.6}")
    }
}

fn py_f6_value(v: &Value) -> String {
    match v {
        Value::Int(i) => py_f6(*i as f64),
        other => py_f6(other.as_f64().unwrap_or(f64::NAN)),
    }
}

/// `str(value)` for the values an operation name can be.
fn py_str(v: &Value) -> String {
    match v {
        Value::None => "None".into(),
        Value::Str(s) => s.to_string(),
        Value::Bool(b) => {
            if *b {
                "True".into()
            } else {
                "False".into()
            }
        }
        Value::Int(i) => i.to_string(),
        Value::Float(f) => format!("{f:?}"),
        other => format!("<{}>", other.kind()),
    }
}

/// Python's `float(value)`.
pub fn py_float(v: &Value) -> Result<f64, String> {
    match v {
        Value::Float(f) => Ok(*f),
        Value::Int(i) => Ok(*i as f64),
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Opaque(_) => match v.native() {
            Value::Opaque(o) => {
                Err(format!("float() argument must be a string or a real number, not '{}'", o.type_name()))
            }
            native => py_float(&native),
        },
        Value::Str(s) => s
            .trim()
            .replace('_', "")
            .parse::<f64>()
            .map_err(|_| format!("could not convert string to float: '{s}'")),
        other => Err(format!("float() argument must be a string or a real number, not '{}'", other.kind())),
    }
}

/// Python's `int(x)` of a float, as an `i64`.
fn py_int(x: f64) -> Result<i64, String> {
    if x.is_nan() {
        return Err("cannot convert float NaN to integer".into());
    }
    if x.is_infinite() {
        return Err("cannot convert float infinity to integer".into());
    }
    let t = x.trunc();
    if t.abs() >= 9.223_372_036_854_776e18 {
        return Err("integer too large for the native kernel".into());
    }
    Ok(t as i64)
}

/// `int(a), int(b)` in Python's order: a NaN or infinity is reported
/// for the first argument that has one -- Python converts a huge but
/// finite float fine -- and only then is a value too large for `i64`
/// refused (a documented difference).
fn py_int_pair(a: f64, b: f64) -> Result<(i128, i128), String> {
    for x in [a, b] {
        if x.is_nan() {
            return Err("cannot convert float NaN to integer".into());
        }
        if x.is_infinite() {
            return Err("cannot convert float infinity to integer".into());
        }
    }
    Ok((py_int(a)? as i128, py_int(b)? as i128))
}

/// An integral float as a Python int would be: an `Int` where `i64`
/// holds it, else the float (a documented difference).
fn int_result(x: f64) -> Result<Value, String> {
    if x.is_nan() {
        return Err("cannot convert float NaN to integer".into());
    }
    if x.is_infinite() {
        return Err("cannot convert float infinity to integer".into());
    }
    if x.abs() < 9.223_372_036_854_776e18 {
        Ok(Value::Int(x as i64))
    } else {
        Ok(Value::Float(x))
    }
}

fn is_odd_integer(x: f64) -> bool {
    x.is_finite() && x.fract() == 0.0 && (x / 2.0).fract() != 0.0
}

/// What `x ** y` gives in CPython: a float, a complex (as its formatted
/// status text), or an exception.
enum Pow {
    Real(f64),
    Complex(f64, f64),
}

/// CPython's `float_pow`, case for case.
fn py_pow(iv: f64, iw: f64) -> Result<Pow, String> {
    if iw == 0.0 {
        return Ok(Pow::Real(1.0));
    }
    if iv.is_nan() {
        return Ok(Pow::Real(iv));
    }
    if iw.is_nan() {
        return Ok(Pow::Real(if iv == 1.0 { 1.0 } else { iw }));
    }
    if iw.is_infinite() {
        let a = iv.abs();
        return Ok(Pow::Real(if a == 1.0 {
            1.0
        } else if (iw > 0.0) == (a > 1.0) {
            iw.abs()
        } else {
            0.0
        }));
    }
    if iv.is_infinite() {
        let odd = is_odd_integer(iw);
        return Ok(Pow::Real(if iw > 0.0 {
            if odd {
                iv
            } else {
                iv.abs()
            }
        } else if odd {
            0f64.copysign(iv)
        } else {
            0.0
        }));
    }
    if iv == 0.0 {
        if iw < 0.0 {
            return Err("0.0 cannot be raised to a negative power".into());
        }
        return Ok(Pow::Real(if is_odd_integer(iw) { iv } else { 0.0 }));
    }
    let mut negate = false;
    let mut base = iv;
    if iv < 0.0 {
        if iw != iw.floor() {
            // Complex: |v|**w * e^(i*pi*w), as complex_pow computes it.
            let len = iv.abs().powf(iw);
            if len.is_infinite() {
                return Err("complex exponentiation".into());
            }
            let at = iw * std::f64::consts::PI;
            return Ok(Pow::Complex(len * at.cos(), len * at.sin()));
        }
        base = -iv;
        negate = is_odd_integer(iw);
    }
    if base == 1.0 {
        return Ok(Pow::Real(if negate { -1.0 } else { 1.0 }));
    }
    let mut ix = base.powf(iw);
    if negate {
        ix = -ix;
    }
    if ix.is_infinite() {
        return Err(format!("(34, '{ERANGE_TEXT}')").into());
    }
    Ok(Pow::Real(ix))
}

/// `strerror(ERANGE)` as CPython's `OverflowError` spells it: the text comes
/// from the platform's C library, so Python's status differs by platform.
#[cfg(all(target_os = "linux", not(target_env = "musl")))]
const ERANGE_TEXT: &str = "Numerical result out of range"; // glibc
#[cfg(all(target_os = "linux", target_env = "musl"))]
const ERANGE_TEXT: &str = "Result not representable"; // musl
#[cfg(not(target_os = "linux"))]
const ERANGE_TEXT: &str = "Result too large"; // MSVC CRT, macOS/BSD libc

/// CPython's `float_rem`.
fn py_mod(vx: f64, wx: f64) -> f64 {
    let mut m = vx % wx;
    if m != 0.0 {
        if (wx < 0.0) != (m < 0.0) {
            m += wx;
        }
    } else {
        m = 0f64.copysign(wx);
    }
    m
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// One binary operation; `Err` is the message the Python node shows.
/// `Ok(Err(text))` is a complex result: its status text.
fn binary(op: &str, a: f64, b: f64) -> Result<Result<Value, String>, String> {
    let f = Value::Float;
    Ok(Ok(match op {
        "Add (A + B)" => f(a + b),
        "Subtract (A - B)" => f(a - b),
        "Multiply (A * B)" => f(a * b),
        "True Divide (A / B)" => f(if b != 0.0 { a / b } else { f64::INFINITY }),
        "Floor Divide (A // B)" => {
            if b != 0.0 {
                int_result((a / b).floor())?
            } else {
                f(f64::NAN)
            }
        }
        "Modulo (A % B)" => f(if b != 0.0 { py_mod(a, b) } else { f64::NAN }),
        "Power (A ** B)" => {
            if a == 0.0 && b < 0.0 {
                f(f64::INFINITY)
            } else {
                match py_pow(a, b)? {
                    Pow::Real(x) => f(x),
                    Pow::Complex(re, im) => {
                        let sign = if im < 0.0 || (im == 0.0 && im.is_sign_negative()) { "-" } else { "+" };
                        return Ok(Err(format!("{}{}{}j", py_f6(re), sign, py_f6(im.abs()))));
                    }
                }
            }
        }
        "Minimum" => f(if b < a { b } else { a }),
        "Maximum" => f(if b > a { b } else { a }),
        "Arctan2 (y=A, x=B)" => f(a.atan2(b)),
        "Hypot" => f(a.hypot(b)),
        "Copysign" => f(a.copysign(b)),
        "Fmod" => {
            if b == 0.0 {
                f(f64::NAN)
            } else if a.is_infinite() && !b.is_nan() {
                return Err(DOMAIN.into());
            } else {
                f(a % b)
            }
        }
        "GCD (int)" => {
            let (x, y) = py_int_pair(a, b)?;
            Value::Int(gcd(x, y) as i64)
        }
        "LCM (int)" => {
            let (x, y) = py_int_pair(a, b)?;
            if x == 0 || y == 0 {
                Value::Int(0)
            } else {
                let l = (x / gcd(x, y) * y).abs();
                Value::Int(i64::try_from(l).map_err(|_| "integer too large for the native kernel")?)
            }
        }
        other => return Err(format!("Unknown operation: {other}")),
    }))
}

fn unary(op: &str, x: f64) -> Result<Value, String> {
    let f = |v: f64| Ok(Value::Float(v));
    let finite_in = |r: f64, err: &str| -> Result<Value, String> {
        if x.is_finite() && r.is_infinite() {
            Err(err.into())
        } else {
            Ok(Value::Float(r))
        }
    };
    match op {
        "Sin" | "Cos" | "Tan" => {
            if x.is_infinite() {
                return Err(DOMAIN.into());
            }
            f(match op {
                "Sin" => x.sin(),
                "Cos" => x.cos(),
                _ => x.tan(),
            })
        }
        "Asin" | "Acos" => {
            if x.abs() > 1.0 {
                return Err(DOMAIN.into());
            }
            f(if op == "Asin" { x.asin() } else { x.acos() })
        }
        "Atan" => f(x.atan()),
        "Sinh" => finite_in(x.sinh(), RANGE),
        "Cosh" => finite_in(x.cosh(), RANGE),
        "Tanh" => f(x.tanh()),
        "Exp" => finite_in(x.exp(), RANGE),
        "Exp2" => finite_in(x.exp2(), RANGE),
        "Log" | "Log2" | "Log10" => {
            if x <= 0.0 {
                return Err(DOMAIN.into());
            }
            f(match op {
                "Log" => x.ln(),
                "Log2" => x.log2(),
                _ => x.log10(),
            })
        }
        "Sqrt" => {
            if x < 0.0 {
                return Err(DOMAIN.into());
            }
            f(x.sqrt())
        }
        "Abs" => f(x.abs()),
        "Ceil" => int_result(x.ceil()),
        "Floor" => int_result(x.floor()),
        "Trunc" => int_result(x.trunc()),
        "Round" => int_result(x.round_ties_even()),
        // The node passes float(val), which math.factorial refuses.
        "Factorial" => Err("'float' object cannot be interpreted as an integer".into()),
        other => Err(format!("Unknown operation: {other}")),
    }
}

/// `PythonArithmeticNode.compute`.
pub struct Arithmetic;

impl Kernel for Arithmetic {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let done = |v: Value| Ok(KernelOutput::Map(ValueMap::from([("result".to_string(), v)])));
        if ctx.is_cancelled() {
            return done(Value::Float(0.0));
        }
        let a = inputs.get("A").cloned().unwrap_or_default();
        let b = inputs.get("B").cloned().unwrap_or_default();
        if a.is_none() || b.is_none() {
            ctx.display("status", "Waiting for input");
            return done(Value::Float(0.0));
        }
        let op = match inputs.get("op") {
            Some(v) => v.clone(),
            None => Value::str(ARITHMETIC_OPS[0]),
        };
        let outcome = (|| -> Result<Result<Value, String>, String> {
            let name = match &op {
                Value::Str(s) if ARITHMETIC_OPS.contains(&&**s) => s.to_string(),
                other => return Err(format!("Unknown operation: {}", py_str(other))),
            };
            binary(&name, py_float(&a)?, py_float(&b)?)
        })();
        match outcome {
            Ok(Ok(res)) => {
                if ctx.is_cancelled() {
                    return done(Value::Float(0.0));
                }
                ctx.display("status", format!("Result: {}", py_f6_value(&res)));
                done(res)
            }
            Ok(Err(complex_text)) => {
                ctx.display("status", format!("Result: {complex_text}"));
                done(Value::Float(f64::NAN))
            }
            Err(message) => {
                ctx.display("status", format!("Error: {message}"));
                done(Value::Float(0.0))
            }
        }
    }
}

/// `PythonUnaryMathNode.compute`.
pub struct UnaryMath;

impl Kernel for UnaryMath {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let done = |v: Value| Ok(KernelOutput::Map(ValueMap::from([("result".to_string(), v)])));
        if ctx.is_cancelled() {
            return done(Value::Float(0.0));
        }
        let val = inputs.get("val").cloned().unwrap_or_default();
        if val.is_none() {
            ctx.display("status", "Waiting for input");
            return done(Value::Float(0.0));
        }
        let op = inputs.get("op").cloned().unwrap_or_else(|| Value::str(UNARY_OPS[0]));
        let outcome = (|| -> Result<Value, String> {
            let name = match &op {
                Value::Str(s) if UNARY_OPS.contains(&&**s) => s.to_string(),
                other => return Err(format!("Unknown operation: {}", py_str(other))),
            };
            unary(&name, py_float(&val)?)
        })();
        match outcome {
            Ok(res) => {
                if ctx.is_cancelled() {
                    return done(Value::Float(0.0));
                }
                ctx.display("status", format!("Result: {}", py_f6_value(&res)));
                done(res)
            }
            Err(message) => {
                ctx.display("status", format!("Error: {message}"));
                done(Value::Float(0.0))
            }
        }
    }
}

fn port(name: &str, datatype: &str) -> PortDecl {
    PortDecl { name: name.into(), datatype: datatype.into(), description: String::new() }
}

fn choice_control(name: &str, label: &str, ops: &[&str]) -> ControlDecl {
    ControlDecl {
        kind: "choice".into(),
        name: Some(name.into()),
        label: Some(label.into()),
        description: Some(String::new()),
        role: Some("INTERNAL".into()),
        datatype: Some("string".into()),
        persisted: Some(true),
        default: Some(json!(ops[0])),
        options: Some(
            ops.iter()
                .map(|s| OptionDecl { label: (*s).into(), value: json!(s), children: Vec::new() })
                .collect(),
        ),
        option_pairs: Some(vec![false; ops.len()]),
        debounce_ms: Some(0),
        ..Default::default()
    }
}

fn native_decl(
    kind_name: &str,
    catalog_kind: &str,
    meta: Meta,
    inputs: Vec<PortDecl>,
    outputs: Vec<PortDecl>,
    controls: Vec<ControlDecl>,
) -> Declaration {
    Declaration {
        format: FORMAT.into(),
        kind: kind_name.into(),
        module: catalog_kind.into(),
        language: "rust".into(),
        provider: "native".into(),
        source: "native".into(),
        meta,
        execution: "native".into(),
        inputs,
        outputs,
        controls,
        native_kernel: Some(catalog_kind.into()),
        ..Default::default()
    }
}

pub fn entries() -> Vec<Entry> {
    vec![
        Entry::new(
            "weave.math.arithmetic",
            native_decl(
                "PythonArithmeticNode",
                "weave.math.arithmetic",
                Meta {
                    name: Some("Float Arithmetic".into()),
                    title: Some("Float Arithmetic".into()),
                    class: Some("Basic".into()),
                    subclass: Some("Math".into()),
                    description: Some("Element-wise arithmetic on two scalar floats".into()),
                    tags: vec![
                        "python".into(),
                        "math".into(),
                        "arithmetic".into(),
                        "float".into(),
                        "scalar".into(),
                    ],
                    icon: Some("math-symbols".into()),
                    ..Default::default()
                },
                vec![port("A", "float"), port("B", "float")],
                vec![port("result", "float")],
                vec![
                    choice_control("op", "Op", ARITHMETIC_OPS),
                    ControlDecl { kind: "separator".into(), ..Default::default() },
                    ControlDecl {
                        kind: "float".into(),
                        name: Some("B".into()),
                        label: Some("Scalar B".into()),
                        description: Some(String::new()),
                        role: Some("BIDIRECTIONAL".into()),
                        datatype: Some("float".into()),
                        persisted: Some(true),
                        default: Some(json!(1.0)),
                        minimum: Some(-1e12),
                        maximum: Some(1e12),
                        step: Some(1.0),
                        decimals: Some(6),
                        suffix: Some(String::new()),
                        debounce_ms: Some(0),
                        ..Default::default()
                    },
                    ControlDecl { kind: "separator".into(), ..Default::default() },
                    ControlDecl {
                        kind: "display".into(),
                        name: Some("status".into()),
                        label: None,
                        description: Some(String::new()),
                        role: Some("DISPLAY".into()),
                        datatype: Some("string".into()),
                        persisted: Some(false),
                        default: Some(json!("Waiting for input")),
                        muted: Some(true),
                        ..Default::default()
                    },
                ],
            ),
            || Box::new(Arithmetic),
        ),
        Entry::new(
            "weave.math.unary",
            native_decl(
                "PythonUnaryMathNode",
                "weave.math.unary",
                Meta {
                    name: Some("Float Unary Math".into()),
                    title: Some("Python Unary Math".into()),
                    class: Some("Basic".into()),
                    subclass: Some("Math".into()),
                    description: Some("Trig, Exp, Log, and rounding operations on scalar floats".into()),
                    tags: vec![
                        "python".into(),
                        "math".into(),
                        "unary".into(),
                        "trig".into(),
                        "exp".into(),
                        "log".into(),
                        "scalar".into(),
                    ],
                    icon: Some("math-cos".into()),
                    ..Default::default()
                },
                vec![port("val", "float")],
                vec![port("result", "float")],
                vec![
                    choice_control("op", "Op", UNARY_OPS),
                    ControlDecl { kind: "separator".into(), ..Default::default() },
                    ControlDecl {
                        kind: "display".into(),
                        name: Some("status".into()),
                        label: None,
                        description: Some(String::new()),
                        role: Some("DISPLAY".into()),
                        datatype: Some("string".into()),
                        persisted: Some(false),
                        default: Some(json!("Waiting for input")),
                        muted: Some(true),
                        ..Default::default()
                    },
                ],
            ),
            || Box::new(UnaryMath),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpython_float_rules() {
        assert_eq!(py_mod(-3.0, f64::INFINITY), f64::INFINITY);
        assert_eq!(py_mod(3.0, -2.0), -1.0);
        assert!(py_pow(10.0, 400.0).is_err());
        assert!(matches!(py_pow(-2.0, 3.0), Ok(Pow::Real(x)) if x == -8.0));
        assert!(matches!(py_pow(f64::NEG_INFINITY, 0.5), Ok(Pow::Real(x)) if x == f64::INFINITY));
        assert_eq!(binary("Power (A ** B)", -8.0, 1.0 / 3.0).unwrap().unwrap_err(), "1.000000+1.732051j");
        assert_eq!(unary("Round", 2.5).unwrap(), Value::Int(2));
        assert_eq!(unary("Log", 0.0).unwrap_err(), DOMAIN);
        assert_eq!(py_f6(-0.0), "-0.000000");
    }
}

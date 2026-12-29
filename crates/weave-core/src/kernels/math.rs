// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Scalar arithmetic and math function kernels (`ScalarMath`, `ScalarFunction`).
//!
//! Integer arithmetic stays exact in 64 bits (`i64`):
//!
//! - When both inputs are integers (booleans count as `0` or `1`),
//!   `add`, `subtract`, `multiply`, `floor_divide`, `modulo`, `minimum`,
//!   `maximum`, `gcd`, `lcm`, and `power` with an exponent of zero or more
//!   return an exact `Value::Int`.
//! - `true_divide` always returns a `Value::Float`.
//! - Floor division and modulo round toward negative infinity and take the
//!   sign of the divisor.
//! - If either input is a float, the result is a float (for `minimum` and
//!   `maximum`, the winner's value as a float).
//! - When `ScalarMath.B` is **not** wired and its value comes from the
//!   node's own float field, a whole number with `|B| <= 2^53` takes the
//!   type of `A`; larger or fractional values stay float. A wired `B`
//!   always keeps its own type (even `2.0`).
//! - `ScalarFunction` keeps an integer input exact for `abs`, `floor`,
//!   `ceil`, `trunc`, `round`, and `factorial`.
//! - Integer results that do not fit into `i64` fail with a node error
//!   instead of wrapping or switching to float.
//! - Division by zero, negative or fractional-power domain errors, float
//!   overflow, non-numeric text, and unknown operations all return
//!   `Err(KernelError)` with plain-English messages. `NaN` and infinity
//!   coming in through an input pass through by the usual float rules.

use serde_json::json;

use crate::declaration::{ControlDecl, Meta, OptionDecl, PortDecl};
use crate::kernels::{Entry, native_decl};
use crate::node::{Context, Kernel, KernelError, KernelOutput};
use crate::value::{Value, ValueMap};

/// Stable choice tokens for `ScalarMath.op`, with their display
/// labels in `ARITHMETIC_LABELS` order.
pub const ARITHMETIC_OPS: &[&str] = &[
    "add",
    "subtract",
    "multiply",
    "true_divide",
    "floor_divide",
    "modulo",
    "power",
    "minimum",
    "maximum",
    "arctan2",
    "hypot",
    "copysign",
    "fmod",
    "gcd",
    "lcm",
];

const ARITHMETIC_LABELS: &[&str] = &[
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
    "GCD (integer)",
    "LCM (integer)",
];

/// Stable choice tokens for `ScalarFunction.op`, with their display
/// labels in `UNARY_LABELS` order.
pub const UNARY_OPS: &[&str] = &[
    "sin",
    "cos",
    "tan",
    "arcsin",
    "arccos",
    "arctan",
    "sinh",
    "cosh",
    "tanh",
    "exp",
    "exp2",
    "log",
    "log2",
    "log10",
    "sqrt",
    "abs",
    "ceil",
    "floor",
    "trunc",
    "round",
    "factorial",
];

const UNARY_LABELS: &[&str] = &[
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

const OVERFLOW_I64: &str = "The result does not fit into a 64-bit integer";
const DIV_ZERO: &str = "Cannot divide by zero";
const NEG_ZERO_POW: &str = "Zero cannot be raised to a negative power";
const NEG_FRAC_POW: &str = "A negative number cannot be raised to a fractional power";
const FLOAT_OVERFLOW: &str = "The result is too large for a floating-point number";
/// `2^63`, the exact exclusive upper bound of `i64` (and `-I64_BOUND` is `i64::MIN`).
const I64_BOUND: f64 = 9_223_372_036_854_775_808.0;
/// `2^53`, the largest integer magnitude where every integer is exact in `f64`.
const EXACT_F64_INT_MAX: f64 = 9_007_199_254_740_992.0;

/// Format a float with six decimal places (`nan`, `inf`, `-inf` for non-finite values).
pub fn py_f6(x: f64) -> String {
    if x.is_nan() {
        "nan".into()
    } else if x.is_infinite() {
        if x > 0.0 { "inf".into() } else { "-inf".into() }
    } else {
        format!("{x:.6}")
    }
}

fn format_result(v: &Value) -> String {
    match v {
        Value::Int(i) => i.to_string(),
        Value::Float(f) => py_f6(*f),
        other => py_f6(other.as_f64().unwrap_or(f64::NAN)),
    }
}

fn value_text(v: &Value) -> String {
    match v {
        Value::None => "None".into(),
        Value::Str(s) => s.to_string(),
        Value::Bool(b) => {
            if *b {
                "true".into()
            } else {
                "false".into()
            }
        }
        Value::Int(i) => i.to_string(),
        Value::Float(f) => format!("{f:?}"),
        other => format!("<{}>", other.kind()),
    }
}

fn type_article(name: &str) -> String {
    let article = match name.chars().next().map(|c| c.to_ascii_lowercase()) {
        Some('a' | 'e' | 'i' | 'o' | 'u') => "an",
        _ => "a",
    };
    format!("{article} {name}")
}

fn plain_type_with_article(v: &Value) -> String {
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
            if o.as_table().is_some() {
                "a table".into()
            } else {
                type_article(&o.type_name())
            }
        }
    }
}

/// Parse a value as a floating-point number (kept for callers such as `weave-stdlib`).
pub fn py_float(v: &Value) -> Result<f64, String> {
    match v {
        Value::Float(f) => Ok(*f),
        Value::Int(i) => Ok(*i as f64),
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Opaque(_) => match v.native() {
            Value::Opaque(o) => Err(format!("Value must be a number, got {}.", type_article(&o.type_name()))),
            native => py_float(&native),
        },
        Value::Str(s) => s
            .trim()
            .replace('_', "")
            .parse::<f64>()
            .map_err(|_| format!("Value must be a number, got '{s}'.")),
        other => Err(format!("Value must be a number, got {}.", plain_type_with_article(other))),
    }
}

#[derive(Clone, Copy, Debug)]
enum Number {
    Int(i64),
    Float(f64),
}

impl Number {
    fn as_f64(self) -> f64 {
        match self {
            Number::Int(i) => i as f64,
            Number::Float(f) => f,
        }
    }
}

fn is_int_literal(s: &str) -> bool {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// Parse a scalar input, keeping exact 64-bit integers intact (booleans count as 0 or 1).
fn parse_number(v: &Value) -> Result<Number, String> {
    match v {
        Value::Int(i) => Ok(Number::Int(*i)),
        Value::Bool(b) => Ok(Number::Int(i64::from(*b))),
        Value::Float(f) => Ok(Number::Float(*f)),
        Value::Opaque(_) => match v.native() {
            Value::Opaque(o) => {
                Err(format!("Expected a number, got {}", plain_type_with_article(&Value::Opaque(o))))
            }
            native => parse_number(&native),
        },
        Value::Str(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err(format!("Not a number: '{s}'"));
            }
            let clean = if trimmed.contains('_') {
                if trimmed.starts_with('_') || trimmed.ends_with('_') || trimmed.contains("__") {
                    return Err(format!("Not a number: '{s}'"));
                }
                trimmed.replace('_', "")
            } else {
                trimmed.to_string()
            };
            if is_int_literal(&clean) {
                return clean.parse::<i64>().map(Number::Int).map_err(|_| OVERFLOW_I64.into());
            }
            clean.parse::<f64>().map(Number::Float).map_err(|_| format!("Not a number: '{s}'"))
        }
        other => Err(format!("Expected a number, got {}", plain_type_with_article(other))),
    }
}

/// Resolve `B`, applying the unwired-field rule: when `B` is not wired and
/// `A` is an integer, a whole number in `B` with `|B| <= 2^53` becomes an integer.
fn resolve_b(a: Number, raw_b: &Value, b_wired: bool) -> Result<Number, String> {
    let b = parse_number(raw_b)?;
    if !b_wired
        && matches!(a, Number::Int(_))
        && let Number::Float(bf) = b
        && bf.is_finite()
        && bf.fract() == 0.0
        && bf.abs() <= EXACT_F64_INT_MAX
    {
        return Ok(Number::Int(bf as i64));
    }
    Ok(b)
}

fn float_to_int_arg(x: f64, op_name: &str) -> Result<i64, String> {
    if !x.is_finite() || x.fract() != 0.0 {
        return Err(format!("{op_name} needs whole numbers"));
    }
    if !(-I64_BOUND..I64_BOUND).contains(&x) {
        return Err(OVERFLOW_I64.into());
    }
    Ok(x as i64)
}

/// Convert an integral float to `Value::Int` when `i64` holds it exactly;
/// otherwise keep it as `Value::Float` (including NaN, infinity, and huge floats).
fn int_result(x: f64) -> Value {
    if x.is_finite() && (-I64_BOUND..I64_BOUND).contains(&x) { Value::Int(x as i64) } else { Value::Float(x) }
}

fn is_odd_integer(x: f64) -> bool {
    x.is_finite() && x.fract() == 0.0 && (x / 2.0).fract() != 0.0
}

fn floor_div_i64(a: i64, b: i64) -> Result<i64, String> {
    if b == 0 {
        return Err(DIV_ZERO.into());
    }
    if a == i64::MIN && b == -1 {
        return Err(OVERFLOW_I64.into());
    }
    let q = a / b;
    let r = a % b;
    Ok(if r != 0 && (r < 0) != (b < 0) { q - 1 } else { q })
}

fn mod_i64(a: i64, b: i64) -> Result<i64, String> {
    if b == 0 {
        return Err(DIV_ZERO.into());
    }
    if a == i64::MIN && b == -1 {
        return Ok(0);
    }
    let r = a % b;
    Ok(if r != 0 && (r < 0) != (b < 0) { r + b } else { r })
}

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn gcd_i64(a: i64, b: i64) -> Result<i64, String> {
    let g = gcd_u64(a.unsigned_abs(), b.unsigned_abs());
    i64::try_from(g).map_err(|_| OVERFLOW_I64.into())
}

fn lcm_i64(a: i64, b: i64) -> Result<i64, String> {
    if a == 0 || b == 0 {
        return Ok(0);
    }
    let ga = a.unsigned_abs();
    let gb = b.unsigned_abs();
    let g = gcd_u64(ga, gb);
    let l = u128::from(ga / g) * u128::from(gb);
    i64::try_from(l).map_err(|_| OVERFLOW_I64.into())
}

fn pow_i64(a: i64, b: i64) -> Result<Value, String> {
    if b == 0 {
        return Ok(Value::Int(1));
    }
    if b > 0 {
        return match a {
            0 => Ok(Value::Int(0)),
            1 => Ok(Value::Int(1)),
            -1 => Ok(Value::Int(if b & 1 == 0 { 1 } else { -1 })),
            _ => {
                let exp = u32::try_from(b).map_err(|_| OVERFLOW_I64.to_string())?;
                a.checked_pow(exp).map(Value::Int).ok_or_else(|| OVERFLOW_I64.to_string())
            }
        };
    }
    if a == 0 {
        return Err(NEG_ZERO_POW.into());
    }
    if a == 1 {
        return Ok(Value::Float(1.0));
    }
    if a == -1 {
        return Ok(Value::Float(if b & 1 == 0 { 1.0 } else { -1.0 }));
    }
    float_pow(a as f64, b as f64).map(Value::Float)
}

fn float_pow(base: f64, exp: f64) -> Result<f64, String> {
    if exp == 0.0 {
        return Ok(1.0);
    }
    if base.is_nan() {
        return Ok(base);
    }
    if exp.is_nan() {
        return Ok(if base == 1.0 { 1.0 } else { exp });
    }
    if exp.is_infinite() {
        let a = base.abs();
        return Ok(if a == 1.0 {
            1.0
        } else if (exp > 0.0) == (a > 1.0) {
            exp.abs()
        } else {
            0.0
        });
    }
    if base.is_infinite() {
        let odd = is_odd_integer(exp);
        return Ok(if exp > 0.0 {
            if odd { base } else { base.abs() }
        } else if odd {
            0.0_f64.copysign(base)
        } else {
            0.0
        });
    }
    if base == 0.0 {
        if exp < 0.0 {
            return Err(NEG_ZERO_POW.into());
        }
        return Ok(if is_odd_integer(exp) { base } else { 0.0 });
    }
    let mut negate = false;
    let mut abs_base = base;
    if base < 0.0 {
        if exp != exp.floor() {
            return Err(NEG_FRAC_POW.into());
        }
        abs_base = -base;
        negate = is_odd_integer(exp);
    }
    if abs_base == 1.0 {
        return Ok(if negate { -1.0 } else { 1.0 });
    }
    let mut result = abs_base.powf(exp);
    if negate {
        result = -result;
    }
    if result.is_infinite() {
        return Err(FLOAT_OVERFLOW.into());
    }
    Ok(result)
}

/// Remainder with the sign of the divisor.
fn float_mod(a: f64, b: f64) -> f64 {
    let mut m = a % b;
    if m != 0.0 {
        if (b < 0.0) != (m < 0.0) {
            m += b;
        }
    } else {
        m = 0.0_f64.copysign(b);
    }
    m
}

fn binary(op: &str, a: Number, b: Number) -> Result<Value, String> {
    if let (Number::Int(x), Number::Int(y)) = (a, b) {
        return match op {
            "add" => x.checked_add(y).map(Value::Int).ok_or_else(|| OVERFLOW_I64.into()),
            "subtract" => x.checked_sub(y).map(Value::Int).ok_or_else(|| OVERFLOW_I64.into()),
            "multiply" => x.checked_mul(y).map(Value::Int).ok_or_else(|| OVERFLOW_I64.into()),
            "true_divide" => {
                if y == 0 {
                    Err(DIV_ZERO.into())
                } else {
                    Ok(Value::Float((x as f64) / (y as f64)))
                }
            }
            "floor_divide" => floor_div_i64(x, y).map(Value::Int),
            "modulo" => mod_i64(x, y).map(Value::Int),
            "power" => pow_i64(x, y),
            "minimum" => Ok(Value::Int(x.min(y))),
            "maximum" => Ok(Value::Int(x.max(y))),
            "gcd" => gcd_i64(x, y).map(Value::Int),
            "lcm" => lcm_i64(x, y).map(Value::Int),
            "arctan2" => Ok(Value::Float((x as f64).atan2(y as f64))),
            "hypot" => Ok(Value::Float((x as f64).hypot(y as f64))),
            "copysign" => Ok(Value::Float((x as f64).copysign(y as f64))),
            "fmod" => {
                if y == 0 {
                    Err(DIV_ZERO.into())
                } else {
                    Ok(Value::Float((x as f64) % (y as f64)))
                }
            }
            other => Err(format!("Unknown operation: {other}")),
        };
    }
    let (x, y) = (a.as_f64(), b.as_f64());
    match op {
        "add" => Ok(Value::Float(x + y)),
        "subtract" => Ok(Value::Float(x - y)),
        "multiply" => Ok(Value::Float(x * y)),
        "true_divide" => {
            if y == 0.0 {
                Err(DIV_ZERO.into())
            } else {
                Ok(Value::Float(x / y))
            }
        }
        "floor_divide" => {
            if y == 0.0 {
                Err(DIV_ZERO.into())
            } else {
                Ok(Value::Float((x / y).floor()))
            }
        }
        "modulo" => {
            if y == 0.0 {
                Err(DIV_ZERO.into())
            } else {
                Ok(Value::Float(float_mod(x, y)))
            }
        }
        "power" => float_pow(x, y).map(Value::Float),
        "minimum" => Ok(Value::Float(if y < x { y } else { x })),
        "maximum" => Ok(Value::Float(if y > x { y } else { x })),
        "arctan2" => Ok(Value::Float(x.atan2(y))),
        "hypot" => Ok(Value::Float(x.hypot(y))),
        "copysign" => Ok(Value::Float(x.copysign(y))),
        "fmod" => {
            if y == 0.0 {
                Err(DIV_ZERO.into())
            } else {
                Ok(Value::Float(x % y))
            }
        }
        "gcd" => {
            let ix = float_to_int_arg(x, "GCD")?;
            let iy = float_to_int_arg(y, "GCD")?;
            gcd_i64(ix, iy).map(|g| Value::Float(g as f64))
        }
        "lcm" => {
            let ix = float_to_int_arg(x, "LCM")?;
            let iy = float_to_int_arg(y, "LCM")?;
            lcm_i64(ix, iy).map(|l| Value::Float(l as f64))
        }
        other => Err(format!("Unknown operation: {other}")),
    }
}

fn factorial_i64(n: i64) -> Result<i64, String> {
    if n < 0 {
        return Err("Factorial needs a whole number of zero or more".into());
    }
    if n > 20 {
        return Err(OVERFLOW_I64.into());
    }
    let mut acc: i64 = 1;
    for k in 2..=n {
        acc = acc.checked_mul(k).ok_or_else(|| OVERFLOW_I64.to_string())?;
    }
    Ok(acc)
}

fn unary(op: &str, v: Number) -> Result<Value, String> {
    if let Number::Int(n) = v {
        match op {
            "abs" => return n.checked_abs().map(Value::Int).ok_or_else(|| OVERFLOW_I64.into()),
            "ceil" | "floor" | "trunc" | "round" => return Ok(Value::Int(n)),
            "factorial" => return factorial_i64(n).map(Value::Int),
            _ => {}
        }
    }
    let x = v.as_f64();
    let finite_in = |r: f64| -> Result<Value, String> {
        if x.is_finite() && r.is_infinite() { Err(FLOAT_OVERFLOW.into()) } else { Ok(Value::Float(r)) }
    };
    match op {
        "sin" => Ok(Value::Float(x.sin())),
        "cos" => Ok(Value::Float(x.cos())),
        "tan" => Ok(Value::Float(x.tan())),
        "arcsin" => {
            if x.abs() > 1.0 {
                Err("Arcsine needs a number between -1 and 1".into())
            } else {
                Ok(Value::Float(x.asin()))
            }
        }
        "arccos" => {
            if x.abs() > 1.0 {
                Err("Arccosine needs a number between -1 and 1".into())
            } else {
                Ok(Value::Float(x.acos()))
            }
        }
        "arctan" => Ok(Value::Float(x.atan())),
        "sinh" => finite_in(x.sinh()),
        "cosh" => finite_in(x.cosh()),
        "tanh" => Ok(Value::Float(x.tanh())),
        "exp" => finite_in(x.exp()),
        "exp2" => finite_in(x.exp2()),
        "log" => {
            if x <= 0.0 {
                Err("Logarithm needs a number above zero".into())
            } else {
                Ok(Value::Float(x.ln()))
            }
        }
        "log2" => {
            if x <= 0.0 {
                Err("Base-2 logarithm needs a number above zero".into())
            } else {
                Ok(Value::Float(x.log2()))
            }
        }
        "log10" => {
            if x <= 0.0 {
                Err("Base-10 logarithm needs a number above zero".into())
            } else {
                Ok(Value::Float(x.log10()))
            }
        }
        "sqrt" => {
            if x < 0.0 {
                Err("Square root needs a number of zero or more".into())
            } else {
                Ok(Value::Float(x.sqrt()))
            }
        }
        "abs" => Ok(Value::Float(x.abs())),
        "ceil" => Ok(int_result(x.ceil())),
        "floor" => Ok(int_result(x.floor())),
        "trunc" => Ok(int_result(x.trunc())),
        "round" => Ok(int_result(x.round_ties_even())),
        "factorial" => Err("Factorial needs an integer".into()),
        other => Err(format!("Unknown operation: {other}")),
    }
}

/// `ScalarMath.compute`.
pub struct Arithmetic;

impl Kernel for Arithmetic {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let done = |v: Value| Ok(KernelOutput::Map(ValueMap::from([("result".to_string(), v)])));
        if ctx.is_cancelled() {
            return Err(KernelError::cancelled("Cancelled"));
        }
        let a = inputs.get("A").cloned().unwrap_or_default();
        let b = inputs.get("B").cloned().unwrap_or_default();
        if a.is_none() || b.is_none() {
            ctx.display("status", "Waiting for input");
            return done(Value::None);
        }
        let op = inputs.get("op").cloned().unwrap_or_else(|| Value::str(ARITHMETIC_OPS[0]));
        let b_wired = ctx.is_input_wired("B");
        let outcome = (|| -> Result<Value, String> {
            let name = match &op {
                Value::Str(s) if ARITHMETIC_OPS.contains(&&**s) => s.to_string(),
                other => return Err(format!("Unknown operation: {}", value_text(other))),
            };
            let na = parse_number(&a)?;
            let nb = resolve_b(na, &b, b_wired)?;
            binary(&name, na, nb)
        })();
        match outcome {
            Ok(res) => {
                if ctx.is_cancelled() {
                    return Err(KernelError::cancelled("Cancelled"));
                }
                ctx.display("status", format!("Result: {}", format_result(&res)));
                done(res)
            }
            Err(message) => Err(KernelError::new(message)),
        }
    }
}

/// `ScalarFunction.compute`.
pub struct UnaryMath;

impl Kernel for UnaryMath {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let done = |v: Value| Ok(KernelOutput::Map(ValueMap::from([("result".to_string(), v)])));
        if ctx.is_cancelled() {
            return Err(KernelError::cancelled("Cancelled"));
        }
        let val = inputs.get("val").cloned().unwrap_or_default();
        if val.is_none() {
            ctx.display("status", "Waiting for input");
            return done(Value::None);
        }
        let op = inputs.get("op").cloned().unwrap_or_else(|| Value::str(UNARY_OPS[0]));
        let outcome = (|| -> Result<Value, String> {
            let name = match &op {
                Value::Str(s) if UNARY_OPS.contains(&&**s) => s.to_string(),
                other => return Err(format!("Unknown operation: {}", value_text(other))),
            };
            unary(&name, parse_number(&val)?)
        })();
        match outcome {
            Ok(res) => {
                if ctx.is_cancelled() {
                    return Err(KernelError::cancelled("Cancelled"));
                }
                ctx.display("status", format!("Result: {}", format_result(&res)));
                done(res)
            }
            Err(message) => Err(KernelError::new(message)),
        }
    }
}

fn port(name: &str, datatype: &str, description: &str) -> PortDecl {
    PortDecl {
        name: name.into(),
        datatype: datatype.into(),
        description: description.into(),
        ..Default::default()
    }
}

fn choice_control(name: &str, label: &str, description: &str, ops: &[&str], labels: &[&str]) -> ControlDecl {
    ControlDecl {
        kind: "choice".into(),
        name: Some(name.into()),
        label: Some(label.into()),
        description: Some(description.into()),
        role: Some("INTERNAL".into()),
        datatype: Some("string".into()),
        persisted: Some(true),
        default: Some(json!(ops[0])),
        options: Some(
            ops.iter()
                .zip(labels)
                .map(|(token, text)| OptionDecl {
                    label: (*text).into(),
                    value: json!(token),
                    ..Default::default()
                })
                .collect(),
        ),
        debounce_ms: Some(0),
        ..Default::default()
    }
}

pub fn entries() -> Vec<Entry> {
    let mut math_decl = native_decl(
        "ScalarMath",
        "weave.math.arithmetic",
        Meta {
            name: Some("Math".into()),
            title: Some("Math".into()),
            class: Some("Math".into()),
            subclass: Some("Scalar".into()),
            description: Some("Arithmetic on two scalar numbers, keeping 64-bit integers exact".into()),
            tags: vec![
                "math".into(),
                "arithmetic".into(),
                "integer".into(),
                "float".into(),
                "number".into(),
                "scalar".into(),
            ],
            icon: Some("math-symbols".into()),
            ..Default::default()
        },
        vec![
            port("A", "number", "First scalar number."),
            port("B", "number", "Second scalar number; falls back to the Scalar B control when unwired."),
        ],
        vec![port("result", "number", "Exact 64-bit integer when both inputs are integers (except true divide and negative exponents), otherwise a float.")],
        vec![
            choice_control("op", "Op", "Arithmetic operation to apply to A and B.", ARITHMETIC_OPS, ARITHMETIC_LABELS),
            ControlDecl { kind: "separator".into(), ..Default::default() },
            ControlDecl {
                kind: "float".into(),
                name: Some("B".into()),
                label: Some("Scalar B".into()),
                description: Some(
                    "Fallback value when B is not wired. When B is not wired and A is an integer, a whole number here up to 2^53 is treated as an integer; larger or fractional values use float math. A wired B always keeps its own type."
                        .into(),
                ),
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
                description: Some("Last computed result, or waiting status.".into()),
                role: Some("DISPLAY".into()),
                datatype: Some("string".into()),
                persisted: Some(false),
                default: Some(json!("Waiting for input")),
                muted: Some(true),
                ..Default::default()
            },
        ],
    );
    math_decl.state.api = 3;
    math_decl.examples = vec![
        json!({
            "title": "Add two integers",
            "inputs": {"A": 2, "B": 3},
            "params": {"op": "add"},
            "outputs": {"result": 5},
            "facts": {},
            "tolerance": 1e-9
        }),
        json!({
            "title": "Add past 2^53 exactly",
            "inputs": {"A": 9_007_199_254_740_993_i64, "B": 1},
            "params": {"op": "add"},
            "outputs": {"result": 9_007_199_254_740_994_i64},
            "facts": {},
            "tolerance": 1e-9
        }),
        json!({
            "title": "True divide returns a float",
            "inputs": {"A": 5, "B": 2},
            "params": {"op": "true_divide"},
            "outputs": {"result": 2.5},
            "facts": {},
            "tolerance": 1e-9
        }),
    ];

    let mut unary_decl = native_decl(
        "ScalarFunction",
        "weave.math.unary",
        Meta {
            name: Some("Math Function".into()),
            title: Some("Math Function".into()),
            class: Some("Math".into()),
            subclass: Some("Scalar".into()),
            description: Some(
                "Trig, exp, log, rounding, and factorial on a scalar number, keeping 64-bit integers exact"
                    .into(),
            ),
            tags: vec![
                "math".into(),
                "unary".into(),
                "trig".into(),
                "exp".into(),
                "log".into(),
                "integer".into(),
                "float".into(),
                "number".into(),
                "scalar".into(),
            ],
            icon: Some("math-cos".into()),
            ..Default::default()
        },
        vec![port("val", "number", "Input scalar number.")],
        vec![port("result", "number", "Result of the selected function.")],
        vec![
            choice_control("op", "Op", "Math function to apply to val.", UNARY_OPS, UNARY_LABELS),
            ControlDecl { kind: "separator".into(), ..Default::default() },
            ControlDecl {
                kind: "display".into(),
                name: Some("status".into()),
                label: None,
                description: Some("Last computed result, or waiting status.".into()),
                role: Some("DISPLAY".into()),
                datatype: Some("string".into()),
                persisted: Some(false),
                default: Some(json!("Waiting for input")),
                muted: Some(true),
                ..Default::default()
            },
        ],
    );
    unary_decl.state.api = 3;
    unary_decl.examples = vec![
        json!({
            "title": "Square root",
            "inputs": {"val": 9},
            "params": {"op": "sqrt"},
            "outputs": {"result": 3.0},
            "facts": {},
            "tolerance": 1e-9
        }),
        json!({
            "title": "Factorial of 20",
            "inputs": {"val": 20},
            "params": {"op": "factorial"},
            "outputs": {"result": 2_432_902_008_176_640_000_i64},
            "facts": {},
            "tolerance": 1e-9
        }),
        json!({
            "title": "Absolute value past 2^53",
            "inputs": {"val": -9_007_199_254_740_993_i64},
            "params": {"op": "abs"},
            "outputs": {"result": 9_007_199_254_740_993_i64},
            "facts": {},
            "tolerance": 1e-9
        }),
    ];

    vec![
        Entry::new("weave.math.arithmetic", math_decl, || Box::new(Arithmetic)),
        Entry::new("weave.math.unary", unary_decl, || Box::new(UnaryMath)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_int(v: Value, want: i64) {
        match v {
            Value::Int(got) => assert_eq!(got, want),
            other => panic!("expected Value::Int({want}), got {other:?}"),
        }
    }

    fn assert_float(v: Value, want: f64) {
        match v {
            Value::Float(got) => {
                if want.is_nan() {
                    assert!(got.is_nan(), "expected NaN, got {got}");
                } else {
                    assert_eq!(got.to_bits(), want.to_bits(), "expected {want:?}, got {got:?}");
                }
            }
            other => panic!("expected Value::Float({want:?}), got {other:?}"),
        }
    }

    #[test]
    fn exact_integer_arithmetic_and_boundaries() {
        let big = (1_i64 << 53) + 1; // 9007199254740993
        assert_int(binary("add", Number::Int(big), Number::Int(1)).unwrap(), big + 1);
        assert_int(binary("subtract", Number::Int(big), Number::Int(1)).unwrap(), big - 1);
        assert_int(binary("add", Number::Int(i64::MAX), Number::Int(0)).unwrap(), i64::MAX);
        assert_int(binary("subtract", Number::Int(i64::MIN), Number::Int(0)).unwrap(), i64::MIN);
        assert_int(binary("multiply", Number::Int(i64::MIN), Number::Int(1)).unwrap(), i64::MIN);
        assert_int(
            binary("multiply", Number::Int(3_037_000_499), Number::Int(3_037_000_499)).unwrap(),
            9_223_372_030_926_249_001,
        );
        assert_int(binary("power", Number::Int(-2), Number::Int(63)).unwrap(), i64::MIN);
        assert_int(binary("power", Number::Int(2), Number::Int(62)).unwrap(), 1_i64 << 62);
        assert_int(binary("power", Number::Int(1), Number::Int(i64::MAX)).unwrap(), 1);
        assert_int(binary("power", Number::Int(-1), Number::Int(i64::MAX)).unwrap(), -1);
        assert_int(binary("power", Number::Int(-1), Number::Int(i64::MAX - 1)).unwrap(), 1);
        assert_int(binary("power", Number::Int(0), Number::Int(0)).unwrap(), 1);
        assert_int(binary("power", Number::Int(0), Number::Int(5)).unwrap(), 0);
        assert_float(binary("power", Number::Int(2), Number::Int(-1)).unwrap(), 0.5);
        assert_float(binary("power", Number::Int(-2), Number::Int(-3)).unwrap(), -0.125);
        assert_float(binary("power", Number::Int(-1), Number::Int(-3)).unwrap(), -1.0);
        assert_float(binary("true_divide", Number::Int(4), Number::Int(2)).unwrap(), 2.0);
        assert_int(binary("minimum", Number::Int(big), Number::Int(big - 1)).unwrap(), big - 1);
        assert_int(binary("maximum", Number::Int(big), Number::Int(big - 1)).unwrap(), big);
        assert_int(binary("gcd", Number::Int(i64::MIN), Number::Int(2)).unwrap(), 2);
        assert_int(binary("gcd", Number::Int(0), Number::Int(0)).unwrap(), 0);
        assert_int(binary("lcm", Number::Int(0), Number::Int(i64::MIN)).unwrap(), 0);
        assert_int(binary("lcm", Number::Int(12), Number::Int(18)).unwrap(), 36);

        // Overflows error cleanly.
        assert_eq!(binary("add", Number::Int(i64::MAX), Number::Int(1)).unwrap_err(), OVERFLOW_I64);
        assert_eq!(binary("subtract", Number::Int(i64::MIN), Number::Int(1)).unwrap_err(), OVERFLOW_I64);
        assert_eq!(binary("multiply", Number::Int(i64::MIN), Number::Int(-1)).unwrap_err(), OVERFLOW_I64);
        assert_eq!(binary("floor_divide", Number::Int(i64::MIN), Number::Int(-1)).unwrap_err(), OVERFLOW_I64);
        assert_eq!(binary("power", Number::Int(2), Number::Int(63)).unwrap_err(), OVERFLOW_I64);
        assert_eq!(binary("power", Number::Int(2), Number::Int(i64::MAX)).unwrap_err(), OVERFLOW_I64);
        assert_eq!(binary("gcd", Number::Int(i64::MIN), Number::Int(0)).unwrap_err(), OVERFLOW_I64);
        assert_eq!(binary("gcd", Number::Int(i64::MIN), Number::Int(i64::MIN)).unwrap_err(), OVERFLOW_I64);
        assert_eq!(binary("lcm", Number::Int(i64::MIN), Number::Int(1)).unwrap_err(), OVERFLOW_I64);
        assert_eq!(
            binary("lcm", Number::Int(i64::MAX), Number::Int(i64::MAX - 1)).unwrap_err(),
            OVERFLOW_I64
        );
    }

    #[test]
    fn floor_divide_and_modulo_sign_rules_match_reference() {
        let vals = [-10_i64, -7, -6, -1, 0, 1, 6, 7, 10, i64::MIN, i64::MIN + 1, i64::MAX - 1, i64::MAX];
        for &a in &vals {
            for &b in &vals {
                if b == 0 {
                    assert_eq!(floor_div_i64(a, b).unwrap_err(), DIV_ZERO);
                    assert_eq!(mod_i64(a, b).unwrap_err(), DIV_ZERO);
                    continue;
                }
                if a == i64::MIN && b == -1 {
                    assert_eq!(floor_div_i64(a, b).unwrap_err(), OVERFLOW_I64);
                    assert_eq!(mod_i64(a, b).unwrap(), 0);
                    continue;
                }
                let q = floor_div_i64(a, b).unwrap();
                let r = mod_i64(a, b).unwrap();
                // Identity: a == q * b + r, using i128 as the plain reference.
                assert_eq!(i128::from(q) * i128::from(b) + i128::from(r), i128::from(a), "{a}, {b}");
                // Remainder is zero or has the same sign as divisor and |r| < |b|.
                assert!(r == 0 || (r < 0) == (b < 0), "sign mismatch for {a} % {b} = {r}");
                assert!(r.unsigned_abs() < b.unsigned_abs(), "range mismatch for {a} % {b} = {r}");
            }
        }
    }

    #[test]
    fn mixed_integer_and_float_and_special_floats() {
        assert_float(binary("add", Number::Int(5), Number::Float(2.0)).unwrap(), 7.0);
        assert_float(binary("minimum", Number::Int(5), Number::Float(2.0)).unwrap(), 2.0);
        assert_float(binary("minimum", Number::Float(5.0), Number::Int(2)).unwrap(), 2.0);
        assert_float(binary("maximum", Number::Int(5), Number::Float(2.0)).unwrap(), 5.0);
        assert_float(binary("maximum", Number::Float(5.0), Number::Int(2)).unwrap(), 5.0);
        assert_float(
            binary("modulo", Number::Float(-3.0), Number::Float(f64::INFINITY)).unwrap(),
            f64::INFINITY,
        );
        assert_float(binary("modulo", Number::Float(3.0), Number::Float(-2.0)).unwrap(), -1.0);
        assert_float(binary("power", Number::Float(-2.0), Number::Float(3.0)).unwrap(), -8.0);
        assert_float(
            binary("power", Number::Float(f64::NEG_INFINITY), Number::Float(0.5)).unwrap(),
            f64::INFINITY,
        );
        assert_float(binary("fmod", Number::Float(f64::INFINITY), Number::Float(2.0)).unwrap(), f64::NAN);
        assert_float(unary("sin", Number::Float(f64::INFINITY)).unwrap(), f64::NAN);
        assert_float(unary("sqrt", Number::Float(f64::NAN)).unwrap(), f64::NAN);
        assert_float(unary("log", Number::Float(f64::INFINITY)).unwrap(), f64::INFINITY);
        assert_float(unary("exp", Number::Float(f64::INFINITY)).unwrap(), f64::INFINITY);
        assert_eq!(py_f6(-0.0), "-0.000000");
    }

    #[test]
    fn unary_exact_integers_and_errors() {
        let big = (1_i64 << 53) + 1;
        assert_int(unary("abs", Number::Int(-big)).unwrap(), big);
        assert_int(unary("floor", Number::Int(big)).unwrap(), big);
        assert_int(unary("ceil", Number::Int(big)).unwrap(), big);
        assert_int(unary("trunc", Number::Int(-big)).unwrap(), -big);
        assert_int(unary("round", Number::Int(big)).unwrap(), big);
        assert_int(unary("factorial", Number::Int(0)).unwrap(), 1);
        assert_int(unary("factorial", Number::Int(20)).unwrap(), 2_432_902_008_176_640_000);
        assert_int(unary("round", Number::Float(2.5)).unwrap(), 2);

        assert_eq!(unary("abs", Number::Int(i64::MIN)).unwrap_err(), OVERFLOW_I64);
        assert_eq!(unary("factorial", Number::Int(21)).unwrap_err(), OVERFLOW_I64);
        assert_eq!(unary("factorial", Number::Int(i64::MAX)).unwrap_err(), OVERFLOW_I64);
        assert!(unary("factorial", Number::Int(-1)).unwrap_err().contains("zero or more"));
        assert!(unary("factorial", Number::Float(5.0)).unwrap_err().contains("integer"));
        assert!(unary("log", Number::Float(0.0)).unwrap_err().contains("above zero"));
        assert!(unary("log", Number::Float(-1.0)).unwrap_err().contains("above zero"));
        assert!(unary("log2", Number::Float(-1.0)).unwrap_err().contains("above zero"));
        assert!(unary("log10", Number::Float(0.0)).unwrap_err().contains("above zero"));
        assert!(unary("sqrt", Number::Float(-1.0)).unwrap_err().contains("zero or more"));
        assert!(unary("arcsin", Number::Float(1.5)).unwrap_err().contains("-1 and 1"));
        assert!(unary("arccos", Number::Float(-1.5)).unwrap_err().contains("-1 and 1"));
        assert_eq!(unary("exp", Number::Float(1000.0)).unwrap_err(), FLOAT_OVERFLOW);
        assert_eq!(unary("sinh", Number::Float(1000.0)).unwrap_err(), FLOAT_OVERFLOW);
        assert_eq!(binary("true_divide", Number::Int(1), Number::Int(0)).unwrap_err(), DIV_ZERO);
        assert_eq!(binary("true_divide", Number::Float(1.0), Number::Float(0.0)).unwrap_err(), DIV_ZERO);
        assert_eq!(binary("floor_divide", Number::Float(1.0), Number::Float(0.0)).unwrap_err(), DIV_ZERO);
        assert_eq!(binary("modulo", Number::Float(1.0), Number::Float(0.0)).unwrap_err(), DIV_ZERO);
        assert_eq!(binary("fmod", Number::Float(1.0), Number::Float(0.0)).unwrap_err(), DIV_ZERO);
        assert_eq!(binary("power", Number::Float(0.0), Number::Float(-1.0)).unwrap_err(), NEG_ZERO_POW);
        assert_eq!(binary("power", Number::Int(0), Number::Int(-1)).unwrap_err(), NEG_ZERO_POW);
        assert_eq!(binary("power", Number::Float(-8.0), Number::Float(1.0 / 3.0)).unwrap_err(), NEG_FRAC_POW);
        assert_eq!(binary("power", Number::Float(10.0), Number::Float(400.0)).unwrap_err(), FLOAT_OVERFLOW);
        assert!(binary("bogus", Number::Int(1), Number::Int(2)).unwrap_err().contains("Unknown operation"));
        assert_eq!(
            binary("gcd", Number::Float(2.5), Number::Float(1.0)).unwrap_err(),
            "GCD needs whole numbers"
        );
        assert_eq!(
            binary("lcm", Number::Float(2.5), Number::Float(2.0)).unwrap_err(),
            "LCM needs whole numbers"
        );
        assert_float(binary("gcd", Number::Float(12.0), Number::Float(8.0)).unwrap(), 4.0);
        assert_eq!(parse_number(&Value::str("9223372036854775808")).unwrap_err(), OVERFLOW_I64);
        assert_eq!(parse_number(&Value::str("-9223372036854775809")).unwrap_err(), OVERFLOW_I64);
        assert!(matches!(parse_number(&Value::str("1e30")).unwrap(), Number::Float(x) if x == 1e30));
        assert!(matches!(parse_number(&Value::str("2.5")).unwrap(), Number::Float(x) if x == 2.5));
        assert!(parse_number(&Value::str("abc")).unwrap_err().contains("Not a number"));
    }

    #[test]
    fn unwired_b_field_rule() {
        // Whole number <= 2^53 takes A's integer type when unwired.
        assert!(matches!(resolve_b(Number::Int(5), &Value::Float(2.0), false).unwrap(), Number::Int(2)));
        assert!(matches!(
            resolve_b(Number::Int(5), &Value::Float(EXACT_F64_INT_MAX), false).unwrap(),
            Number::Int(9_007_199_254_740_992)
        ));
        // Beyond 2^53 stays float.
        assert!(matches!(
            resolve_b(Number::Int(5), &Value::Float(9_007_199_254_740_994.0), false).unwrap(),
            Number::Float(_)
        ));
        // Fractional stays float.
        assert!(matches!(resolve_b(Number::Int(5), &Value::Float(2.5), false).unwrap(), Number::Float(_)));
        // Float A keeps B float.
        assert!(matches!(
            resolve_b(Number::Float(5.0), &Value::Float(2.0), false).unwrap(),
            Number::Float(_)
        ));
        // Wired B always keeps its own type.
        assert!(matches!(resolve_b(Number::Int(5), &Value::Float(2.0), true).unwrap(), Number::Float(_)));
        assert!(matches!(resolve_b(Number::Int(5), &Value::Int(2), true).unwrap(), Number::Int(2)));
    }
}

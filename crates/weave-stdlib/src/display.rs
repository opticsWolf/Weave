// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `GenericDisplayNode` (`weave.library.generic_display`), with V6's
//! `ValueConverter` text for every value, and `TypeAdapterNode`
//! (`type_adapter`).

use std::sync::Arc;

use serde_json::{Value as Json, json};
use weave_array::array::{Complex32, Complex64};
use weave_array::{Array, DType};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Shape, Ui};
use weave_core::value::{Value, ValueMap};

use crate::{declaration, dynamic_entry, entry, get, out, py, shape};

const MAX_STR_LEN: usize = 4_096;
const MAX_BYTES_PREVIEW: usize = 64;
const MAX_REPR_LEN: usize = 512;
const SIG_FIGS: i32 = 6;
const DIVIDER: &str = "─────────────────";

/// `f"{n:,}"` of a signed integer.
pub(crate) fn int_commas(n: i128) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if n < 0 {
        out.push('-');
    }
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Python's `f"{x:.{p}e}"` (`1.00000e-05`).
pub(crate) fn exp_format(x: f64, precision: usize) -> String {
    let s = format!("{x:.precision$e}");
    let (mantissa, exp) = s.split_once('e').expect("an exponent");
    let exp: i32 = exp.parse().expect("an integer exponent");
    format!("{mantissa}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
}

/// `ValueConverter._fmt_float`: six significant figures.
pub fn fmt_float(v: f64) -> String {
    if v.is_nan() {
        return "nan".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if v == 0.0 {
        return "0.0".into();
    }
    let magnitude = v.abs();
    if (1e-4..1e7).contains(&magnitude) {
        let digits = (SIG_FIGS - 1 - magnitude.log10().floor() as i32).max(0) as usize;
        return format!("{v:.digits$}");
    }
    exp_format(v, (SIG_FIGS - 1) as usize)
}

/// `ValueConverter._fmt_complex`.
fn fmt_complex(re: f64, im: f64) -> String {
    let re_s = fmt_float(re);
    let im_s = fmt_float(im.abs());
    let sign = if im >= 0.0 || im.is_nan() { "+" } else { "-" };
    if re == 0.0 && !re.is_nan() {
        return format!("{}{im_s}j", if im < 0.0 { "-" } else { "" });
    }
    if im == 0.0 {
        return format!("({re_s}+0.0j)");
    }
    format!("({re_s}{sign}{im_s}j)")
}

fn plural(n: usize, word: &str) -> String {
    format!("{} {word}{}", int_commas(n as i128), if n != 1 { "s" } else { "" })
}

/// `_common_type_label`.
fn common_type(items: &[Value]) -> String {
    let mut names: Vec<String> = items.iter().map(py::type_name).collect();
    names.sort();
    names.dedup();
    match names.len() {
        0 => "empty".into(),
        1 => names.remove(0),
        _ => "mixed".into(),
    }
}

/// `ValueConverter.convert`: a value as V6's display showed it.
pub fn convert(value: &Value) -> String {
    dispatch(value, 0)
}

fn dispatch(value: &Value, depth: usize) -> String {
    match value {
        Value::None => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Int(i) => int_commas(i128::from(*i)),
        Value::Float(f) => fmt_float(*f),
        Value::Str(s) => {
            let n = s.chars().count();
            if n > MAX_STR_LEN {
                let head: String = s.chars().take(MAX_STR_LEN).collect();
                format!("{head}\n… ({} chars total)", int_commas(n as i128))
            } else {
                s.to_string()
            }
        }
        Value::Bytes(b) => {
            let hex: Vec<String> = b.iter().take(MAX_BYTES_PREVIEW).map(|x| format!("{x:02x}")).collect();
            let suffix = if b.len() > MAX_BYTES_PREVIEW { " …" } else { "" };
            format!("bytes  ({} B)\n{DIVIDER}\n  {}{suffix}", int_commas(b.len() as i128), hex.join(" "))
        }
        Value::Array(a) => fmt_ndarray(a),
        Value::List(items) => {
            let n = items.len();
            if n == 0 {
                return "list  [empty]".into();
            }
            let header = format!("list  [{}, {}]", plural(n, "item"), common_type(items));
            if depth > 1 {
                return header;
            }
            let mut lines = vec![header, DIVIDER.to_string()];
            for (i, item) in items.iter().enumerate() {
                let r = dispatch(item, depth + 1);
                lines.push(if r.contains('\n') {
                    format!("  [{i}]\n    {}", r.replace('\n', "\n    "))
                } else {
                    format!("  [{i}]  {r}")
                });
            }
            lines.join("\n")
        }
        Value::Map(m) => {
            let n = m.len();
            if n == 0 {
                return "dict  {empty}".into();
            }
            let header = format!("dict  {{{}}}", plural(n, "key"));
            if depth > 1 {
                return header;
            }
            let mut lines = vec![header, DIVIDER.to_string()];
            for (k, v) in m.iter() {
                let key = py::str_repr(k);
                let r = dispatch(v, depth + 1);
                lines.push(if r.contains('\n') {
                    format!("  {key}  →\n      {}", r.replace('\n', "\n      "))
                } else {
                    format!("  {key}  →  {r}")
                });
            }
            lines.join("\n")
        }
        Value::Opaque(o) => match value.native() {
            Value::Opaque(_) => {
                let mut s = py::str(value);
                if s.chars().count() > MAX_REPR_LEN {
                    s = s.chars().take(MAX_REPR_LEN).collect::<String>() + " …";
                }
                format!("{}\n{DIVIDER}\n  {s}", o.type_name())
            }
            native => dispatch(&native, depth),
        },
    }
}

/// The elements of an array as `_fmt_scalar` writes them.
fn scalars(a: &Array) -> Vec<String> {
    match a.dtype() {
        DType::Bool => a.bytes().iter().map(|b| if *b != 0 { "True" } else { "False" }.to_string()).collect(),
        DType::F32 | DType::F64 => a.to_f64().into_iter().map(fmt_float).collect(),
        DType::C64 => a
            .as_slice::<Complex32>()
            .unwrap_or(&[])
            .iter()
            .map(|c| fmt_complex(f64::from(c.re), f64::from(c.im)))
            .collect(),
        DType::C128 => {
            a.as_slice::<Complex64>().unwrap_or(&[]).iter().map(|c| fmt_complex(c.re, c.im)).collect()
        }
        DType::U64 => a.as_slice::<u64>().unwrap_or(&[]).iter().map(|x| int_commas(i128::from(*x))).collect(),
        DType::I64 => a.as_slice::<i64>().unwrap_or(&[]).iter().map(|x| int_commas(i128::from(*x))).collect(),
        _ => a.to_f64().into_iter().map(|x| int_commas(x as i128)).collect(),
    }
}

/// `nanmin`/`nanmax` as `_fmt_scalar` writes them (real arrays).
fn min_max(a: &Array) -> (String, String) {
    let xs: Vec<f64> = a.to_f64().into_iter().filter(|x| !x.is_nan()).collect();
    let (lo, hi) = xs.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), x| (lo.min(*x), hi.max(*x)));
    let one = |x: f64| match a.dtype() {
        _ if xs.is_empty() => "nan".to_string(),
        DType::Bool => if x != 0.0 { "True" } else { "False" }.to_string(),
        DType::F32 | DType::F64 => fmt_float(x),
        _ => int_commas(x as i128),
    };
    (one(lo), one(hi))
}

/// `ValueConverter._fmt_ndarray`.
fn fmt_ndarray(a: &Array) -> String {
    let shape = a.shape();
    let shape_str = shape.iter().map(usize::to_string).collect::<Vec<_>>().join("×");
    let mut lines =
        vec![format!("ndarray  shape=({shape_str})  dtype={}", a.dtype().name()), DIVIDER.to_string()];
    let count = Array::count(shape);
    if count == 0 {
        lines.push("  [empty]".into());
        return lines.join("\n");
    }
    if !a.dtype().is_complex() {
        let (lo, hi) = min_max(a);
        lines.push(format!("  min={lo}  max={hi}"));
    }
    let cells = scalars(a);
    match shape.len() {
        0 | 1 => lines.push(format!("  [{}]", cells.join(" "))),
        2 => {
            let (rows, cols) = (shape[0], shape[1]);
            let width = |c: usize| (0..rows).map(|r| cells[r * cols + c].chars().count()).max().unwrap_or(0);
            let widths: Vec<usize> = (0..cols).map(width).collect();
            let label_w = (rows - 1).to_string().len();
            for r in 0..rows {
                let padded: Vec<String> =
                    (0..cols).map(|c| format!("{:>w$}", cells[r * cols + c], w = widths[c])).collect();
                lines.push(format!("  row {r:>label_w$}:  [{}]", padded.join("  ")));
            }
        }
        _ => {
            let mut idx = vec![0usize; shape.len()];
            for cell in &cells {
                let label = idx.iter().map(usize::to_string).collect::<Vec<_>>().join(", ");
                lines.push(format!("  [{label}]  {cell}"));
                for d in (0..idx.len()).rev() {
                    idx[d] += 1;
                    if idx[d] < shape[d] {
                        break;
                    }
                    idx[d] = 0;
                }
            }
        }
    }
    lines.join("\n")
}

/// `GenericDisplayNode`'s main-thread half: V6's `on_stream`, the streamed
/// preview shown while the upstream node still computes (§17.2).
struct GenericDisplayHooks;
impl Hooks for GenericDisplayHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    /// The display reads the chunks of the node wired into `data`.
    fn wants_stream(&self) -> bool {
        true
    }
    /// `on_stream`: show an upstream node's streamed preview as it arrives,
    /// in the same text [`GenericDisplay::compute`] shows (`_build_display_text`).
    fn on_stream(&self, port: &str, value: &Value, ui: &mut Ui) -> Result<(), KernelError> {
        if port == "data" {
            ui.display("display", Value::str(convert(value)));
        }
        Ok(())
    }
}

/// `GenericDisplayNode`: any value, as text.
#[derive(Default)]
pub struct GenericDisplay;
impl Kernel for GenericDisplay {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        ctx.display("display", Value::str(convert(get(inputs, "data"))));
        Ok(KernelOutput::Map(ValueMap::new()))
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(GenericDisplayHooks))
    }
}

/// `detect_type`: the port type for a value. A bool is `"float"`, as in
/// V6 (it tested `(int, float)` first).
pub fn detect_type(v: &Value) -> &'static str {
    match v {
        Value::None => "any",
        Value::Int(_) | Value::Float(_) | Value::Bool(_) => "float",
        Value::Str(_) => "string",
        Value::List(_) => "list",
        Value::Map(_) => "json",
        Value::Opaque(_) => match v.native() {
            Value::Opaque(_) => "any",
            native => detect_type(&native),
        },
        _ => "any",
    }
}

pub(crate) fn adapter_structure(facts: &Json) -> Json {
    let t = facts.get("type").cloned().unwrap_or(json!("any"));
    json!({"controls": [], "inputs": [], "outputs": [{"datatype": t, "description": "", "name": "data_out"}]})
}

struct AdapterHooks;
impl Hooks for AdapterHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        Ok(Value::from_json(&json!({"type": detect_type(get(values, "data_in"))})))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        shape(&declaration("TypeAdapterNode"), &adapter_structure(&facts.to_json().unwrap_or(Json::Null)))
    }
}

/// `TypeAdapterNode`: passes the value on, its output typed after it.
#[derive(Default)]
pub struct TypeAdapter;
impl Kernel for TypeAdapter {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let v = get(inputs, "data_in").clone();
        ctx.display("type", Value::str(detect_type(&v)));
        out([("data_out", v)])
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(AdapterHooks))
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    vec![
        entry::<GenericDisplay>("GenericDisplayNode"),
        dynamic_entry::<TypeAdapter>("TypeAdapterNode", json!({"type": "any"})),
    ]
}

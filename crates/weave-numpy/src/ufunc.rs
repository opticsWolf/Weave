// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! NumPy's element-wise functions (`np.add`, `np.sin`, `np.isnan`, ...)
//! over [`Nd`]: the loop NumPy picks for the operand dtypes, broadcasting,
//! and NumPy's results at the edges (integer division by zero gives 0,
//! `floor_divide` and `remainder` follow `npy_divmod`, complex powers with
//! small integer exponents multiply out).

use num_complex::Complex64 as C;
use weave_array::DType;

use crate::nd::{
    broadcast_index, broadcast_shapes, fam, is_unsigned, not_supported, pick_loop, wrap, Data, Fam, Nd, LOOPS,
};

/// Every loop (`?` to `D`).
const ALL: &[DType] = &LOOPS;
/// The numeric loops without bool.
const NUM: &[DType] = LOOPS.split_at(1).1;
/// The integer loops.
const INTS: &[DType] = LOOPS.split_at(9).0.split_at(1).1;
/// The integer and float loops.
const INT_FLOAT: &[DType] = LOOPS.split_at(11).0.split_at(1).1;
/// The bool and integer loops.
const BOOL_INT: &[DType] = LOOPS.split_at(9).0;
const FLOAT: &[DType] = &[DType::F32, DType::F64];
const FLOAT_C: &[DType] = &[DType::F32, DType::F64, DType::C64, DType::C128];

/// One table per ufunc enum, and the only place its variants are written.
///
/// A row is a variant, the NumPy name it answers to (`np.<name>`) and the
/// loops it takes, out of [`LOOPS`]. A `unary` row also carries its float and
/// complex scalar kernels, because those are otherwise two `match` tables
/// that have to be kept in step with the variant list by hand; a row has no
/// `f:`/`c:` column when the op has no loop of that family (`invert` is
/// integer only, `cbrt` is float only).
///
/// The macro writes the enum, `name`, `loops` and -- for a `unary` table --
/// `float_unary` and `complex_unary` from the rows, so a name or a loop set
/// cannot drift from the variant it belongs to.
macro_rules! ufunc {
    // A binary table: the arithmetic itself stays in `bool_loop` …
    // `complex_loop`, which need the loop's width and signedness (`int_loop`
    // wraps to it, `shl`/`shr` refuse a shift past it), so a row is only its
    // name and its loops.
    (
        binary $vis:vis enum $name:ident {
            $( $variant:ident = $numpy:literal, $loops:expr; )*
        }
    ) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        $vis enum $name {
            $( $variant, )*
        }

        impl $name {
            /// The NumPy name: `np.<name>`, and what a refusal names.
            fn name(self) -> &'static str {
                match self {
                    $( $name::$variant => $numpy, )*
                }
            }

            /// The loops the op takes, out of [`LOOPS`].
            fn loops(self) -> &'static [DType] {
                match self {
                    $( $name::$variant => $loops, )*
                }
            }
        }
    };

    // A unary table: each row also carries the float and complex kernels.
    (
        unary $vis:vis enum $name:ident {
            $( $variant:ident = $numpy:literal, $loops:expr
                $(, f: $float:expr)? $(, c: $complex:expr)?; )*
        }
    ) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        $vis enum $name {
            $( $variant, )*
        }

        impl $name {
            /// The NumPy name: `np.<name>`, and what a refusal names.
            fn name(self) -> &'static str {
                match self {
                    $( $name::$variant => $numpy, )*
                }
            }

            /// The loops the op takes, out of [`LOOPS`].
            fn loops(self) -> &'static [DType] {
                match self {
                    $( $name::$variant => $loops, )*
                }
            }
        }

        fn float_unary(op: $name, x: f64) -> f64 {
            match op {
                $( $( $name::$variant => ($float)(x), )? )*
                _ => unreachable!("{op:?} has no float loop"),
            }
        }

        fn complex_unary(op: $name, z: C) -> C {
            match op {
                $( $( $name::$variant => ($complex)(z), )? )*
                _ => unreachable!("{op:?} has no complex loop"),
            }
        }
    };
}

ufunc! {
    binary pub enum Bin {
        Add = "add", ALL;
        Sub = "subtract", NUM;
        Mul = "multiply", ALL;
        TrueDiv = "divide", FLOAT_C;
        FloorDiv = "floor_divide", INT_FLOAT;
        Mod = "remainder", INT_FLOAT;
        Pow = "power", NUM;
        Min = "minimum", ALL;
        Max = "maximum", ALL;
        Arctan2 = "arctan2", FLOAT;
        Hypot = "hypot", FLOAT;
        Copysign = "copysign", FLOAT;
        Fmod = "fmod", INT_FLOAT;
        Eq = "equal", ALL;
        Ne = "not_equal", ALL;
        Lt = "less", ALL;
        Le = "less_equal", ALL;
        Gt = "greater", ALL;
        Ge = "greater_equal", ALL;
        And = "logical_and", ALL;
        Or = "logical_or", ALL;
        Xor = "logical_xor", ALL;
        BitAnd = "bitwise_and", BOOL_INT;
        BitOr = "bitwise_or", BOOL_INT;
        BitXor = "bitwise_xor", BOOL_INT;
        Shl = "left_shift", INTS;
        Shr = "right_shift", INTS;
    }
}

impl Bin {
    fn is_comparison(self) -> bool {
        use Bin::*;
        matches!(self, Eq | Ne | Lt | Le | Gt | Ge | And | Or | Xor)
    }
}

/// The loop dtype of *op* for operands *a* and *b*.
fn binary_loop(op: Bin, a: DType, b: DType) -> Result<DType, String> {
    let int_like = |d: DType| matches!(fam(d), Fam::Bool | Fam::Int);
    if op == Bin::TrueDiv && int_like(a) && int_like(b) {
        return Ok(DType::F64);
    }
    if op == Bin::Sub && a == DType::Bool && b == DType::Bool {
        return Err("numpy boolean subtract, the `-` operator, is not supported, use the bitwise_xor, the `^` operator, or the logical_xor function instead.".into());
    }
    pick_loop(op.loops(), &[a, b]).ok_or_else(|| not_supported(op.name()))
}

/// `np.<op>(a, b)`.
pub fn binary(op: Bin, a: &Nd, b: &Nd) -> Result<Nd, String> {
    let l = binary_loop(op, a.dtype, b.dtype)?;
    let shape = broadcast_shapes(&[&a.shape, &b.shape])?;
    let ia = broadcast_index(&a.shape, &shape);
    let ib = broadcast_index(&b.shape, &shape);
    let (a, b) = (a.astype(l), b.astype(l));
    let out_dtype = if op.is_comparison() { DType::Bool } else { l };
    if matches!(op, Bin::And | Bin::Or | Bin::Xor) {
        let (x, y) = (a.to_bool(), b.to_bool());
        let f = |p: bool, q: bool| match op {
            Bin::And => p && q,
            Bin::Or => p || q,
            _ => p != q,
        };
        return Ok(Nd::bools(shape, ia.iter().zip(&ib).map(|(i, j)| f(x[*i], y[*j])).collect()));
    }
    let data = match (&a.data, &b.data) {
        (Data::Bool(x), Data::Bool(y)) => bool_loop(op, x, y, &ia, &ib),
        (Data::Int(x), Data::Int(y)) => int_loop(op, l, x, y, &ia, &ib)?,
        (Data::Float(x), Data::Float(y)) => float_loop(op, x, y, &ia, &ib),
        (Data::Complex(x), Data::Complex(y)) => complex_loop(op, x, y, &ia, &ib),
        _ => unreachable!("both operands are cast to the loop"),
    };
    Ok(Nd::new(out_dtype, shape, data))
}

fn bool_loop(op: Bin, x: &[bool], y: &[bool], ia: &[usize], ib: &[usize]) -> Data {
    let f = |p: bool, q: bool| -> bool {
        match op {
            Bin::Add | Bin::Max | Bin::BitOr => p || q,
            Bin::Mul | Bin::Min | Bin::BitAnd => p && q,
            Bin::BitXor | Bin::Ne => p != q,
            Bin::Eq => p == q,
            Bin::Lt => !p & q,
            Bin::Le => p <= q,
            Bin::Gt => p & !q,
            Bin::Ge => p >= q,
            _ => unreachable!("{op:?} has no bool loop"),
        }
    };
    Data::Bool(ia.iter().zip(ib).map(|(i, j)| f(x[*i], y[*j])).collect())
}

fn int_loop(op: Bin, l: DType, x: &[i64], y: &[i64], ia: &[usize], ib: &[usize]) -> Result<Data, String> {
    let unsigned = l == DType::U64;
    let bits = (l.size() * 8) as i64;
    if op == Bin::Pow && !is_unsigned(l) && ib.iter().any(|j| y[*j] < 0) {
        return Err("Integers to negative integer powers are not allowed.".into());
    }
    let cmp = |p: i64, q: i64| if unsigned { (p as u64).cmp(&(q as u64)) } else { p.cmp(&q) };
    let f = |p: i64, q: i64| -> i64 {
        use std::cmp::Ordering::*;
        match op {
            Bin::Add => p.wrapping_add(q),
            Bin::Sub => p.wrapping_sub(q),
            Bin::Mul => p.wrapping_mul(q),
            Bin::FloorDiv if q == 0 => 0,
            Bin::FloorDiv if unsigned => ((p as u64) / (q as u64)) as i64,
            Bin::FloorDiv => {
                if p == i64::MIN && q == -1 {
                    return i64::MIN;
                }
                let d = p / q;
                if (p % q != 0) && ((p < 0) != (q < 0)) {
                    d - 1
                } else {
                    d
                }
            }
            Bin::Mod if q == 0 => 0,
            Bin::Mod if unsigned => ((p as u64) % (q as u64)) as i64,
            Bin::Mod => {
                if q == -1 {
                    return 0;
                }
                let r = p % q;
                if r != 0 && ((r < 0) != (q < 0)) {
                    r + q
                } else {
                    r
                }
            }
            Bin::Fmod if q == 0 => 0,
            Bin::Fmod if unsigned => ((p as u64) % (q as u64)) as i64,
            Bin::Fmod => p.checked_rem(q).unwrap_or(0),
            Bin::Pow => {
                let (mut base, mut e, mut acc) = (p, q as u64, 1i64);
                while e > 0 {
                    if e & 1 == 1 {
                        acc = acc.wrapping_mul(base);
                    }
                    base = base.wrapping_mul(base);
                    e >>= 1;
                }
                acc
            }
            Bin::Min => {
                if cmp(p, q) == Greater {
                    q
                } else {
                    p
                }
            }
            Bin::Max => {
                if cmp(p, q) == Less {
                    q
                } else {
                    p
                }
            }
            Bin::BitAnd => p & q,
            Bin::BitOr => p | q,
            Bin::BitXor => p ^ q,
            Bin::Shl => {
                if q < 0 || q >= bits {
                    0
                } else {
                    p.wrapping_shl(q as u32)
                }
            }
            Bin::Shr => {
                if q < 0 || q >= bits {
                    if !is_unsigned(l) && p < 0 {
                        -1
                    } else {
                        0
                    }
                } else if is_unsigned(l) {
                    ((p as u64) >> q) as i64
                } else {
                    p >> q
                }
            }
            _ => unreachable!("{op:?} has no integer loop"),
        }
    };
    if op.is_comparison() {
        let g = |p: i64, q: i64| -> bool {
            let o = cmp(p, q);
            match op {
                Bin::Eq => o.is_eq(),
                Bin::Ne => o.is_ne(),
                Bin::Lt => o.is_lt(),
                Bin::Le => o.is_le(),
                Bin::Gt => o.is_gt(),
                _ => o.is_ge(),
            }
        };
        return Ok(Data::Bool(ia.iter().zip(ib).map(|(i, j)| g(x[*i], y[*j])).collect()));
    }
    Ok(Data::Int(ia.iter().zip(ib).map(|(i, j)| wrap(l, f(x[*i], y[*j]))).collect()))
}

/// NumPy's `npy_divmod`: (floor quotient, remainder with the divisor's sign).
pub fn divmod(a: f64, b: f64) -> (f64, f64) {
    let mut m = a % b;
    if b == 0.0 {
        return (a / b, m);
    }
    let mut div = (a - m) / b;
    if m != 0.0 {
        if (b < 0.0) != (m < 0.0) {
            m += b;
            div -= 1.0;
        }
    } else {
        m = 0f64.copysign(b);
    }
    let floordiv = if div != 0.0 {
        let mut f = div.floor();
        if div - f > 0.5 {
            f += 1.0;
        }
        f
    } else {
        0f64.copysign(a / b)
    };
    (floordiv, m)
}

fn fmin(p: f64, q: f64) -> f64 {
    if p.is_nan() || p <= q {
        p
    } else {
        q
    }
}

fn fmax(p: f64, q: f64) -> f64 {
    if p.is_nan() || p >= q {
        p
    } else {
        q
    }
}

fn float_loop(op: Bin, x: &[f64], y: &[f64], ia: &[usize], ib: &[usize]) -> Data {
    if op.is_comparison() {
        let g = |p: f64, q: f64| match op {
            Bin::Eq => p == q,
            Bin::Ne => p != q,
            Bin::Lt => p < q,
            Bin::Le => p <= q,
            Bin::Gt => p > q,
            _ => p >= q,
        };
        return Data::Bool(ia.iter().zip(ib).map(|(i, j)| g(x[*i], y[*j])).collect());
    }
    let f = |p: f64, q: f64| -> f64 {
        match op {
            Bin::Add => p + q,
            Bin::Sub => p - q,
            Bin::Mul => p * q,
            Bin::TrueDiv => p / q,
            Bin::FloorDiv => {
                if q == 0.0 {
                    p / q
                } else {
                    divmod(p, q).0
                }
            }
            Bin::Mod => {
                if q == 0.0 {
                    p % q
                } else {
                    divmod(p, q).1
                }
            }
            Bin::Pow => p.powf(q),
            Bin::Min => fmin(p, q),
            Bin::Max => fmax(p, q),
            Bin::Arctan2 => p.atan2(q),
            Bin::Hypot => p.hypot(q),
            Bin::Copysign => p.copysign(q),
            Bin::Fmod => p % q,
            _ => unreachable!("{op:?} has no float loop"),
        }
    };
    Data::Float(ia.iter().zip(ib).map(|(i, j)| f(x[*i], y[*j])).collect())
}

/// NumPy's complex ordering (real part, then imaginary).
pub fn c_lt(a: C, b: C) -> bool {
    a.re < b.re || (a.re == b.re && a.im < b.im)
}

fn c_nan(z: C) -> bool {
    z.re.is_nan() || z.im.is_nan()
}

/// NumPy's `npy_cpow`.
pub fn cpow(a: C, b: C) -> C {
    if b.re == 0.0 && b.im == 0.0 {
        return C::new(1.0, 0.0);
    }
    if a.re == 0.0 && a.im == 0.0 {
        return if b.re > 0.0 && b.im == 0.0 { C::new(0.0, 0.0) } else { C::new(f64::NAN, f64::NAN) };
    }
    if b.im == 0.0 && b.re == b.re.trunc() && b.re.abs() < 100.0 {
        let n = b.re as i64;
        if n == 1 {
            return a;
        }
        if n == 2 {
            return a * a;
        }
        if n == 3 {
            return a * a * a;
        }
        let (mut mask, mut aa, mut r) = (1i64, a, C::new(1.0, 0.0));
        let m = n.abs();
        while mask > 0 && m >= mask {
            if m & mask != 0 {
                r *= aa;
            }
            mask <<= 1;
            aa *= aa;
        }
        return if n < 0 { cdiv(C::new(1.0, 0.0), r) } else { r };
    }
    (b * a.ln()).exp()
}

/// NumPy's complex division (Smith's method).
pub fn cdiv(a: C, b: C) -> C {
    let (in1r, in1i, in2r, in2i) = (a.re, a.im, b.re, b.im);
    let (abs_r, abs_i) = (in2r.abs(), in2i.abs());
    if abs_r >= abs_i {
        if abs_r == 0.0 && abs_i == 0.0 {
            return C::new(in1r / abs_r, in1i / abs_i);
        }
        let rat = in2i / in2r;
        let scl = 1.0 / (in2r + in2i * rat);
        C::new((in1r + in1i * rat) * scl, (in1i - in1r * rat) * scl)
    } else {
        let rat = in2r / in2i;
        let scl = 1.0 / (in2i + in2r * rat);
        C::new((in1r * rat + in1i) * scl, (in1i * rat - in1r) * scl)
    }
}

fn complex_loop(op: Bin, x: &[C], y: &[C], ia: &[usize], ib: &[usize]) -> Data {
    if op.is_comparison() {
        let g = |p: C, q: C| match op {
            Bin::Eq => p == q,
            Bin::Ne => p != q,
            Bin::Lt => c_lt(p, q),
            Bin::Le => c_lt(p, q) || p == q,
            Bin::Gt => c_lt(q, p),
            _ => c_lt(q, p) || p == q,
        };
        return Data::Bool(ia.iter().zip(ib).map(|(i, j)| g(x[*i], y[*j])).collect());
    }
    let f = |p: C, q: C| -> C {
        match op {
            Bin::Add => p + q,
            Bin::Sub => p - q,
            Bin::Mul => p * q,
            Bin::TrueDiv => cdiv(p, q),
            Bin::Pow => cpow(p, q),
            Bin::Min => {
                if c_nan(p) || !c_lt(q, p) {
                    p
                } else {
                    q
                }
            }
            Bin::Max => {
                if c_nan(p) || !c_lt(p, q) {
                    p
                } else {
                    q
                }
            }
            _ => unreachable!("{op:?} has no complex loop"),
        }
    };
    Data::Complex(ia.iter().zip(ib).map(|(i, j)| f(x[*i], y[*j])).collect())
}

/// `np.gcd` / `np.lcm` of the operands cast to `int64`.
pub fn gcd_lcm(a: &Nd, b: &Nd, lcm: bool) -> Result<Nd, String> {
    let shape = broadcast_shapes(&[&a.shape, &b.shape])?;
    let (x, y) = (a.astype(DType::I64).to_i64(), b.astype(DType::I64).to_i64());
    let gcd = |mut p: i64, mut q: i64| {
        p = p.wrapping_abs();
        q = q.wrapping_abs();
        while q != 0 {
            (p, q) = (q, p % q);
        }
        p
    };
    let ia = broadcast_index(&a.shape, &shape);
    let ib = broadcast_index(&b.shape, &shape);
    let v = ia
        .iter()
        .zip(&ib)
        .map(|(i, j)| {
            let (p, q) = (x[*i], y[*j]);
            let g = gcd(p, q);
            if !lcm {
                g
            } else if g == 0 {
                0
            } else {
                (p / g).wrapping_mul(q).wrapping_abs()
            }
        })
        .collect();
    Ok(Nd::ints(shape, v))
}

// --- unary ------------------------------------------------------------------

ufunc! {
    unary pub enum Un {
        Sin = "sin", FLOAT_C, f: |x: f64| x.sin(), c: |z: C| z.sin();
        Cos = "cos", FLOAT_C, f: |x: f64| x.cos(), c: |z: C| z.cos();
        Tan = "tan", FLOAT_C, f: |x: f64| x.tan(), c: |z: C| z.tan();
        // On a branch cut the side is the sign of the zero part (C99, as
        // NumPy's npymath); num-complex's formulas lose it.
        Arcsin = "arcsin", FLOAT_C, f: |x: f64| x.asin(), c: |z: C| if z.im == 0.0 && z.re.abs() > 1.0 {
            C::new(std::f64::consts::FRAC_PI_2.copysign(z.re), z.re.abs().acosh().copysign(z.im))
        } else {
            z.asin()
        };
        Arccos = "arccos", FLOAT_C, f: |x: f64| x.acos(), c: |z: C| if z.im == 0.0 && z.re.abs() > 1.0 {
            C::new(if z.re > 0.0 { 0.0 } else { std::f64::consts::PI }, -z.re.abs().acosh().copysign(z.im))
        } else {
            z.acos()
        };
        Arctan = "arctan", FLOAT_C, f: |x: f64| x.atan(), c: |z: C| if z.re == 0.0 && z.im.abs() > 1.0 {
            C::new(std::f64::consts::FRAC_PI_2.copysign(z.re), (1.0 / z.im).atanh())
        } else {
            z.atan()
        };
        Sinh = "sinh", FLOAT_C, f: |x: f64| x.sinh(), c: |z: C| z.sinh();
        Cosh = "cosh", FLOAT_C, f: |x: f64| x.cosh(), c: |z: C| z.cosh();
        Tanh = "tanh", FLOAT_C, f: |x: f64| x.tanh(), c: |z: C| z.tanh();
        Arcsinh = "arcsinh", FLOAT_C, f: |x: f64| x.asinh(), c: |z: C| if z.re == 0.0 && z.im.abs() > 1.0 {
            C::new(z.im.abs().acosh().copysign(z.re), std::f64::consts::FRAC_PI_2.copysign(z.im))
        } else {
            z.asinh()
        };
        Arccosh = "arccosh", FLOAT_C, f: |x: f64| x.acosh(), c: |z: C| if z.im == 0.0 && z.re < 1.0 {
            if z.re < -1.0 {
                C::new(z.re.abs().acosh(), std::f64::consts::PI.copysign(z.im))
            } else {
                C::new(0.0, z.re.acos().copysign(z.im))
            }
        } else {
            z.acosh()
        };
        Arctanh = "arctanh", FLOAT_C, f: |x: f64| x.atanh(), c: |z: C| if z.im == 0.0 && z.re.abs() > 1.0 {
            C::new((1.0 / z.re).atanh(), std::f64::consts::FRAC_PI_2.copysign(z.im))
        } else {
            z.atanh()
        };
        Deg2Rad = "deg2rad", FLOAT, f: |x: f64| x * (std::f64::consts::PI / 180.0);
        Rad2Deg = "rad2deg", FLOAT, f: |x: f64| x * (180.0 / std::f64::consts::PI);
        Exp = "exp", FLOAT_C, f: |x: f64| x.exp(), c: |z: C| z.exp();
        Exp2 = "exp2", FLOAT_C, f: |x: f64| x.exp2(), c: |z: C| (z * std::f64::consts::LN_2).exp();
        Expm1 = "expm1", FLOAT_C, f: |x: f64| x.exp_m1(),
            c: |z: C| C::new(z.re.exp_m1() * z.im.cos() + (z.im.cos() - 1.0), z.re.exp() * z.im.sin());
        Log = "log", FLOAT_C, f: |x: f64| x.ln(), c: |z: C| z.ln();
        Log2 = "log2", FLOAT_C, f: |x: f64| x.log2(), c: |z: C| {
            let l = z.ln();
            C::new(l.re / std::f64::consts::LN_2, l.im / std::f64::consts::LN_2)
        };
        Log10 = "log10", FLOAT_C, f: |x: f64| x.log10(), c: |z: C| {
            let l = z.ln();
            C::new(l.re / std::f64::consts::LN_10, l.im / std::f64::consts::LN_10)
        };
        Log1p = "log1p", FLOAT_C, f: |x: f64| x.ln_1p(), c: |z: C| {
            let l = (z + 1.0).ln();
            C::new((z.re.hypot(z.im) * 0.0) + (z + 1.0).norm().ln(), l.im)
        };
        Floor = "floor", INT_FLOAT, f: |x: f64| x.floor();
        Ceil = "ceil", INT_FLOAT, f: |x: f64| x.ceil();
        Trunc = "trunc", INT_FLOAT, f: |x: f64| x.trunc();
        Rint = "rint", FLOAT_C, f: |x: f64| rint(x), c: |z: C| C::new(rint(z.re), rint(z.im));
        Abs = "absolute", ALL, f: |x: f64| x.abs();
        Sign = "sign", NUM, f: |x: f64| if x.is_nan() {
            x
        } else if x > 0.0 {
            1.0
        } else if x < 0.0 {
            -1.0
        } else {
            0.0
        }, c: |z: C| {
            let n = z.norm();
            if n == 0.0 {
                C::new(0.0, 0.0)
            } else if n.is_nan() {
                C::new(f64::NAN, f64::NAN)
            } else {
                C::new(z.re / n, z.im / n)
            }
        };
        Negative = "negative", NUM, f: |x: f64| -x, c: |z: C| -z;
        Positive = "positive", NUM, f: |x: f64| x, c: |z: C| z;
        Reciprocal = "reciprocal", NUM, f: |x: f64| 1.0 / x, c: |z: C| cdiv(C::new(1.0, 0.0), z);
        Cbrt = "cbrt", FLOAT, f: |x: f64| x.cbrt();
        Square = "square", NUM, f: |x: f64| x * x, c: |z: C| z * z;
        Sqrt = "sqrt", FLOAT_C, f: |x: f64| x.sqrt(), c: |z: C| z.sqrt();
        Invert = "invert", BOOL_INT;
    }
}

/// `np.<op>(a)`.
pub fn unary(op: Un, a: &Nd) -> Result<Nd, String> {
    if a.dtype == DType::Bool && op == Un::Negative {
        return Err("The numpy boolean negative, the `-` operator, is not supported, use the `~` operator or the logical_not function instead.".into());
    }
    let l = pick_loop(op.loops(), &[a.dtype]).ok_or_else(|| not_supported(op.name()))?;
    let a = a.astype(l);
    let shape = a.shape.clone();
    Ok(match &a.data {
        Data::Bool(v) => {
            Nd::new(l, shape, Data::Bool(v.iter().map(|b| if op == Un::Invert { !b } else { *b }).collect()))
        }
        Data::Int(v) => {
            let unsigned = is_unsigned(l);
            let f = |p: i64| -> i64 {
                match op {
                    Un::Floor | Un::Ceil | Un::Trunc | Un::Positive => p,
                    Un::Abs => p.wrapping_abs(),
                    Un::Sign => p.signum(),
                    Un::Negative => p.wrapping_neg(),
                    Un::Reciprocal if p == 0 => 0,
                    Un::Reciprocal if unsigned => i64::from(p == 1),
                    Un::Reciprocal => 1 / p,
                    Un::Square => p.wrapping_mul(p),
                    Un::Invert => !p,
                    _ => unreachable!("{op:?} has no integer loop"),
                }
            };
            let sign_u = |p: i64| i64::from(p != 0);
            Nd::new(
                l,
                shape,
                Data::Int(
                    v.iter()
                        .map(|p| if unsigned && op == Un::Sign { sign_u(*p) } else { wrap(l, f(*p)) })
                        .collect(),
                ),
            )
        }
        Data::Float(v) => Nd::new(l, shape, Data::Float(v.iter().map(|x| float_unary(op, *x)).collect())),
        Data::Complex(v) => {
            if op == Un::Abs {
                let real = if l == DType::C64 { DType::F32 } else { DType::F64 };
                Nd::new(real, shape, Data::Float(v.iter().map(|z| z.norm()).collect()))
            } else {
                Nd::new(l, shape, Data::Complex(v.iter().map(|z| complex_unary(op, *z)).collect()))
            }
        }
    })
}

/// `np.rint`: round half to even.
pub fn rint(x: f64) -> f64 {
    x.round_ties_even()
}

/// `np.round(a)`: round half to even, integers unchanged.
pub fn round(a: &Nd) -> Nd {
    match &a.data {
        Data::Float(v) => {
            Nd::new(a.dtype, a.shape.clone(), Data::Float(v.iter().map(|x| rint(*x)).collect()))
        }
        Data::Complex(v) => Nd::new(
            a.dtype,
            a.shape.clone(),
            Data::Complex(v.iter().map(|z| C::new(rint(z.re), rint(z.im))).collect()),
        ),
        _ => a.clone(),
    }
}

/// `np.real(a)`.
pub fn real(a: &Nd) -> Nd {
    match &a.data {
        Data::Complex(v) => {
            Nd::new(a.dtype.real(), a.shape.clone(), Data::Float(v.iter().map(|z| z.re).collect()))
        }
        _ => a.clone(),
    }
}

/// `np.imag(a)`.
pub fn imag(a: &Nd) -> Nd {
    match &a.data {
        Data::Complex(v) => {
            Nd::new(a.dtype.real(), a.shape.clone(), Data::Float(v.iter().map(|z| z.im).collect()))
        }
        _ => Nd::new(a.dtype, a.shape.clone(), Data::Int(vec![0; a.size()])),
    }
}

/// `np.conj(a)`.
pub fn conj(a: &Nd) -> Nd {
    match &a.data {
        Data::Complex(v) => {
            Nd::new(a.dtype, a.shape.clone(), Data::Complex(v.iter().map(|z| z.conj()).collect()))
        }
        _ => a.clone(),
    }
}

/// `np.angle(a)` (radians): `arctan2(imag, real)`; a real array runs the
/// float loop its dtype casts to (`int64` gives `float64`).
pub fn angle(a: &Nd) -> Result<Nd, String> {
    match &a.data {
        Data::Complex(v) => Ok(Nd::new(
            a.dtype.real(),
            a.shape.clone(),
            Data::Float(v.iter().map(|z| z.im.atan2(z.re)).collect()),
        )),
        _ => {
            let l = pick_loop(FLOAT, &[a.dtype]).ok_or_else(|| not_supported("arctan2"))?;
            Ok(Nd::new(
                l,
                a.shape.clone(),
                Data::Float(a.to_f64().into_iter().map(|x| 0f64.atan2(x)).collect()),
            ))
        }
    }
}

/// `np.isnan` / `np.isinf` / `np.isfinite`.
pub fn classify(a: &Nd, what: &str) -> Nd {
    let f = |x: f64| match what {
        "nan" => x.is_nan(),
        "inf" => x.is_infinite(),
        _ => x.is_finite(),
    };
    let v = match &a.data {
        Data::Float(v) => v.iter().map(|x| f(*x)).collect(),
        Data::Complex(v) => v
            .iter()
            .map(|z| match what {
                "nan" => z.re.is_nan() || z.im.is_nan(),
                "inf" => z.re.is_infinite() || z.im.is_infinite(),
                _ => z.re.is_finite() && z.im.is_finite(),
            })
            .collect(),
        _ => vec![what == "finite"; a.size()],
    };
    Nd::bools(a.shape.clone(), v)
}

/// `np.isneginf` / `np.isposinf`.
pub fn signed_inf(a: &Nd, positive: bool) -> Result<Nd, String> {
    if a.fam() == Fam::Complex {
        return Err(format!(
            "This operation is not supported for {} values because it would be ambiguous.",
            a.dtype.name()
        ));
    }
    let v = match &a.data {
        Data::Float(v) => v.iter().map(|x| x.is_infinite() && (*x > 0.0) == positive).collect(),
        _ => vec![false; a.size()],
    };
    Ok(Nd::bools(a.shape.clone(), v))
}

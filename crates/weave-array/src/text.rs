// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Elements as text, the way a table display shows them: what
//! the V6 `table_source.py` (`format_cell`) gave in Python, so a
//! table reads the same in Qt and in a front end of the control API. A
//! real float is `f"{x:.6g}"`, every other element is Python's `str`
//! (`true`, `3`, `(1+2j)`).

use crate::array::{Array, DType};

/// Python's `f"{x:.6g}"`.
pub fn g6(x: f64) -> String {
    g(x, 6)
}

/// Python's `f"{x:.{precision}g}"` (`precision` ≥ 1).
pub fn g(x: f64, precision: usize) -> String {
    let p = precision.max(1);
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    // Rounded to `p` significant digits first: the exponent is the
    // rounded number's (9.9999996 is 10, not 9.99999...).
    let sci = format!("{:.*e}", p - 1, x);
    let (mantissa, exp) = sci.split_once('e').expect("LowerExp has an exponent");
    let exp: i32 = exp.parse().expect("an integer exponent");
    if exp < -4 || exp >= p as i32 {
        let m = strip_zeros(mantissa);
        let sign = if exp < 0 { '-' } else { '+' };
        return format!("{m}e{sign}{:02}", exp.unsigned_abs());
    }
    let decimals = (p as i32 - 1 - exp).max(0) as usize;
    strip_zeros(&format!("{x:.decimals$}")).to_string()
}

fn strip_zeros(s: &str) -> &str {
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { s }
}

/// Python's `repr` of a float without the `.0` it adds to a whole number:
/// how `str(complex)` writes each part (`1`, `0.5`, `1e+16`).
fn repr_part(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let sci = format!("{:e}", x.abs());
    let (mantissa, exp) = sci.split_once('e').expect("LowerExp has an exponent");
    let exp: i32 = exp.parse().expect("an integer exponent");
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let n = digits.len() as i32;
    let sign = if x < 0.0 { "-" } else { "" };
    let body = if !(-4..16).contains(&exp) {
        let m = if n > 1 { format!("{}.{}", &digits[..1], &digits[1..]) } else { digits.clone() };
        format!("{m}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.unsigned_abs())
    } else if exp >= n - 1 {
        format!("{digits}{}", "0".repeat((exp - n + 1) as usize))
    } else if exp >= 0 {
        let (a, b) = digits.split_at((exp + 1) as usize);
        format!("{a}.{b}")
    } else {
        format!("0.{}{digits}", "0".repeat((-exp - 1) as usize))
    };
    format!("{sign}{body}")
}

/// Python's `str(complex(re, im))`: `(1+2j)`, or `2j` with no real part.
pub fn complex_str(re: f64, im: f64) -> String {
    let imag = repr_part(im);
    if re == 0.0 && !re.is_sign_negative() {
        return format!("{imag}j");
    }
    let signed = if imag.starts_with('-') { imag } else { format!("+{imag}") };
    format!("({}{signed}j)", repr_part(re))
}

impl Array {
    /// The table a display lays this array out as: `(rows, columns)`. A
    /// scalar is one cell, a vector one column, and an N-D array keeps its
    /// first axis as rows and its others flattened into columns.
    pub fn grid(&self) -> (usize, usize) {
        match self.shape() {
            [] => (1, 1),
            [n] => (*n, 1),
            [n, rest @ ..] => (*n, rest.iter().product()),
        }
    }

    /// The element at grid cell (*row*, *col*) as text (see the module);
    /// a null row is empty.
    pub fn cell_text(&self, row: usize, col: usize) -> String {
        let (_, cols) = self.grid();
        if self.ndim() > 0 && !self.is_valid(row) {
            return String::new();
        }
        let i = row * cols + col;
        let size = self.dtype().size();
        let b = &self.bytes()[i * size..(i + 1) * size];
        macro_rules! int {
            ($t:ty) => {
                <$t>::from_le_bytes(b.try_into().unwrap()).to_string()
            };
        }
        let f32_at = |b: &[u8]| f32::from_le_bytes(b.try_into().unwrap()) as f64;
        let f64_at = |b: &[u8]| f64::from_le_bytes(b.try_into().unwrap());
        match self.dtype() {
            DType::Bool => (if b[0] != 0 { "true" } else { "false" }).into(),
            DType::I8 => int!(i8),
            DType::I16 => int!(i16),
            DType::I32 => int!(i32),
            DType::I64 => int!(i64),
            DType::U8 => int!(u8),
            DType::U16 => int!(u16),
            DType::U32 => int!(u32),
            DType::U64 => int!(u64),
            DType::F32 => g6(f32_at(b)),
            DType::F64 => g6(f64_at(b)),
            DType::C64 => complex_str(f32_at(&b[..4]), f32_at(&b[4..])),
            DType::C128 => complex_str(f64_at(&b[..8]), f64_at(&b[8..])),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::array::Complex64;

    #[test]
    fn g6_is_pythons_six_significant_digits() {
        let cases = [
            (2.5, "2.5"),
            (1.0 / 3.0, "0.333333"),
            (2.0, "2"),
            (1e-9, "1e-09"),
            (123456.0, "123456"),
            (1234567.0, "1.23457e+06"),
            (3e6, "3e+06"),
            (0.0001, "0.0001"),
            (0.00001234, "1.234e-05"),
            (9.9999996, "10"),
            (999999.5, "1e+06"),
            (-0.5, "-0.5"),
            (0.0, "0"),
            (-0.0, "-0"),
            (1e300, "1e+300"),
            (f64::NAN, "nan"),
            (f64::NEG_INFINITY, "-inf"),
        ];
        for (x, want) in cases {
            assert_eq!(g6(x), want, "{x}");
        }
    }

    #[test]
    fn complex_numbers_read_as_pythons_str() {
        assert_eq!(complex_str(1.0, 2.0), "(1+2j)");
        assert_eq!(complex_str(1.5, -0.25), "(1.5-0.25j)");
        assert_eq!(complex_str(0.0, 2.0), "2j");
        assert_eq!(complex_str(-0.0, 1.0), "(-0+1j)");
        assert_eq!(complex_str(1e16, 1.0), "(1e+16+1j)");
        assert_eq!(complex_str(1.0, f64::NAN), "(1+nanj)");
    }

    #[test]
    fn an_array_is_a_grid_of_rows_by_flattened_columns() {
        let a = Array::from_vec((0..24i64).collect(), vec![2, 3, 4]).unwrap();
        assert_eq!(a.grid(), (2, 12));
        assert_eq!(a.cell_text(1, 11), "23");
        assert_eq!(Array::vector(vec![0.5f64, 2.0]).grid(), (2, 1));
        assert_eq!(Array::vector(vec![0.5f64, 2.0]).cell_text(1, 0), "2");
        let scalar = Array::from_vec(vec![1.0f64 / 3.0], vec![]).unwrap();
        assert_eq!((scalar.grid(), scalar.cell_text(0, 0).as_str()), ((1, 1), "0.333333"));
        assert_eq!(Array::vector(vec![true, false]).cell_text(0, 0), "true");
        assert_eq!(Array::vector(vec![true, false]).cell_text(1, 0), "false");
        assert_eq!(Array::vector(vec![0.1f32]).cell_text(0, 0), "0.1");
        assert_eq!(Array::vector(vec![Complex64 { re: 1.0, im: 2.0 }]).cell_text(0, 0), "(1+2j)");
    }
}

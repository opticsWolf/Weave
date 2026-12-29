// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! NumPy's reductions over [`Nd`]: `sum` and `prod` with NumPy's result
//! dtypes, `mean`, `var` and `std` as `numpy/_core/_methods.py` computes
//! them, the `nan*` variants as `numpy/lib/_nanfunctions_impl.py`, and
//! `median` / `percentile` (the linear method).
//!
//! A float sum is NumPy's: along a contiguous lane the first element plus
//! the pairwise sum of the rest (`pairwise_sum` in `loops_utils.h`), and
//! across lanes element by element in order. `float32` sums round to
//! `f32` after every addition, as NumPy's `float` accumulator does.

use num_complex::Complex64 as C;
use weave_array::DType;

use crate::nd::{Data, Fam, Nd, lanes, reduced_shape, round_f, wrap};

/// An axis argument: `None` reduces over the flattened array.
pub type Axis = Option<usize>;

/// NumPy's `pairwise_sum` of *a* (8 accumulators below 128 elements).
pub fn pairwise(a: &[f64], r: impl Fn(f64) -> f64 + Copy) -> f64 {
    let n = a.len();
    if n < 8 {
        let mut res = 0.0;
        for x in a {
            res = r(res + x);
        }
        res
    } else if n <= 128 {
        let mut acc = [0.0; 8];
        acc.copy_from_slice(&a[..8]);
        let mut i = 8;
        while i < n - (n % 8) {
            for k in 0..8 {
                acc[k] = r(acc[k] + a[i + k]);
            }
            i += 8;
        }
        let mut res =
            r(r(r(acc[0] + acc[1]) + r(acc[2] + acc[3])) + r(r(acc[4] + acc[5]) + r(acc[6] + acc[7])));
        while i < n {
            res = r(res + a[i]);
            i += 1;
        }
        res
    } else {
        let mut n2 = n / 2;
        n2 -= n2 % 8;
        r(pairwise(&a[..n2], r) + pairwise(&a[n2..], r))
    }
}

/// `np.add.reduce` of one contiguous lane: the pairwise sum of the whole
/// lane (checked against NumPy 2: not the first element plus the rest).
pub fn lane_sum(a: &[f64], r: impl Fn(f64) -> f64 + Copy) -> f64 {
    match a {
        [] => 0.0,
        [x] => *x,
        _ => pairwise(a, r),
    }
}

fn rounder(d: DType) -> impl Fn(f64) -> f64 + Copy {
    let f32 = matches!(d, DType::F32 | DType::C64);
    move |x| if f32 { x as f32 as f64 } else { x }
}

/// The dtype `np.sum` / `np.prod` gives *d*: small integers widen to the
/// platform integer (`int64` / `uint64`), bool to `int64`.
pub fn sum_dtype(d: DType) -> DType {
    use DType::*;
    match d {
        Bool | I8 | I16 | I32 => I64,
        U8 | U16 | U32 => U64,
        other => other,
    }
}

/// The lanes of the reduction of *shape* over *axis*, and whether they run
/// along the contiguous (last) axis.
fn reduction_lanes(shape: &[usize], axis: Axis) -> (Vec<Vec<usize>>, bool) {
    match axis {
        None => (vec![(0..shape.iter().product()).collect()], true),
        Some(a) => (lanes(shape, a), a + 1 == shape.len() || shape[a + 1..].iter().product::<usize>() == 1),
    }
}

/// Float sum of the lanes of *v*: pairwise along a contiguous lane,
/// element by element across lanes.
fn float_sums(v: &[f64], lanes: &[Vec<usize>], contiguous: bool, r: impl Fn(f64) -> f64 + Copy) -> Vec<f64> {
    lanes
        .iter()
        .map(|lane| {
            let xs: Vec<f64> = lane.iter().map(|i| v[*i]).collect();
            if contiguous {
                lane_sum(&xs, r)
            } else {
                xs.iter().skip(1).fold(xs.first().copied().unwrap_or(0.0), |acc, x| r(acc + x))
            }
        })
        .collect()
}

/// `np.sum(a, axis, keepdims)` (with `dtype` forcing the accumulator).
pub fn sum(a: &Nd, axis: Axis, keepdims: bool, dtype: Option<DType>) -> Nd {
    let d = dtype.unwrap_or_else(|| sum_dtype(a.dtype));
    let a = a.astype(d);
    let shape = reduced_shape(&a.shape, axis, keepdims);
    let (lanes, contiguous) = reduction_lanes(&a.shape, axis);
    let data = match &a.data {
        Data::Bool(v) => Data::Bool(lanes.iter().map(|l| l.iter().any(|i| v[*i])).collect()),
        Data::Int(v) => Data::Int(
            lanes.iter().map(|l| wrap(d, l.iter().fold(0i64, |acc, i| acc.wrapping_add(v[*i])))).collect(),
        ),
        Data::Float(v) => Data::Float(float_sums(v, &lanes, contiguous, rounder(d))),
        Data::Complex(v) => {
            let re: Vec<f64> = v.iter().map(|z| z.re).collect();
            let im: Vec<f64> = v.iter().map(|z| z.im).collect();
            let r = float_sums(&re, &lanes, contiguous, rounder(d));
            let i = float_sums(&im, &lanes, contiguous, rounder(d));
            Data::Complex(r.into_iter().zip(i).map(|(a, b)| C::new(a, b)).collect())
        }
    };
    Nd::new(d, shape, data)
}

/// `np.prod(a, axis, keepdims)`.
pub fn prod(a: &Nd, axis: Axis, keepdims: bool) -> Nd {
    let d = sum_dtype(a.dtype);
    let a = a.astype(d);
    let shape = reduced_shape(&a.shape, axis, keepdims);
    let (lanes, _) = reduction_lanes(&a.shape, axis);
    let r = rounder(d);
    let data = match &a.data {
        Data::Bool(v) => Data::Bool(lanes.iter().map(|l| l.iter().all(|i| v[*i])).collect()),
        Data::Int(v) => Data::Int(
            lanes.iter().map(|l| wrap(d, l.iter().fold(1i64, |acc, i| acc.wrapping_mul(v[*i])))).collect(),
        ),
        Data::Float(v) => {
            Data::Float(lanes.iter().map(|l| l.iter().fold(1.0, |acc, i| r(acc * v[*i]))).collect())
        }
        Data::Complex(v) => Data::Complex(
            lanes
                .iter()
                .map(|l| {
                    l.iter().fold(C::new(1.0, 0.0), |acc, i| {
                        let p = acc * v[*i];
                        C::new(r(p.re), r(p.im))
                    })
                })
                .collect(),
        ),
    };
    Nd::new(d, shape, data)
}

/// `np.trace(a)` over the first two axes (`offset=0`).
/// When `keepdims` is true, the two summed axes remain as size `1`.
pub fn trace(a: &Nd, keepdims: bool) -> Result<Nd, String> {
    if a.ndim() < 2 {
        return Err(format!("Cannot compute trace of a {}-D array. Provide at least a 2-D array.", a.ndim()));
    }
    let d = sum_dtype(a.dtype);
    let diag = a.shape[0].min(a.shape[1]);
    let rest = &a.shape[2..];
    let inner: usize = rest.iter().product();
    let s1 = a.shape[1] * inner;
    let mut idx = Vec::with_capacity(diag * inner);
    for i in 0..diag {
        let base = i * (s1 + inner);
        idx.extend(base..base + inner);
    }
    let out_shape = if keepdims {
        let mut s = vec![1, 1];
        s.extend_from_slice(rest);
        s
    } else {
        rest.to_vec()
    };
    if diag == 0 {
        return Ok(Nd::new(d, out_shape, Data::Float(vec![0.0; inner])));
    }
    let taken = a.take(&idx, vec![diag, inner]);
    let summed = sum(&taken, Some(0), false, Some(d));
    Ok(summed.reshaped(out_shape))
}

/// `np.min` / `np.max` (`max`: true), NaN propagating; an empty lane is
/// NumPy's error.
pub fn extreme(a: &Nd, axis: Axis, keepdims: bool, max: bool, skip_nan: bool) -> Result<Nd, String> {
    let shape = reduced_shape(&a.shape, axis, keepdims);
    let (lanes, _) = reduction_lanes(&a.shape, axis);
    if lanes.iter().any(|l| l.is_empty()) || lanes.is_empty() && a.size() == 0 {
        let name = if max { "maximum" } else { "minimum" };
        return Err(format!("Cannot compute {name} of an empty array."));
    }
    let data = match &a.data {
        Data::Bool(v) => Data::Bool(
            lanes
                .iter()
                .map(|l| if max { l.iter().any(|i| v[*i]) } else { l.iter().all(|i| v[*i]) })
                .collect(),
        ),
        Data::Int(v) => {
            let unsigned = crate::nd::is_unsigned(a.dtype);
            let key = |x: i64| if unsigned { x as u64 as i128 } else { x as i128 };
            Data::Int(
                lanes
                    .iter()
                    .map(|l| {
                        let it = l.iter().map(|i| v[*i]);
                        if max {
                            it.max_by_key(|x| key(*x)).unwrap()
                        } else {
                            it.min_by_key(|x| key(*x)).unwrap()
                        }
                    })
                    .collect(),
            )
        }
        Data::Float(v) => Data::Float(
            lanes
                .iter()
                .map(|l| {
                    let xs = l.iter().map(|i| v[*i]);
                    let mut out: Option<f64> = None;
                    for x in xs {
                        if x.is_nan() {
                            if skip_nan {
                                continue;
                            }
                            return f64::NAN;
                        }
                        out = Some(match out {
                            None => x,
                            Some(o) if (max && x > o) || (!max && x < o) => x,
                            Some(o) => o,
                        });
                    }
                    out.unwrap_or(f64::NAN)
                })
                .collect(),
        ),
        Data::Complex(v) => Data::Complex(
            lanes
                .iter()
                .map(|l| {
                    let mut out: Option<C> = None;
                    for z in l.iter().map(|i| v[*i]) {
                        if z.re.is_nan() || z.im.is_nan() {
                            if skip_nan {
                                continue;
                            }
                            return z;
                        }
                        out = Some(match out {
                            None => z,
                            Some(o)
                                if (max && crate::ufunc::c_lt(o, z))
                                    || (!max && crate::ufunc::c_lt(z, o)) =>
                            {
                                z
                            }
                            Some(o) => o,
                        });
                    }
                    out.unwrap_or(C::new(f64::NAN, f64::NAN))
                })
                .collect(),
        ),
    };
    Ok(Nd::new(a.dtype, shape, data))
}

/// `np.any` / `np.all`.
pub fn any_all(a: &Nd, axis: Axis, keepdims: bool, all: bool) -> Nd {
    let shape = reduced_shape(&a.shape, axis, keepdims);
    let (lanes, _) = reduction_lanes(&a.shape, axis);
    let b = a.to_bool();
    let v =
        lanes.iter().map(|l| if all { l.iter().all(|i| b[*i]) } else { l.iter().any(|i| b[*i]) }).collect();
    Nd::bools(shape, v)
}

/// The number of elements each lane of the reduction over *axis* has.
fn count(shape: &[usize], axis: Axis) -> usize {
    match axis {
        None => shape.iter().product(),
        Some(a) => shape[a],
    }
}

/// The float dtype `np.mean` computes *d* in.
pub fn mean_dtype(d: DType) -> DType {
    match crate::nd::fam(d) {
        Fam::Bool | Fam::Int => DType::F64,
        _ => d,
    }
}

/// `np.mean(a, axis, keepdims)`.
pub fn mean(a: &Nd, axis: Axis, keepdims: bool) -> Nd {
    let d = mean_dtype(a.dtype);
    let n = count(&a.shape, axis) as f64;
    let s = sum(a, axis, keepdims, Some(d));
    divide(&s, &vec![n; s.size()])
}

/// *s* divided elementwise by *n* (rounded to *s*'s dtype).
fn divide(s: &Nd, n: &[f64]) -> Nd {
    let r = rounder(s.dtype);
    let data = match &s.data {
        Data::Float(v) => Data::Float(v.iter().zip(n).map(|(x, k)| r(x / r(*k))).collect()),
        Data::Complex(v) => {
            Data::Complex(v.iter().zip(n).map(|(z, k)| C::new(r(z.re / r(*k)), r(z.im / r(*k)))).collect())
        }
        _ => unreachable!("a mean is a float"),
    };
    Nd::new(s.dtype, s.shape.clone(), data)
}

/// The squared deviations of *a* (as float or complex) from *mean*
/// (shaped with kept dimensions), in *a*'s float dtype.
fn squared_deviations(a: &Nd, mean: &Nd, mask: Option<&[bool]>) -> Nd {
    let shape = a.shape.clone();
    let idx = crate::nd::broadcast_index(&mean.shape, &shape);
    let real = mean.dtype.real();
    let r = rounder(mean.dtype);
    let v = match (&a.astype(mean.dtype).data, &mean.data) {
        (Data::Float(x), Data::Float(m)) => {
            x.iter().zip(&idx).map(|(x, j)| r(x - m[*j])).map(|d| r(d * d)).collect::<Vec<f64>>()
        }
        (Data::Complex(x), Data::Complex(m)) => x
            .iter()
            .zip(&idx)
            .map(|(x, j)| {
                let d = x - m[*j];
                let (re, im) = (r(d.re), r(d.im));
                r(r(re * re) + r(im * im))
            })
            .collect(),
        _ => unreachable!("a mean is a float"),
    };
    let v = match mask {
        Some(m) => v.into_iter().zip(m).map(|(x, nan)| if *nan { 0.0 } else { x }).collect(),
        None => v,
    };
    Nd::new(real, shape, Data::Float(v))
}

/// `np.var(a, axis, ddof=0, keepdims)` (`std`: its square root).
pub fn var(a: &Nd, axis: Axis, keepdims: bool, std: bool) -> Nd {
    let n = count(&a.shape, axis);
    let m = mean(a, axis, true);
    let x = squared_deviations(a, &m, None);
    let s = sum(&x, axis, keepdims, Some(x.dtype));
    let mut out = divide(&s, &vec![n as f64; s.size()]);
    if std {
        let r = rounder(out.dtype);
        out = Nd::new(
            out.dtype,
            out.shape.clone(),
            Data::Float(out.to_f64().into_iter().map(|v| r(v.sqrt())).collect()),
        );
    }
    out
}

/// *a* with its NaNs replaced by zero, and where they were
/// (`_replace_nan`); integers have none.
pub fn replace_nan(a: &Nd) -> (Nd, Vec<bool>) {
    match &a.data {
        Data::Float(v) => {
            let mask: Vec<bool> = v.iter().map(|x| x.is_nan()).collect();
            let v = v.iter().map(|x| if x.is_nan() { 0.0 } else { *x }).collect();
            (Nd::new(a.dtype, a.shape.clone(), Data::Float(v)), mask)
        }
        Data::Complex(v) => {
            let mask: Vec<bool> = v.iter().map(|z| z.re.is_nan() || z.im.is_nan()).collect();
            let v = v
                .iter()
                .map(|z| if z.re.is_nan() || z.im.is_nan() { C::new(0.0, 0.0) } else { *z })
                .collect();
            (Nd::new(a.dtype, a.shape.clone(), Data::Complex(v)), mask)
        }
        _ => (a.clone(), vec![false; a.size()]),
    }
}

/// `np.nansum`.
pub fn nansum(a: &Nd, axis: Axis, keepdims: bool) -> Nd {
    sum(&replace_nan(a).0, axis, keepdims, None)
}

/// `np.nanprod`.
pub fn nanprod(a: &Nd, axis: Axis, keepdims: bool) -> Nd {
    let (b, mask) = replace_nan(a);
    let b = match &b.data {
        Data::Float(v) => Nd::new(
            b.dtype,
            b.shape.clone(),
            Data::Float(v.iter().zip(&mask).map(|(x, m)| if *m { 1.0 } else { *x }).collect()),
        ),
        Data::Complex(v) => Nd::new(
            b.dtype,
            b.shape.clone(),
            Data::Complex(v.iter().zip(&mask).map(|(x, m)| if *m { C::new(1.0, 0.0) } else { *x }).collect()),
        ),
        _ => b,
    };
    prod(&b, axis, keepdims)
}

/// The non-NaN count of each lane, shaped as the reduction.
fn counts(mask: &[bool], shape: &[usize], axis: Axis) -> Vec<f64> {
    let (lanes, _) = reduction_lanes(shape, axis);
    lanes.iter().map(|l| l.iter().filter(|i| !mask[**i]).count() as f64).collect()
}

/// `np.nanmean`.
pub fn nanmean(a: &Nd, axis: Axis, keepdims: bool) -> Nd {
    if !matches!(a.fam(), Fam::Float | Fam::Complex) {
        return mean(a, axis, keepdims);
    }
    let (b, mask) = replace_nan(a);
    let cnt = counts(&mask, &a.shape, axis);
    let tot = sum(&b, axis, keepdims, None);
    divide(&tot, &cnt)
}

/// `np.nanvar` / `np.nanstd` (ddof 0).
pub fn nanvar(a: &Nd, axis: Axis, keepdims: bool, std: bool) -> Nd {
    if !matches!(a.fam(), Fam::Float | Fam::Complex) {
        return var(a, axis, keepdims, std);
    }
    let (b, mask) = replace_nan(a);
    let cnt = counts(&mask, &a.shape, axis);
    let avg = divide(&sum(&b, axis, true, None), &cnt);
    let sqr = squared_deviations(&b, &avg, Some(&mask));
    let s = sum(&sqr, axis, keepdims, None);
    let mut out = divide(&s, &cnt);
    if std {
        let r = rounder(out.dtype);
        out = Nd::new(
            out.dtype,
            out.shape.clone(),
            Data::Float(out.to_f64().into_iter().map(|v| r(v.sqrt())).collect()),
        );
    }
    out
}

/// The elements of each lane, as floats.
fn lane_values(a: &Nd, axis: Axis) -> Vec<Vec<f64>> {
    let v = a.to_f64();
    reduction_lanes(&a.shape, axis).0.into_iter().map(|l| l.into_iter().map(|i| v[i]).collect()).collect()
}

/// NumPy's `_lerp(a, b, t)`, each array step rounded by *r* (the array's
/// dtype); `t` itself stays `float64`.
fn lerp_in(a: f64, b: f64, t: f64, r: impl Fn(f64) -> f64) -> f64 {
    let diff = r(b - a);
    if t >= 0.5 { r(b - r(diff * (1.0 - t))) } else { r(a + r(diff * t)) }
}

/// NumPy's `_lerp(a, b, t)` in `float64`.
pub fn lerp(a: f64, b: f64, t: f64) -> f64 {
    lerp_in(a, b, t, |x| x)
}

/// The *q*-quantile (0..=1) of sorted *xs* by NumPy's linear method; NaN
/// when *xs* holds one (sorted last).
pub fn quantile_sorted(xs: &[f64], q: f64) -> f64 {
    quantile_sorted_in(xs, q, DType::F64)
}

/// [`quantile_sorted`], interpolated in the float dtype *d*.
pub fn quantile_sorted_in(xs: &[f64], q: f64, d: DType) -> f64 {
    let n = xs.len();
    if n == 0 {
        return f64::NAN;
    }
    if xs[n - 1].is_nan() {
        return f64::NAN;
    }
    // The linear method's virtual index: `(n - 1) * q`.
    let virt = (n - 1) as f64 * q;
    let (prev, next) = if virt >= (n - 1) as f64 {
        (n - 1, n - 1)
    } else if virt < 0.0 {
        (0, 0)
    } else {
        let p = virt.floor() as usize;
        (p, p + 1)
    };
    let gamma = virt - virt.floor();
    lerp_in(xs[prev], xs[next], gamma, rounder(d))
}

/// Sorted ascending with NaNs last (NumPy's sort order).
pub fn sort_f64(xs: &mut [f64]) {
    xs.sort_by(|a, b| match (a.is_nan(), b.is_nan()) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        _ => a.partial_cmp(b).unwrap(),
    });
}

/// The float dtype a percentile or median of *d* comes back in.
fn quantile_dtype(d: DType) -> DType {
    match d {
        DType::F32 => DType::F32,
        _ => DType::F64,
    }
}

fn lanes_map(a: &Nd, axis: Axis, keepdims: bool, f: impl Fn(Vec<f64>) -> f64) -> Nd {
    let d = quantile_dtype(a.dtype);
    let shape = reduced_shape(&a.shape, axis, keepdims);
    let v = lane_values(a, axis).into_iter().map(|l| round_f(d, f(l))).collect();
    Nd::new(d, shape, Data::Float(v))
}

/// `np.percentile(a, q, axis, keepdims)` (linear).
pub fn percentile(a: &Nd, q: f64, axis: Axis, keepdims: bool, skip_nan: bool) -> Nd {
    let q = q / 100.0;
    let d = quantile_dtype(a.dtype);
    lanes_map(a, axis, keepdims, |mut l| {
        if skip_nan {
            l.retain(|x| !x.is_nan());
        }
        sort_f64(&mut l);
        quantile_sorted_in(&l, q, d)
    })
}

/// `np.median(a, axis, keepdims)`: the middle element, or the mean of the
/// two middle ones.
pub fn median(a: &Nd, axis: Axis, keepdims: bool, skip_nan: bool) -> Nd {
    lanes_map(a, axis, keepdims, |mut l| {
        if skip_nan {
            l.retain(|x| !x.is_nan());
        }
        sort_f64(&mut l);
        let n = l.len();
        if n == 0 || l[n - 1].is_nan() {
            return f64::NAN;
        }
        if n % 2 == 1 { l[n / 2] } else { (l[n / 2 - 1] + l[n / 2]) / 2.0 }
    })
}

#!/usr/bin/env python3
"""Generate SciPy/NumPy reference fixtures for weave-nodes-array's science nodes.

Run with:
    D:/User/Documents/Python/Weave/.venv-dev/Scripts/python.exe \
        crates/weave-nodes-array/science_reference.py

Writes `crates/weave-nodes-array/tests/fixtures/science_reference.json`.
"""

from __future__ import annotations

import json
from pathlib import Path

import numpy as np
from scipy import integrate, interpolate, optimize, signal


def to_list(arr):
    return [float(v) for v in np.asarray(arr, dtype=np.float64)]


def to_complex_list(arr):
    return [[float(z.real), float(z.imag)] for z in np.asarray(arr, dtype=np.complex128)]


def build_curve_fit():
    cases = {}

    # Linear (exact least squares via polyfit)
    x = np.array([0.0, 1.0, 2.0, 3.0, 4.0, 5.0])
    y = np.array([2.1, 4.9, 8.2, 10.8, 14.1, 17.0])
    slope, intercept = np.polyfit(x, y, 1)
    fitted = slope * x + intercept
    ss_res = float(np.sum((y - fitted) ** 2))
    ss_tot = float(np.sum((y - np.mean(y)) ** 2))
    cases["linear"] = {
        "x": to_list(x),
        "y": to_list(y),
        "params": {"slope": float(slope), "intercept": float(intercept)},
        "fitted": to_list(fitted),
        "r_squared": 1.0 - ss_res / ss_tot,
    }

    # Polynomial degree 3 (with large x offset to test scaling stability)
    x = np.linspace(1e5, 1e5 + 10.0, 15)
    t = x - 1e5
    y = 3.0 - 2.0 * t + 0.5 * t**2 - 0.04 * t**3
    coeffs_desc = np.polyfit(t, y, 3)
    fitted = np.polyval(coeffs_desc, t)
    cases["poly3_offset"] = {
        "x": to_list(x),
        "y": to_list(y),
        "degree": 3,
        "fitted": to_list(fitted),
        "r_squared": 1.0,
    }

    # Polynomial degree 5 noisy
    x = np.array([-3.0, -2.5, -2.0, -1.5, -1.0, -0.5, 0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0])
    y = np.array([
        -12.1, -6.4, -2.8, -0.9, 0.1, 0.5, 1.0, 1.4, 2.2, 3.1, 5.0, 8.9, 15.2
    ])
    coeffs_desc = np.polyfit(x, y, 5)
    coeffs_asc = list(reversed(to_list(coeffs_desc)))
    fitted = np.polyval(coeffs_desc, x)
    ss_res = float(np.sum((y - fitted) ** 2))
    ss_tot = float(np.sum((y - np.mean(y)) ** 2))
    cases["poly5"] = {
        "x": to_list(x),
        "y": to_list(y),
        "degree": 5,
        "params": {f"c{i}": c for i, c in enumerate(coeffs_asc)},
        "fitted": to_list(fitted),
        "r_squared": 1.0 - ss_res / ss_tot,
    }

    # Exponential: a * exp(b * x)
    x = np.array([0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0])
    y = 2.5 * np.exp(0.7 * x) + np.array([0.05, -0.04, 0.02, 0.08, -0.1, 0.03, 0.05])
    popt, _ = optimize.curve_fit(lambda t, a, b: a * np.exp(b * t), x, y, p0=[2.0, 0.6])
    fitted = popt[0] * np.exp(popt[1] * x)
    ss_res = float(np.sum((y - fitted) ** 2))
    ss_tot = float(np.sum((y - np.mean(y)) ** 2))
    cases["exponential"] = {
        "x": to_list(x),
        "y": to_list(y),
        "params": {"amplitude": float(popt[0]), "rate": float(popt[1])},
        "fitted": to_list(fitted),
        "r_squared": 1.0 - ss_res / ss_tot,
    }

    # Power: a * x^b
    x = np.array([1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0])
    y = 3.2 * np.power(x, 1.5) + np.array([0.1, -0.2, 0.3, -0.1, 0.2, -0.4, 0.2])
    popt, _ = optimize.curve_fit(lambda t, a, b: a * np.power(t, b), x, y, p0=[3.0, 1.5])
    fitted = popt[0] * np.power(x, popt[1])
    ss_res = float(np.sum((y - fitted) ** 2))
    ss_tot = float(np.sum((y - np.mean(y)) ** 2))
    cases["power"] = {
        "x": to_list(x),
        "y": to_list(y),
        "params": {"scale": float(popt[0]), "exponent": float(popt[1])},
        "fitted": to_list(fitted),
        "r_squared": 1.0 - ss_res / ss_tot,
    }

    # Logarithmic: a * ln(x) + b
    x = np.array([0.5, 1.0, 2.0, 4.0, 8.0, 16.0])
    y = 4.2 * np.log(x) - 1.5 + np.array([0.05, -0.02, 0.04, -0.03, 0.02, -0.04])
    popt, _ = optimize.curve_fit(lambda t, a, b: a * np.log(t) + b, x, y)
    fitted = popt[0] * np.log(x) + popt[1]
    ss_res = float(np.sum((y - fitted) ** 2))
    ss_tot = float(np.sum((y - np.mean(y)) ** 2))
    cases["logarithmic"] = {
        "x": to_list(x),
        "y": to_list(y),
        "params": {"slope": float(popt[0]), "intercept": float(popt[1])},
        "fitted": to_list(fitted),
        "r_squared": 1.0 - ss_res / ss_tot,
    }

    # Gaussian: amplitude * exp(-0.5 * ((x - center) / width)^2) + offset
    x = np.linspace(-5.0, 5.0, 21)
    y = 7.5 * np.exp(-0.5 * ((x - 1.2) / 1.4) ** 2) + 2.0
    popt, _ = optimize.curve_fit(
        lambda t, a, c, w, o: a * np.exp(-0.5 * ((t - c) / w) ** 2) + o,
        x, y, p0=[7.0, 1.0, 1.5, 2.0],
    )
    fitted = popt[0] * np.exp(-0.5 * ((x - popt[1]) / popt[2]) ** 2) + popt[3]
    cases["gaussian"] = {
        "x": to_list(x),
        "y": to_list(y),
        "params": {
            "amplitude": float(popt[0]),
            "center": float(popt[1]),
            "width": float(abs(popt[2])),
            "offset": float(popt[3]),
        },
        "fitted": to_list(fitted),
        "r_squared": 1.0,
    }

    # Logistic: lower + (upper - lower) / (1 + exp(-steepness * (x - midpoint)))
    x = np.linspace(-6.0, 6.0, 25)
    y = 1.5 + (9.5 - 1.5) / (1.0 + np.exp(-1.1 * (x - 0.8)))
    popt, _ = optimize.curve_fit(
        lambda t, lo, hi, mid, k: lo + (hi - lo) / (1.0 + np.exp(-k * (t - mid))),
        x, y, p0=[1.0, 10.0, 1.0, 1.0],
    )
    fitted = popt[0] + (popt[1] - popt[0]) / (1.0 + np.exp(-popt[3] * (x - popt[2])))
    cases["logistic"] = {
        "x": to_list(x),
        "y": to_list(y),
        "params": {
            "lower": float(popt[0]),
            "upper": float(popt[1]),
            "midpoint": float(popt[2]),
            "steepness": float(popt[3]),
        },
        "fitted": to_list(fitted),
        "r_squared": 1.0,
    }

    return cases


def build_interpolate():
    # Unsorted x
    x_unsorted = np.array([3.0, 0.0, 5.0, 1.0, 2.0])
    y_unsorted = np.array([9.0, 0.0, 25.0, 1.0, 4.0])
    order = np.argsort(x_unsorted)
    x = x_unsorted[order]
    y = y_unsorted[order]
    new_x = np.array([0.0, 0.5, 1.5, 2.5, 4.0, 5.0])
    new_x_extrap = np.array([-1.0, 0.5, 2.5, 6.0])

    f_near = interpolate.interp1d(x, y, kind="nearest", bounds_error=False, fill_value=(y[0], y[-1]))
    f_lin = interpolate.interp1d(x, y, kind="linear", fill_value="extrapolate")
    f_cubic = interpolate.CubicSpline(x, y, bc_type="natural", extrapolate=True)
    f_pchip = interpolate.PchipInterpolator(x, y, extrapolate=True)

    return {
        "x_unsorted": to_list(x_unsorted),
        "y_unsorted": to_list(y_unsorted),
        "new_x": to_list(new_x),
        "new_x_extrap": to_list(new_x_extrap),
        "nearest": to_list(f_near(new_x)),
        "nearest_hold": to_list(f_near(new_x_extrap)),
        "linear": to_list(f_lin(new_x)),
        "linear_extrap": to_list(f_lin(new_x_extrap)),
        "cubic": to_list(f_cubic(new_x)),
        "cubic_extrap": to_list(f_cubic(new_x_extrap)),
        "pchip": to_list(f_pchip(new_x)),
        "pchip_extrap": to_list(f_pchip(new_x_extrap)),
    }


def build_fourier():
    cases = {}
    # Pure sine even length (n=64, fs=64, f=7 Hz, amp=1)
    n = 64
    fs = 64.0
    t = np.arange(n) / fs
    sig = 0.5 + 1.0 * np.sin(2.0 * np.pi * 7.0 * t) + 0.25 * np.cos(2.0 * np.pi * 32.0 * t)
    for win_name in ["none", "hann", "hamming", "blackman"]:
        if win_name == "none":
            w = np.ones(n)
        elif win_name == "hann":
            w = signal.windows.hann(n, sym=False)
        elif win_name == "hamming":
            w = signal.windows.hamming(n, sym=False)
        else:
            w = signal.windows.blackman(n, sym=False)
        spec = np.fft.rfft(sig * w)
        freqs = np.fft.rfftfreq(n, d=1.0 / fs)
        cg = float(np.sum(w))
        amp = np.abs(spec) / cg
        amp[1:-1] *= 2.0
        phase = np.angle(spec)
        cases[f"even_{win_name}"] = {
            "signal": to_list(sig),
            "sample_rate": fs,
            "window": win_name,
            "frequencies": to_list(freqs),
            "amplitude": to_list(amp),
            "phase": to_list(phase),
            "spectrum": to_complex_list(spec),
        }

    # Odd length (n=15, fs=30)
    n = 15
    fs = 30.0
    t = np.arange(n) / fs
    sig = 1.5 + np.sin(2.0 * np.pi * 6.0 * t)
    w = signal.windows.hann(n, sym=False)
    spec = np.fft.rfft(sig * w)
    freqs = np.fft.rfftfreq(n, d=1.0 / fs)
    cg = float(np.sum(w))
    amp = np.abs(spec) / cg
    amp[1:] *= 2.0
    phase = np.angle(spec)
    cases["odd_hann"] = {
        "signal": to_list(sig),
        "sample_rate": fs,
        "window": "hann",
        "frequencies": to_list(freqs),
        "amplitude": to_list(amp),
        "phase": to_list(phase),
        "spectrum": to_complex_list(spec),
    }

    # Complex signal (n=16, fs=16)
    n = 16
    fs = 16.0
    t = np.arange(n) / fs
    sig_c = np.exp(1j * 2.0 * np.pi * 3.0 * t) + 0.5 * np.exp(-1j * 2.0 * np.pi * 5.0 * t)
    spec = np.fft.fft(sig_c)
    freqs = np.fft.fftfreq(n, d=1.0 / fs)
    amp = np.abs(spec) / n
    phase = np.angle(spec)
    cases["complex_none"] = {
        "signal_complex": to_complex_list(sig_c),
        "sample_rate": fs,
        "window": "none",
        "frequencies": to_list(freqs),
        "amplitude": to_list(amp),
        "phase": to_list(phase),
        "spectrum": to_complex_list(spec),
    }
    return cases


def build_filter():
    fs = 100.0
    t = np.arange(120) / fs
    sig = np.sin(2.0 * np.pi * 3.0 * t) + 0.7 * np.sin(2.0 * np.pi * 25.0 * t) + 0.3 * np.cos(2.0 * np.pi * 40.0 * t)
    cases = {}
    specs = [
        ("lowpass_o4_zp", "lowpass", 4, 10.0, True),
        ("lowpass_o3_single", "lowpass", 3, 10.0, False),
        ("highpass_o4_zp", "highpass", 4, 15.0, True),
        ("highpass_o1_single", "highpass", 1, 15.0, False),
        ("bandpass_o3_zp", "bandpass", 3, [15.0, 35.0], True),
        ("bandpass_o2_single", "bandpass", 2, [15.0, 35.0], False),
        ("bandstop_o2_zp", "bandstop", 2, [15.0, 35.0], True),
        ("bandstop_o4_single", "bandstop", 4, [15.0, 35.0], False),
        ("lowpass_o8_zp", "lowpass", 8, 12.0, True),
    ]
    for name, btype, order, cutoff, zp in specs:
        sos = signal.butter(order, cutoff, btype=btype, fs=fs, output="sos")
        out = signal.sosfiltfilt(sos, sig) if zp else signal.sosfilt(sos, sig)
        cases[name] = {
            "signal": to_list(sig),
            "sample_rate": fs,
            "filter_type": btype,
            "order": order,
            "cutoff": cutoff,
            "zero_phase": zp,
            "filtered": to_list(out),
        }
    return cases


def build_find_peaks():
    y = np.array([0.0, 2.0, 5.0, 5.0, 5.0, 1.0, 3.0, 1.0, 6.0, 2.0, 4.0, 4.0, 0.0, 3.0, 1.0])
    p_all, _ = signal.find_peaks(y)
    p_h, _ = signal.find_peaks(y, height=4.0)
    p_d, _ = signal.find_peaks(y, distance=4)
    p_prom, props = signal.find_peaks(y, prominence=2.5)
    p_comb, _ = signal.find_peaks(y, height=3.0, distance=3, prominence=2.0)
    p_val, _ = signal.find_peaks(-y, prominence=1.5)
    # Plateau + equal peak prominence edge case
    y_eq = np.array([0.0, 5.0, 1.0, 5.0, 0.0, 8.0, 2.0, 5.0, 1.0, 5.0, 0.0])
    p_eq, pr_eq = signal.find_peaks(y_eq, prominence=0.0)
    return {
        "signal": to_list(y),
        "all": [int(i) for i in p_all],
        "height_4": [int(i) for i in p_h],
        "distance_4": [int(i) for i in p_d],
        "prominence_2_5": {
            "peaks": [int(i) for i in p_prom],
            "prominences": to_list(props["prominences"]),
        },
        "combined": [int(i) for i in p_comb],
        "valleys_prom_1_5": [int(i) for i in p_val],
        "equal_peaks_signal": to_list(y_eq),
        "equal_peaks": [int(i) for i in p_eq],
        "equal_peaks_prom": to_list(pr_eq["prominences"]),
    }


def build_integrate():
    x_even = np.array([0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0])
    y_even = x_even**2 + 1.0
    x_uneven = np.array([0.0, 0.3, 1.1, 1.4, 2.5, 3.0])
    y_uneven = np.sin(x_uneven) + 0.5
    x_desc = np.array([3.0, 2.1, 1.2, 0.5, 0.0])
    y_desc = np.exp(-x_desc)
    return {
        "even": {
            "x": to_list(x_even),
            "y": to_list(y_even),
            "trap_total": float(integrate.trapezoid(y_even, x_even)),
            "trap_running": to_list(integrate.cumulative_trapezoid(y_even, x_even, initial=0.0)),
            "simp_total": float(integrate.simpson(y_even, x=x_even)),
            "simp_running": to_list(integrate.cumulative_simpson(y_even, x=x_even, initial=0.0)),
        },
        "uneven_even_len": {
            "x": to_list(x_uneven),
            "y": to_list(y_uneven),
            "trap_total": float(integrate.trapezoid(y_uneven, x_uneven)),
            "trap_running": to_list(integrate.cumulative_trapezoid(y_uneven, x_uneven, initial=0.0)),
            "simp_total": float(integrate.simpson(y_uneven, x=x_uneven)),
            "simp_running": to_list(integrate.cumulative_simpson(y_uneven, x=x_uneven, initial=0.0)),
        },
        "desc": {
            "x": to_list(x_desc),
            "y": to_list(y_desc),
            "trap_total": float(integrate.trapezoid(y_desc, x_desc)),
            "trap_running": to_list(integrate.cumulative_trapezoid(y_desc, x_desc, initial=0.0)),
            "simp_total": float(integrate.simpson(y_desc, x=x_desc)),
        },
    }


def build_differentiate():
    x_even = np.array([0.0, 0.5, 1.0, 1.5, 2.0, 2.5])
    y_even = x_even**2 + 3.0 * x_even - 1.0
    x_uneven = np.array([0.0, 0.2, 0.9, 1.5, 3.0])
    y_uneven = 2.0 * x_uneven**2 - 0.5 * x_uneven + 1.0
    x_desc = np.array([3.0, 1.8, 1.0, 0.2, 0.0])
    y_desc = x_desc**2
    return {
        "even": {
            "x": to_list(x_even),
            "y": to_list(y_even),
            "slope": to_list(np.gradient(y_even, x_even, edge_order=2)),
        },
        "uneven": {
            "x": to_list(x_uneven),
            "y": to_list(y_uneven),
            "slope": to_list(np.gradient(y_uneven, x_uneven, edge_order=2)),
        },
        "desc": {
            "x": to_list(x_desc),
            "y": to_list(y_desc),
            "slope": to_list(np.gradient(y_desc, x_desc, edge_order=2)),
        },
    }


def main():
    out = {
        "numpy_version": np.__version__,
        "scipy_version": __import__("scipy").__version__,
        "curve_fit": build_curve_fit(),
        "interpolate": build_interpolate(),
        "fourier": build_fourier(),
        "filter": build_filter(),
        "find_peaks": build_find_peaks(),
        "integrate": build_integrate(),
        "differentiate": build_differentiate(),
    }
    target = Path(__file__).parent / "tests" / "fixtures" / "science_reference.json"
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(json.dumps(out, indent=1) + "\n", encoding="utf-8")
    print(f"Wrote {target}")


if __name__ == "__main__":
    main()

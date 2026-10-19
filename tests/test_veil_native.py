# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Veil's Solve as a native kernel (manifest P2, gate part three).

``rust/plugins/veil-kernels`` runs Veil's Solve on the ``navette`` crate,
compiled into ``weave_rs`` (``--features veil-kernels``). Veil's
``run_solve`` takes it when it is there, and ``VEIL_NATIVE=0`` keeps the
Python path (``navette-py``). The gate: the two agree within 1e-12 on
every channel -- over dispersion models, tables, roughness, incoherent and
graded films, angle sweeps, every observable family and every coherence
mode -- and the native path is faster per evaluation. The Veil checkout
comes from ``$WEAVE_PLUGIN_SOURCES``.
"""
from __future__ import annotations

import importlib
import os
import statistics
import sys
import time

import pytest

weave_rs = pytest.importorskip("weave_rs")
np = pytest.importorskip("numpy")
pytest.importorskip("navette")
if "veil.solve" not in weave_rs.kernels():
    pytest.skip("weave_rs built without veil-kernels", allow_module_level=True)

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


@pytest.fixture(scope="module")
def solver():
    """``veil.functions.solver``, imported from the checkout as the plugin
    host imports it (``weave.plugins.veil``)."""
    base = os.environ.get("WEAVE_PLUGIN_SOURCES")
    if not base or not os.path.isfile(os.path.join(base, "veil", "functions", "solver.py")):
        pytest.skip("no veil checkout (set WEAVE_PLUGIN_SOURCES)")
    import weave.plugins
    if base not in weave.plugins.__path__:
        weave.plugins.__path__.append(base)
    # The Qt-free layer only: functions/ imports without the node package.
    mod = importlib.import_module("weave.plugins.veil.functions.solver")
    if not hasattr(mod, "native_solve"):
        pytest.skip("a Veil without the native path")
    return mod


def _mat(name, model, **params):
    return {"name": name, "model": model, "params": params}


AIR = _mat("Air", "Konstant", n=1.0, k=0.0)
GLASS = _mat("Glass", "Konstant", n=1.52, k=0.0)
TIO2 = _mat("TiO2", "Cauchy", A=2.2, B=0.025, C=0.001)
SIO2 = _mat("SiO2", "Sellmeier", B1=0.6961663, C1=0.0046791, B2=0.4079426, C2=0.0135121,
            B3=0.8974794, C3=97.934)
ITO = _mat("ITO", "Drude", omega_p=2.0, gamma=0.12, epsilon_inf=3.9)
ABS = _mat("Absorber", "CauchyUrbach", A=1.9, B=0.02, C=0.0, alpha0=0.4, Eu=0.6, lambda_g=380.0)
TABLE = _mat("Tab", "Table", n_data=[[350.0, 500.0, 650.0, 900.0], [1.70, 1.66, 1.64, 1.63]],
             k_data=[[350.0, 500.0, 650.0, 900.0], [0.002, 0.001, 0.0, 0.0]])


def _layer(mat, t, **props):
    return {"material": mat, "thickness": t, **props}


def _stack(layers, substrate=GLASS):
    return {"ambient": AIR, "substrate": substrate, "layers": layers}


STRUCTURES = {
    "bare": _stack([]),
    "ar": _stack([_layer(_mat("MgF2", "Konstant", n=1.38, k=0.0), 99.6)]),
    "hl8": _stack([_layer(TIO2 if i % 2 == 0 else SIO2, 58.0 if i % 2 == 0 else 94.0) for i in range(8)]),
    "rough": _stack([_layer(TIO2, 60.0, roughness=2.5, rough_type=4),
                     _layer(SIO2, 95.0, roughness=1.0, rough_type=5),
                     _layer(ITO, 20.0)]),
    "absorbing": _stack([_layer(ABS, 150.0), _layer(TABLE, 80.0), _layer(SIO2, 40.0)]),
    "graded": _stack([_layer(TIO2, 120.0, inhomogen=True, inh_delta=0.05), _layer(SIO2, 80.0)]),
    "incoherent": _stack([_layer(TIO2, 60.0), _layer(SIO2, 2_000_000.0, coherent=False), _layer(TIO2, 60.0)]),
}

WL = np.linspace(380.0, 820.0, 89)
FAMILIES = ["rt", "absorption", "ellipsometry", "polarization", "phases", "amplitudes"]
MODES = ["front_block", "coherency_matrix", "fully_coherent"]


def _both(solver, monkeypatch, structure, wl, angles, **kw):
    monkeypatch.setenv("VEIL_NATIVE", "0")
    try:
        python = solver.run_solve(structure, wl, angles, **kw)
    except ValueError as exc:
        python = exc
    monkeypatch.setenv("VEIL_NATIVE", "1")
    try:
        native = solver.run_solve(structure, wl, angles, **kw)
    except ValueError as exc:
        native = exc
    return python, native


def _agree(python, native, where):
    if isinstance(python, Exception) or isinstance(native, Exception):
        assert type(python) is type(native), f"{where}: python {python!r}, native {native!r}"
        return 0
    assert list(python["channels"]) == list(native["channels"]), where
    worst = 0.0
    for name, p in python["channels"].items():
        n = native["channels"][name]
        p, n = np.asarray(p), np.asarray(n)
        assert p.shape == n.shape and p.dtype == n.dtype, f"{where} {name}: {p.shape}/{p.dtype} vs {n.shape}/{n.dtype}"
        both_nan = np.isnan(p) & np.isnan(n)
        diff = np.where(both_nan, 0.0, np.abs(p - n))
        worst = max(worst, float(np.max(diff)) if diff.size else 0.0)
        assert worst <= 1e-12, f"{where} {name}: {worst}"
    np.testing.assert_array_equal(python["wavelengths"], native["wavelengths"])
    np.testing.assert_array_equal(python["angles"], native["angles"])
    assert (python["coherence"], python["family"]) == (native["coherence"], native["family"])
    return worst


@pytest.mark.parametrize("name", sorted(STRUCTURES))
@pytest.mark.parametrize("family", FAMILIES)
def test_the_native_solve_is_the_python_solve(solver, monkeypatch, name, family):
    worst = 0.0
    for mode in MODES:
        for angles in ([0.0], [37.5], [0.0, 20.0, 45.0, 70.0]):
            python, native = _both(solver, monkeypatch, STRUCTURES[name], WL, angles, coherence=mode, family=family)
            worst = max(worst, _agree(python, native, f"{name} {family} {mode} {angles}"))
    assert worst <= 1e-12


def test_the_refusals_are_the_same(solver, monkeypatch):
    bad = [
        _stack([_layer(_mat("X", "Nope"), 10.0)]),
        _stack([_layer(TIO2, -5.0)]),
        {"ambient": AIR, "layers": []},
    ]
    for structure in bad:
        python, native = _both(solver, monkeypatch, structure, WL, [0.0])
        assert isinstance(python, ValueError) and isinstance(native, ValueError), (python, native)
    python, native = _both(solver, monkeypatch, STRUCTURES["ar"], [], [0.0])
    assert isinstance(python, ValueError) and isinstance(native, ValueError)


def test_a_navette_panic_is_an_error_not_a_crash(solver, monkeypatch):
    # Navette asserts that a Table's n and k share a grid; the native
    # kernel turns that into the solve's error.
    odd = _mat("Odd", "Table", n_data=[[350.0, 900.0], [1.7, 1.6]], k_data=[[350.0, 600.0, 900.0], [0.0, 0.0, 0.0]])
    monkeypatch.setenv("VEIL_NATIVE", "1")
    with pytest.raises(ValueError, match="navette: .*mismatch"):
        solver.run_solve(_stack([_layer(odd, 50.0)]), WL, [0.0])


def test_native_arrays_are_ordinary_numpy_arrays(solver, monkeypatch):
    monkeypatch.setenv("VEIL_NATIVE", "1")
    out = solver.run_solve(STRUCTURES["hl8"], WL, [0.0, 30.0])
    r = out["channels"]["R_avg"]
    assert isinstance(r, np.ndarray) and r.shape == (2, WL.size) and r.flags.writeable
    r *= 100.0  # a consumer may scale in place, as it could the Python path's
    assert np.all(r >= 0.0)


def test_the_native_solve_is_faster_per_evaluation(solver, monkeypatch):
    # Interleaved, so drift in the machine's load hits both paths alike.
    cases = [(2, 101), (8, 201), (24, 201), (24, 801)]
    for films, points in cases:
        structure = _stack([_layer(TIO2 if i % 2 == 0 else SIO2, 55.0 + i) for i in range(films)])
        wl = np.linspace(400.0, 800.0, points)
        samples = {"0": [], "1": []}
        for flag in ("0", "1"):
            monkeypatch.setenv("VEIL_NATIVE", flag)
            solver.run_solve(structure, wl, [0.0])  # warm
        for _ in range(40):
            for flag in ("0", "1"):
                monkeypatch.setenv("VEIL_NATIVE", flag)
                t0 = time.perf_counter()
                solver.run_solve(structure, wl, [0.0])
                samples[flag].append(time.perf_counter() - t0)
        python, native = statistics.median(samples["0"]), statistics.median(samples["1"])
        print(f"\nveil solve, {films} films x {points} wavelengths: python {python * 1e3:.3f} ms, "
              f"native {native * 1e3:.3f} ms ({python / native:.2f}x)", file=sys.stderr)
        assert native < python, (films, points, python, native)


def test_a_veil_graph_evaluates_with_qt_not_loaded(tmp_path, monkeypatch):
    """A headless Weave in a child process, where importing PySide6 fails,
    builds a Veil graph on the native kind and evaluates it (P9 gate:
    "it evaluates a Veil graph with Qt not loaded")."""
    from weave.control import ControlClient
    blocked = tmp_path / "blocked" / "PySide6"
    blocked.mkdir(parents=True)
    (blocked / "__init__.py").write_text(
        "raise ImportError('Qt is not allowed in a headless control server', name='PySide6')\n")
    monkeypatch.setenv("PYTHONPATH", os.pathsep.join([str(blocked.parent), ROOT]))
    monkeypatch.delenv("QT_QPA_PLATFORM", raising=False)
    n1 = 1.38
    stack = _stack([_layer(_mat("MgF2", "Konstant", n=n1, k=0.0), 550.0 / (4 * n1))])
    with ControlClient.spawn([]) as client:
        call = client.call
        s = call("node.add", kind="weave.core.constant", params={"value": stack})["uid"]
        g = call("node.add", kind="weave.core.constant", params={"value": [500.0, 550.0, 600.0]})["uid"]
        v = call("node.add", kind="veil.solve", params={"family": "absorption"})["uid"]
        call("wire.connect", src=s, output="out", dst=v, input="structure", check_types=False)
        call("wire.connect", src=g, output="out", dst=v, input="wavelengths", check_types=False)
        assert call("graph.evaluate")["errors"] == []
        spectra = call("node.request", uid=v, port="spectra")["value"]
        r = spectra["channels"]["R_avg"]
        r = r["data"] if isinstance(r, dict) else r
        want = ((1.52 - n1 * n1) / (1.52 + n1 * n1)) ** 2
        assert abs(r[1] - want) < 1e-12
        kinds = {k["kind"]: k for k in call("graph.kinds")["kinds"]}
        assert kinds["VeilSolve"]["meta"]["class"] == "Veil"

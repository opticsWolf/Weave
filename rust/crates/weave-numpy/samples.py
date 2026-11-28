# -*- coding: utf-8 -*-
"""The inputs ``tests/parity.rs`` runs the native NumPy kernels on, and
what V6 computes for them (``export_declarations.py --samples``).

Each row is one compute call: the node's full inputs (its control
defaults with the sample's values over them, as the engine passes them),
the outputs and every display. Rows marked ``random`` draw random numbers;
the test holds those to their dtypes, shapes and displays only.
"""
from __future__ import annotations

import math

import numpy as np

NAN = float("nan")
INF = float("inf")

F2 = np.array([[-1.5, 0.0, 2.25], [3.0, -4.0, 0.5]])
I64 = np.array([3, -2, 7], dtype=np.int64)
I32 = np.array([1, 2, 3], dtype=np.int32)
F32 = np.array([0.5, 1.5, -2.5], dtype=np.float32)
BOOL = np.array([True, False, True])
C128 = np.array([1 + 2j, -0.5j, 3 + 0j])
NANS = np.array([1.0, NAN, 3.0, INF, -INF, 0.0])
U8 = np.array([200, 3, 0], dtype=np.uint8)
SCALAR = np.array(2.5)
X = np.array([2.1, 3.4, 1.9, 5.6, 4.4, 3.3, 2.8, 4.9, 3.7, 4.1, 3.9, 2.2])
Y = np.array([1.8, 3.9, 2.2, 5.1, 4.0, 3.6, 2.5, 5.3, 3.1, 4.6, 3.3, 2.9])
Z = np.array([3.0, 4.2, 2.6, 6.3, 5.1, 3.9, 3.7, 5.2, 4.4, 4.5, 4.9, 3.1])
TIES = np.array([1.0, 2.0, 2.0, 3.0, 5.0, 5.0, 5.0, 8.0, 9.0, 1.0, 4.0, 4.0])
M3 = np.array([[1.0, 2.5, 3.1, 4.7, 5.2, 6.8],
               [2.2, 2.9, 4.1, 3.8, 6.0, 7.1],
               [9.0, 7.5, 6.2, 5.1, 3.3, 1.2]])
T3 = np.arange(24, dtype=np.float64).reshape(2, 3, 4) % 7 - 2.5
INTS = np.array([[4, 1, 3, 1], [2, 4, 4, 0], [4, 1, 3, 1]], dtype=np.int64)


def _arrays():
    return {"F2": F2, "I64": I64, "I32": I32, "F32": F32, "BOOL": BOOL, "C128": C128,
            "NANS": NANS, "U8": U8, "SCALAR": SCALAR}


class _Ctx:
    def __init__(self):
        self.displays = {}

    def display(self, name, value):
        self.displays[name] = value

    def is_cancelled(self):
        return False

    def stream(self, *a, **k):
        pass

    def progress(self, *a, **k):
        pass


def _defaults(D, cls, node, values):
    out = {}
    for decl in D.registered_declarations({cls.__name__: cls}):
        for c in decl["controls"]:
            if c.get("name") and "default" in c and c.get("kind") not in ("display", "action"):
                out[c["name"]] = c["default"]
    keys = getattr(node, "structure_keys", ()) or ()
    if keys:
        merged = dict(out)
        merged.update(values)
        facts = node.facts(merged)
        for c in node.structure(facts).controls:
            schema = D.control_schema(c)
            if schema.get("name") and "default" in schema:
                out[schema["name"]] = schema["default"]
    return out


def _cases():
    A = _arrays()
    rows = []

    def add(kind, random=False, **values):
        rows.append((kind, values, random))

    # --- element-wise ------------------------------------------------------
    arith = ["Add (A + B)", "Subtract (A - B)", "Multiply (A * B)", "True Divide (A / B)",
             "Floor Divide (A // B)", "Modulo (A % B)", "Power (A ** B)", "Minimum (elem-wise)",
             "Maximum (elem-wise)", "Arctan2 (y=A, x=B)", "Hypot (√(A²+B²))",
             "Copysign (|A|·sgn B)", "Fmod (C fmod)", "GCD (integer)", "LCM (integer)"]
    for op in arith:
        for name in ("F2", "I64", "I32", "F32", "BOOL", "C128", "NANS", "U8"):
            add("NumpyArithmeticNode", op=op, A=A[name], B=-2.0 if name == "F2" else 2.0)
        add("NumpyArithmeticNode", op=op, A=I64, B=np.array([2, 0, -3], dtype=np.int64))
        add("NumpyArithmeticNode", op=op, A=I32, B=np.array([True, False, True]))
        add("NumpyArithmeticNode", op=op, A=F32, B=np.array([1.0, 2.0, 0.0], dtype=np.float32))
    add("NumpyArithmeticNode", op="Add (A + B)", A=F2, B=np.array([1.0, 2.0]))
    add("NumpyArithmeticNode", op="Add (A + B)", A=F2, B=np.array([1.0, 2.0, 3.0]))
    add("NumpyArithmeticNode", op="Add (A + B)", A=F2, B=np.array([[1.0], [2.0]]))
    add("NumpyArithmeticNode", op="Multiply (A * B)", A=I64, B=2.5, dtype="int32")
    add("NumpyArithmeticNode", op="Add (A + B)", A=F2, dtype="bool")
    add("NumpyArithmeticNode", op="Add (A + B)", A=F2, dtype="complex128")
    add("NumpyArithmeticNode", op="Subtract (A - B)", A=C128, dtype="float64")
    add("NumpyArithmeticNode", op="Add (A + B)", A=[1, 2, 3], B=1.0)
    add("NumpyArithmeticNode", op="Add (A + B)", A=4, B=1.0)
    add("NumpyArithmeticNode", op="Add (A + B)")

    unary = ["Sin", "Cos", "Tan", "Arcsin", "Arccos", "Arctan", "Sinh", "Cosh", "Tanh",
             "Arcsinh", "Arccosh", "Arctanh", "Deg → Rad", "Rad → Deg", "Exp (eˣ)", "Exp2 (2ˣ)",
             "Expm1 (eˣ − 1)", "Log (ln)", "Log2", "Log10", "Log1p (ln(1+x))", "Floor (⌊x⌋)",
             "Ceil (⌈x⌉)", "Trunc (→ 0)", "Rint (round int)", "Fix (→ 0 int)", "Round (nearest)",
             "Abs (|x|)", "Sign", "Negative", "Positive", "Reciprocal", "Cube Root", "Square",
             "Sqrt", "Real Part", "Imaginary Part", "Conjugate", "Angle (rad)", "Angle (deg)"]
    for op in unary:
        for name in ("F2", "I64", "I32", "F32", "C128", "NANS", "SCALAR"):
            add("NumpyUnaryMathNode", op=op, A=A[name])
    add("NumpyUnaryMathNode", op="Round (nearest)", A=np.array([0.5, 1.5, 2.5, -0.5, -1.5]))
    add("NumpyUnaryMathNode", op="Rint (round int)", A=np.array([0.5, 1.5, 2.5, -0.5, -1.5]))
    add("NumpyUnaryMathNode", op="Sqrt", A=F2, dtype="int64")
    add("NumpyUnaryMathNode", op="Sin", A=F2, dtype="float32")

    reductions = ["Sum", "Prod", "Nan Sum", "Nan Prod", "Min", "Max", "Nan Min", "Nan Max",
                  "Mean", "Nan Mean", "Std", "Nan Std", "Var", "Nan Var", "Norm (Frobenius)",
                  "Trace", "Any", "All"]
    for op in reductions:
        for name in ("F2", "I64", "I32", "F32", "BOOL", "C128", "NANS", "SCALAR"):
            add("NumpyReductionNode", op=op, A=A[name])
        add("NumpyReductionNode", op=op, A=T3)
    add("NumpyReductionNode", op="Sum", A=F2, dtype="int32")

    logic = ["Equal (A == B)", "Not Equal (A != B)", "Less (A < B)", "Less or Equal (A <= B)",
             "Greater (A > B)", "Greater or Equal (A >= B)", "Logical AND", "Logical OR",
             "Logical XOR", "Bitwise AND", "Bitwise OR", "Bitwise XOR", "Left Shift (A << B)",
             "Right Shift (A >> B)"]
    for op in logic:
        for name in ("F2", "I64", "I32", "BOOL", "C128", "NANS", "U8"):
            add("NumpyLogicNode", op=op, A=A[name], B=1.0)
        add("NumpyLogicNode", op=op, A=I64, B=np.array([1, 2, 3], dtype=np.int64))
        add("NumpyLogicNode", op=op, A=BOOL, B=np.array([True, True, False]))
        add("NumpyLogicNode", op=op, A=U8, B=np.array([1, 2, 3], dtype=np.int32))
    add("NumpyLogicNode", op="Less (A < B)", A=F2, B=0.0, dtype="int64")

    array_ops = ["Sort (axis=-1)", "Argsort (axis=-1)", "Flip (all axes)", "Flip Left-Right",
                 "Flip Up-Down", "Cumsum", "Cumprod", "Bitwise NOT", "Is NaN", "Is Inf",
                 "Is Finite", "Is Neg Inf", "Is Pos Inf"]
    for op in array_ops:
        for name in ("F2", "I64", "I32", "F32", "BOOL", "C128", "NANS", "SCALAR", "U8"):
            add("NumpyArrayOpsNode", op=op, A=A[name])
        add("NumpyArrayOpsNode", op=op, A=T3)
    add("NumpyArrayOpsNode", op="Argsort (axis=-1)", A=np.array([3.0, 1.0, 3.0, 2.0, 1.0]))

    linalg = ["Dot Product", "Matrix Multiply (A @ B)", "Outer Product", "Cross Product",
              "Tensordot (axes=1)"]
    vec3 = np.array([1.0, -2.0, 0.5])
    for op in linalg:
        add("NumpyLinalgNode", op=op, A=vec3, B=np.array([4.0, 0.0, 2.0]))
        add("NumpyLinalgNode", op=op, A=I64, B=I32)
        add("NumpyLinalgNode", op=op, A=F2, B=F2.T.copy())
        add("NumpyLinalgNode", op=op, A=F2, B=vec3)
        add("NumpyLinalgNode", op=op, A=C128, B=vec3)
        add("NumpyLinalgNode", op=op, A=np.array([1.0, 2.0]), B=np.array([3.0, 4.0]))
        add("NumpyLinalgNode", op=op, A=F2, B=np.array([1.0, 2.0]))
        add("NumpyLinalgNode", op=op, A=vec3)
    add("NumpyLinalgNode", op="Dot Product", A=vec3, B=vec3, dtype="int32")

    # --- creation --------------------------------------------------------
    for dtype in ("float64", "float32", "int64", "int32", "complex128", "bool"):
        for fill in ("zeros", "ones", "full", "eye"):
            add("NumpyArrayNode", fill_type=fill, dtype=dtype, fill_value=2.5, dims=2, dim_0=2, dim_1=3)
        add("NumpyArrayNode", random=True, fill_type="random_uniform", dtype=dtype, dims=1)
        add("NumpyArrayNode", random=True, fill_type="random_normal", dtype=dtype, dims=2)
    add("NumpyArrayNode", fill_type="eye", dims=3, dim_0=3, dim_1=2, dim_2=2)
    add("NumpyArrayNode", fill_type="eye", dims=1, dim_0=4)
    add("NumpyArrayNode", fill_type="full", dtype="int32", fill_value=-7.9, dims=1, dim_0=2)
    add("NumpyArrayNode", fill_type="ones", dims=3, dim_0=1, dim_1=2, dim_2=1)
    add("NumpyArrayNode", fill_type="ones", dims="junk")

    for key in ("pi", "tau", "e", "phi", "sqrt2", "ln10", "log10e", "euler_gamma", "zeta2",
                "zeta3", "catalan", "nope"):
        add("MathConstantNode", constant=key)
    for key in ("c", "e_charge", "hbar", "N_A", "R_gas", "atm", "amu", "nope"):
        add("ScientificConstantNode", constant=key)

    for dtype in ("float64", "float32", "int64", "int32", "complex128"):
        add("NumpyRange1DNode", mode="arange", dtype=dtype, start=0.0, stop=5.0, step=1.5)
        add("NumpyRange1DNode", mode="linspace", dtype=dtype, start=-1.0, stop=1.0, num=5)
    add("NumpyRange1DNode", mode="arange", start=5.0, stop=0.0, step=1.0)
    add("NumpyRange1DNode", mode="arange", start=0.0, stop=1.0, step=0.1)
    add("NumpyRange1DNode", mode="linspace", start=0.0, stop=1.0, num=1)
    for result in ("meshgrid_x", "meshgrid_y", "meshgrid_stack", "outer", "column_stack"):
        add("NumpyRange2DNode", result_mode=result, start_0=0.0, stop_0=3.0, step_0=1.0,
            start_1=1.0, stop_1=3.0, step_1=0.5)
        add("NumpyRange2DNode", result_mode=result, mode="linspace", dtype="int32", num_0=3, num_1=4)

    for result in ("shape_fill", "meshgrid_stack", "outer", "column_stack"):
        for dims in (1, 2, 3):
            add("NumpyRangeNDNode", result_mode=result, dims=dims, **{"Stop 0": 3.0, "Stop 1": 2.0,
                                                                      "Step 1": 0.5, "Stop 2": 2.0})
        add("NumpyRangeNDNode", result_mode=result, gen_mode="linspace", dims=2,
            **{"Num 0": 3, "Num 1": 4, "Start 1": -1.0, "Stop 1": 1.0})
    for fill in ("zeros", "ones", "full"):
        for dtype in ("float64", "float32", "int64", "int32", "complex128"):
            add("NumpyRangeNDNode", fill_type=fill, dtype=dtype, fill_value=1.5, dims=2,
                **{"Stop 0": 2.0, "Stop 1": 3.0})
    add("NumpyRangeNDNode", random=True, fill_type="random_uniform", dims=2)
    add("NumpyRangeNDNode", random=True, fill_type="random_uniform", dtype="int32", dims=1)
    add("NumpyRangeNDNode", dims=1, **{"Start 0": 5.0, "Stop 0": 1.0})
    add("NumpyRangeNDNode", gen_mode="Arange", dims=1, **{"Stop 0": 2.5, "Step 0": 1.0})

    for dtype in ("auto", "float64", "float32", "int64", "int32", "complex128", "bool"):
        add("ListToArrayNode", dtype=dtype, list=[[1, 2, 3], [4, 5]])
    add("ListToArrayNode", list=[1, 2.5, True])
    add("ListToArrayNode", list=[True, False])
    add("ListToArrayNode", list=[[1, 2], 3])
    add("ListToArrayNode", list=[[[1, 2], [3, 4]], [[5, 6], [7]]])
    add("ListToArrayNode", list=[[1, 2], []])
    add("ListToArrayNode", list=[])
    add("ListToArrayNode", list=["a", "b"])
    add("ListToArrayNode", list="text")
    add("ListToArrayNode", list=5)
    add("ListToArrayNode", list=F2)
    add("ListToArrayNode", list=I64, dtype="float32")
    add("ListToArrayNode")

    for mode in ("truncate", "continue", "fill"):
        add("NumpyComplexCombinerNode", mismatch_mode=mode, real=np.array([1.0, 2.0, 3.0]),
            imag=np.array([0.5, -1.0]))
        add("NumpyComplexCombinerNode", mismatch_mode=mode, real=F2, imag=np.array([1.0, 2.0, 3.0, 4.0]))
        add("NumpyComplexCombinerNode", mismatch_mode=mode, real=np.array([[1.0, 2.0]]),
            imag=np.array([[3.0, 4.0], [5.0, 6.0]]))
    add("NumpyComplexCombinerNode", real=C128, imag=C128)
    add("NumpyComplexCombinerNode", real=I64, imag=2.0)
    add("NumpyComplexCombinerNode", real=[1, 2], imag=[3, 4])
    add("NumpyComplexCombinerNode", real=1.5)
    add("NumpyComplexCombinerNode", real=T3, imag=F2)
    add("NumpyComplexCombinerNode", real=np.array([[1.0, 2.0], [3.0, 4.0]]), imag=np.array([1.0, 2.0, 3.0]))

    signals = ["sine", "cosine", "square", "sawtooth_rise", "sawtooth_fall", "triangle", "pulse",
               "step", "ramp", "exp_rise", "exp_decay", "gaussian", "sinc", "chirp_linear",
               "chirp_exp"]
    for sig in signals:
        add("NumpySignalGeneratorNode", signal_type=sig, n_samples=40, sample_rate=20.0,
            frequency=1.5, amplitude=2.0, offset=0.25, phase=0.7, f_end=6.0, width=0.2)
        add("NumpySignalGenerator2DNode", signal_type=sig, n_signals=3, n_samples=25,
            sample_rate=10.0, frequency=0.8, phase_shift_row=0.9, phase=0.3, f_end=3.0)
    add("NumpySignalGeneratorNode", signal_type="chirp_exp", frequency=5.0, f_end=5.0, n_samples=10)
    add("NumpySignalGeneratorNode", signal_type="sine", dtype="float32", n_samples=10)
    add("NumpySignalGeneratorNode", signal_type="sine", dtype="complex128", n_samples=10)
    add("NumpySignalGeneratorNode", signal_type="nope", n_samples=10)
    for sig in ("noise_uniform", "noise_normal", "noise_pink"):
        add("NumpySignalGeneratorNode", random=True, signal_type=sig, n_samples=64)
        add("NumpySignalGenerator2DNode", random=True, signal_type=sig, n_signals=2, n_samples=33)

    # --- analysis ----------------------------------------------------------
    stat_ops = ["Mean", "Median", "Variance", "Standard Deviation", "Min", "Max", "Sum",
                "Product", "Percentile"]
    for op in stat_ops:
        for name in ("F2", "I64", "I32", "F32", "BOOL", "NANS", "SCALAR"):
            for nan in (True, False):
                add("NumpyBasicStatisticsNode", op=op, ignore_nan=nan, A=A[name], percentile=30.0)
        for axis in (-1, 0, 1, 2):
            for keep in ("False", "True"):
                add("NumpyAdvancedStatisticsNode", op=op, axis=axis, keepdims=keep, A=T3, percentile=75.0)
        add("NumpyAdvancedStatisticsNode", op=op, A=NANS, ignore_nan=False)
        add("NumpyAdvancedStatisticsNode", op=op, A=NANS)
        add("NumpyAdvancedStatisticsNode", op=op, A=SCALAR, axis=0)
        add("NumpyAdvancedStatisticsNode", op=op, A=INTS, axis=1)
    add("NumpyBasicStatisticsNode", op="Median", A=np.array([4.0, 1.0, 3.0, 2.0]))
    add("NumpyBasicStatisticsNode", op="Mean", A=np.array([], dtype=np.float64))
    add("NumpyBasicStatisticsNode", op="Max", A=np.array([], dtype=np.float64))

    hist_data = np.concatenate([X, Y * 1.7, [NAN, 12.5, -3.0]])
    for rule in ("auto", "fd (Freedman-Diaconis)", "doane", "scott", "stone", "rice", "sturges", "sqrt"):
        add("NumpyHistogramNode", bin_rule=rule, A=hist_data)
        add("NumpyHistogramNode", bin_rule=rule, A=INTS)
    for count in (1, 4, 7):
        add("NumpyHistogramNode", bin_mode="Fixed Count", bin_count=count, A=hist_data)
        add("NumpyHistogramNode", bin_mode="Fixed Count", bin_count=count, A=hist_data,
            use_range="Custom Range", range_min=0.0, range_max=5.0)
    add("NumpyHistogramNode", use_range="Custom Range", range_min=2.0, range_max=1.0, A=X)
    add("NumpyHistogramNode", A=np.array([NAN, NAN]))
    add("NumpyHistogramNode", A=np.array([3.0, 3.0, 3.0]))
    add("NumpyHistogramNode", A=I64)
    for mode in ("Flattened Array", "Specific Axis"):
        for axis in (0, 1):
            add("NumpyUniqueNode", axis_mode=mode, axis=axis, A=INTS)
        add("NumpyUniqueNode", axis_mode=mode, A=np.array([3.0, NAN, 1.0, NAN, 3.0]))
        add("NumpyUniqueNode", axis_mode=mode, A=BOOL)
        add("NumpyUniqueNode", axis_mode=mode, axis=2, A=np.array([[1, 1], [2, 2]]))

    outlier_data = np.array([1.0, 1.2, 0.9, 1.1, 9.0, 1.0, 0.95, -6.0, 1.05, 1.15])
    outlier_2d = np.array([[1.0, 2.0, 100.0, 2.5], [3.0, -50.0, 3.2, 3.1], [1.0, 1.1, 0.9, 1.2]])
    for kind, knob in (("NumpyZScoreFilterNode", "threshold"), ("NumpyIQRFilterNode", "multiplier")):
        for action in ("Mask (Insert NaNs)", "Clip (Limit to Bounds)", "Remove (Flattens Array)"):
            add(kind, action=action, A=outlier_data, **{knob: 1.5})
            for axis in (-1, 0, 1):
                add(kind, action=action, axis=axis, A=outlier_2d, **{knob: 1.0})
            add(kind, action=action, A=np.array([5, 5, 5, 5], dtype=np.int64))
            add(kind, action=action, A=np.array([1, 2, 3, 40], dtype=np.int32), **{knob: 0.5})
    nan_data = np.array([[1.0, NAN, 3.0], [INF, 5.0, NAN], [7.0, 8.0, -INF]])
    for target in ("NaN Only", "Inf Only", "NaN or Inf"):
        for strategy in ("Mean", "Median", "Fixed Scalar", "Drop (Flattens Array)"):
            for axis in (-1, 0, 1):
                add("NumpyNaNHandlerNode", target=target, strategy=strategy, axis=axis,
                    A=nan_data, fill_value=-1.0)
    add("NumpyNaNHandlerNode", A=I64)

    roll_2d = np.array([[1.0, 4.0, 2.0, 8.0, 5.0], [3.0, 3.0, 7.0, 1.0, 0.0]])
    for op in ("SMA (Simple)", "EMA (Exponential)"):
        for pad in ("Valid (Shrinks Array)", "Same (Pads with NaNs)"):
            for axis in (-1, 0, 1):
                add("NumpyMovingAverageNode", op=op, padding=pad, axis=axis, window=3, A=roll_2d)
            add("NumpyMovingAverageNode", op=op, padding=pad, window=4, A=I64)
            add("NumpyMovingAverageNode", op=op, padding=pad, window=99, A=X)
    for op in ("Sum", "Min", "Max", "Median", "Variance", "Standard Deviation"):
        for pad in ("Valid (Shrinks Array)", "Same (Pads with NaNs)"):
            for axis in (-1, 0, 1):
                add("NumpyRollingAggregationNode", op=op, padding=pad, axis=axis, window=2, A=roll_2d)
            add("NumpyRollingAggregationNode", op=op, padding=pad, window=3, A=I64)

    for op in ("Pearson (1D Pairwise)", "Spearman (1D Pairwise)", "Kendall Tau (1D Pairwise)"):
        add("NumpyCorrelationNode", op=op, A=X, B=Y)
        add("NumpyCorrelationNode", op=op, A=X, B=-Z)
        add("NumpyCorrelationNode", op=op, A=TIES, B=X)
        add("NumpyCorrelationNode", op=op, A=TIES, B=TIES[::-1].copy())
        add("NumpyCorrelationNode", op=op, A=X[:5], B=Y[:5])
        add("NumpyCorrelationNode", op=op, A=X, B=Y[:5])
        add("NumpyCorrelationNode", op=op, A=X)
        add("NumpyCorrelationNode", op=op, A=np.arange(40.0) % 7, B=np.arange(40.0) % 5)
    for op in ("Pearson Matrix (2D)", "Spearman Matrix (2D)"):
        add("NumpyCorrelationNode", op=op, A=M3)
        add("NumpyCorrelationNode", op=op, A=M3[:2], B=M3[2:])
        add("NumpyCorrelationNode", op=op, A=X, B=Y)
    add("NumpyCorrelationNode")
    for rowvar in ("True (Rows are variables)", "False (Columns are variables)"):
        for bias in ("Sample (N-1)", "Population (N)"):
            add("NumpyCovarianceNode", rowvar=rowvar, bias=bias, A=M3)
            add("NumpyCovarianceNode", rowvar=rowvar, bias=bias, A=X, B=Y)
            add("NumpyCovarianceNode", rowvar=rowvar, bias=bias, A=M3[:2], B=M3[1:])
            add("NumpyCovarianceNode", rowvar=rowvar, bias=bias, A=I64)
    for mode in ("full", "valid", "same"):
        for method in ("auto", "fft", "direct"):
            add("NumpyCrossCorrelationNode", mode=mode, method=method, A=X, B=Y[:5])
            add("NumpyCrossCorrelationNode", mode=mode, method=method, A=I64, B=np.array([1, 0, 2, 5]))
            add("NumpyCrossCorrelationNode", mode=mode, method=method, A=C128, B=np.array([1.0, 1j]))

    for op in ("1-Sample T-Test", "Independent 2-Sample T-Test", "Paired (Related) 2-Sample T-Test"):
        for eq in ("True (Standard t-test)", "False (Welch's t-test)"):
            add("NumpyTTestNode", op=op, equal_var=eq, popmean=3.0, A=X, B=Y)
            add("NumpyTTestNode", op=op, equal_var=eq, popmean=3.0, A=X, B=Z[:9])
            add("NumpyTTestNode", op=op, equal_var=eq, A=M3, B=M3[::-1].copy(), axis=0)
            add("NumpyTTestNode", op=op, equal_var=eq, A=M3, B=M3 * 1.1, axis=1)
            add("NumpyTTestNode", op=op, equal_var=eq, A=np.array([1.0, NAN, 2.5, 3.0, 2.0]),
                B=np.array([2.0, 2.5, NAN, 4.0, 3.5]))
        add("NumpyTTestNode", op=op, A=X)
    for op in ("Shapiro-Wilk", "D'Agostino's K-squared"):
        add("NumpyNormalityTestNode", op=op, A=X)
        add("NumpyNormalityTestNode", op=op, A=np.concatenate([X, Y, Z]))
        add("NumpyNormalityTestNode", op=op, A=np.arange(30.0) ** 2)
        add("NumpyNormalityTestNode", op=op, A=X[:5])
        add("NumpyNormalityTestNode", op=op, A=X[:2])
        add("NumpyNormalityTestNode", op=op, A=np.stack([X, Y, Z]), axis=1)
        add("NumpyNormalityTestNode", op=op, A=np.stack([X, Y, Z]), axis=0)
        add("NumpyNormalityTestNode", op=op, A=np.arange(5000.0) % 97)
    add("NumpyANOVANode", A=X, B=Y)
    add("NumpyANOVANode", A=X, B=Y, C=Z, D=TIES)
    add("NumpyANOVANode", A=M3, B=M3 * 1.2, axis=0)
    add("NumpyANOVANode", A=M3, B=M3[:, :4] + 1.0, C=M3 * 0.5, axis=1)
    add("NumpyANOVANode", A=X)
    add("NumpyANOVANode", B=X, D=Y)

    # --- views -----------------------------------------------------------
    add("NumpyArraySlicerNode", A=T3)
    add("NumpyArraySlicerNode", A=T3, mode_0="Index", idx_0=1, mode_2="Slice", start_2=1, stop_2=4, step_2=2)
    add("NumpyArraySlicerNode", A=T3, mode_1="Index", idx_1=-1, mode_2="Index", idx_2=3)
    add("NumpyArraySlicerNode", A=T3, mode_0="Index", idx_0=1, mode_1="Index", idx_1=2, mode_2="Index", idx_2=0)
    add("NumpyArraySlicerNode", A=F2, mode_1="Slice", start_1=-1, stop_1=-4, step_1=-1)
    add("NumpyArraySlicerNode", A=F2, mode_0="Index", idx_0=5)
    add("NumpyArraySlicerNode", A=SCALAR)
    add("NumpyArraySlicerNode")
    add("NumpyTableViewNode", A=F2)
    add("NumpyTableViewNode", A=T3)
    add("NumpyTableViewNode", A=SCALAR)
    add("NumpyTableViewNode")
    return rows


#: What V6's hooks give for these values (``structures.json``).
STRUCTURE_VALUES = {
    "NumpyArrayNode": [{"dims": d} for d in (1, 3, 8, 99, 0, "x", None)],
    "NumpyRangeNDNode": [{"dims": d} for d in (1, 2, 8, 99, "x", None)],
    "NumpyArraySlicerNode": [{"A": a} for a in (None, SCALAR, I64, F2, T3, [[1, 2], [3, 4]], 7)],
}
AXIS_VALUES = [{"A": a} for a in (None, SCALAR, I64, F2, T3, [[1, 2], [3, 4]], 7.5)]


def record(classes, D):
    out = []
    for kind, values, random in _cases():
        cls = classes[kind]
        node = (getattr(cls, "node_definition", None) or cls)()
        inputs = _defaults(D, cls, node, values)
        inputs.update(values)
        ctx = _Ctx()
        np.random.seed(0)
        result = node.compute(dict(inputs), ctx)
        out.append({"kind": kind, "inputs": inputs, "outputs": result, "displays": ctx.displays,
                    "random": random})
    return out


def structures(classes, D):
    from weave.plugins.numpy.axis_facts import AxisFollowsInput

    def structure_json(structure):
        port = lambda p: {"name": p.name, "datatype": p.datatype, "description": p.description}
        return {"inputs": [port(p) for p in structure.inputs],
                "outputs": [port(p) for p in structure.outputs],
                "controls": [D.control_schema(c) for c in structure.controls]}

    out = {}
    for kind, cls in sorted(classes.items()):
        defn = getattr(cls, "node_definition", None) or cls
        if kind in STRUCTURE_VALUES:
            samples = STRUCTURE_VALUES[kind]
        elif issubclass(defn, AxisFollowsInput):
            samples = AXIS_VALUES
        else:
            continue
        node = defn()
        rows = []
        for values in samples:
            facts = node.facts(dict(values))
            rows.append({"values": values, "facts": facts, "structure": structure_json(node.structure(facts))})
        out[kind] = rows
    return out

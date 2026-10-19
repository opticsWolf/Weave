# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Arrays cross into and out of Weave without a copy (manifest P2, the Arrow
value layer).

``weave_rs.Array`` is ``weave_core::array::Array``: typed, N-dimensional,
C-contiguous, with Arrow's layout. These tests hold it to the manifest's
table for the in-process Python boundary -- NumPy views for primitive
arrays, the C Data Interface to pyarrow -- and check every crossing
against NumPy and pyarrow themselves: values, dtypes, shapes, nulls, and
that the memory on both sides is the same memory.
"""
from __future__ import annotations

import gc

import pytest

weave_rs = pytest.importorskip("weave_rs")
np = pytest.importorskip("numpy")
if not hasattr(weave_rs, "Array"):
    pytest.skip("weave_rs without arrays (P2)", allow_module_level=True)

DTYPES = ["bool", "int8", "int16", "int32", "int64", "uint8", "uint16", "uint32", "uint64",
          "float32", "float64", "complex64", "complex128"]


def _sample(dtype, shape):
    n = int(np.prod(shape)) if shape else 1
    if dtype == "bool":
        return (np.arange(n) % 3 == 0).reshape(shape)
    if dtype.startswith("complex"):
        return (np.arange(n) - 1j * np.arange(n) / 2).astype(dtype).reshape(shape)
    return (np.arange(n) % 100).astype(dtype).reshape(shape)


@pytest.mark.parametrize("dtype", DTYPES)
@pytest.mark.parametrize("shape", [(5,), (2, 3), (2, 3, 4), (), (0,), (0, 3)])
def test_numpy_in_and_out_without_a_copy(dtype, shape):
    a = _sample(dtype, shape)
    w = weave_rs.Array(a)
    assert (w.dtype, w.shape, w.ndim, w.size) == (dtype, shape, len(shape), a.size)
    v = np.asarray(w)
    assert v.dtype == a.dtype and v.shape == a.shape
    np.testing.assert_array_equal(v, a)
    expected = np.stack([a.real, a.imag], axis=-1).tolist() if dtype.startswith("complex") else a.tolist()
    assert w.tolist() == expected
    if a.size:
        assert w.borrowed and w.address == a.ctypes.data, "Weave reads NumPy's memory"
        assert np.shares_memory(v, a), "NumPy reads Weave's"
        assert not v.flags.writeable, "a view of borrowed memory is read-only"


def test_the_memory_outlives_whoever_made_it():
    a = np.linspace(0.0, 1.0, 1001)
    expected = a.copy()
    w = weave_rs.Array(a)
    del a
    gc.collect()
    np.testing.assert_array_equal(np.asarray(w), expected)
    v = np.asarray(w)
    del w
    gc.collect()
    np.testing.assert_array_equal(v, expected)


def test_a_strided_view_is_copied_once():
    base = np.arange(24.0).reshape(4, 6)
    view = base[:, ::2]
    w = weave_rs.Array(view)
    assert w.shape == (4, 3)
    np.testing.assert_array_equal(np.asarray(w), view)
    assert w.address != base.ctypes.data
    fortran = np.asfortranarray(base)
    np.testing.assert_array_equal(np.asarray(weave_rs.Array(fortran)), base)


def test_what_weave_does_not_carry_is_refused():
    with pytest.raises(TypeError, match="not one Weave carries"):
        weave_rs.Array(np.array(["a", "b"]))
    with pytest.raises(TypeError):
        weave_rs.Array(np.array([1, 2], dtype=">i4"))
    assert weave_rs.Array([[1.0, 2.0], [3.0, 4.0]]).shape == (2, 2), "a sequence NumPy reads"


# -- Arrow -------------------------------------------------------------------

pa = pytest.importorskip("pyarrow")


@pytest.mark.parametrize("dtype", [d for d in DTYPES if not d.startswith("complex")])
def test_a_vector_is_a_primitive_arrow_array(dtype):
    a = _sample(dtype, (7,))
    w = weave_rs.Array(a)
    p = pa.array(w)
    assert p.equals(pa.array(a)), (p, pa.array(a))
    if dtype != "bool":
        assert p.buffers()[1].address == w.address, "pyarrow reads Weave's memory"
    back = weave_rs.Array.from_arrow(p)
    assert back == w
    if dtype != "bool":
        assert back.address == w.address, "and back again, still the same memory"


@pytest.mark.parametrize("shape", [(2, 3), (4, 2, 5)])
def test_more_dimensions_are_the_canonical_tensor(shape):
    a = _sample("float32", shape)
    w = weave_rs.Array(a)
    p = pa.array(w)
    assert isinstance(p.type, pa.FixedShapeTensorType)
    assert p.type.shape == list(shape[1:]) and len(p) == shape[0]
    np.testing.assert_array_equal(p.to_numpy_ndarray(), a)
    assert p.storage.values.buffers()[1].address == w.address
    # pyarrow's own tensors come in the same way.
    t = pa.FixedShapeTensorArray.from_numpy_ndarray(a)
    wt = weave_rs.Array.from_arrow(t)
    assert wt.shape == shape and wt.borrowed
    assert wt.address == t.storage.values.buffers()[1].address
    np.testing.assert_array_equal(np.asarray(wt), a)


def test_complex_is_real_and_imaginary_on_a_trailing_axis():
    a = np.array([1 + 2j, -3.5 + 0.25j, 0 - 1j])
    w = weave_rs.Array(a)
    p = pa.array(w)
    # A reader that does not know weave.dtype sees (re, im) pairs.
    assert p.type.shape == [2]
    np.testing.assert_array_equal(p.to_numpy_ndarray(), np.stack([a.real, a.imag], axis=1))
    assert p.storage.values.buffers()[1].address == a.ctypes.data, "no copy, NumPy's layout"
    # Through the C interface the tag travels in the field, and Weave reads it.
    schema_capsule, array_capsule = w.__arrow_c_array__()
    field = pa.Field._import_from_c_capsule(schema_capsule)
    assert field.metadata[b"weave.dtype"] == b"complex128"


def test_nulls_and_slices_come_in_as_they_are():
    p = pa.array([1.0, None, 3.0, 4.0, None])
    w = weave_rs.Array.from_arrow(p)
    assert w.null_count == 2 and w.tolist() == [1.0, None, 3.0, 4.0, None]
    assert pa.array(w).equals(p)
    with pytest.raises(ValueError, match="null rows"):
        np.asarray(w)
    s = p.slice(2, 3)
    ws = weave_rs.Array.from_arrow(s)
    assert ws.tolist() == [3.0, 4.0, None] and ws.null_count == 1
    assert ws.address == p.buffers()[1].address + 2 * 8, "a slice is an offset, not a copy"
    assert pa.array(ws).equals(s)


def test_arrow_memory_outlives_the_producer():
    p = pa.array(np.arange(100, dtype=np.int64))
    w = weave_rs.Array.from_arrow(p)
    del p
    gc.collect()
    assert np.asarray(w).sum() == 4950
    out = pa.array(w)
    del w
    gc.collect()
    assert out.to_numpy().sum() == 4950


def test_what_arrow_has_and_weave_does_not_is_refused():
    with pytest.raises(ValueError, match="not an array Weave reads"):
        weave_rs.Array.from_arrow(pa.array(["a", "b"]))
    with pytest.raises(ValueError):
        weave_rs.Array.from_arrow(pa.array([[1, 2], [3]]))

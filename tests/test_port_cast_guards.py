# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The class-C guards -- step 4 of docs/PORT_CASTING_AUDIT.md.

Class C is the group the audit called *"the transform is right but
unsafe as written"*.  Most of those rows were error-contract problems
that step 3 settled by itself: a converter that raises now becomes a
``PortCastError`` naming the wire and a node ERROR, wherever it was
called from.

What is left, and what these tests pin, is the part no error contract
fixes:

* converters that returned a **plausible wrong answer** instead of
  raising, which no downstream node can detect;
* one whose result **varied between processes**;
* three that produce a value the **target node cannot use**, because it
  computes in a worker thread or a subprocess.
"""

from __future__ import annotations

import os
import sys
from enum import Enum

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import pytest  # noqa: E402


@pytest.fixture(scope="module", autouse=True)
def qt_app():
    """QPixmap needs a QGuiApplication before it can be constructed."""
    from PySide6.QtWidgets import QApplication

    return QApplication.instance() or QApplication([])


@pytest.fixture
def cast():
    """``cast(source, target, value)``, with casting on for the test."""
    from weave.node.port_registry import (
        PortRegistry, convert_for_port, set_port_casts_enabled)

    previous = set_port_casts_enabled(True)

    def _cast(source, target, value, context="main"):
        return convert_for_port(value,
                                PortRegistry._by_name[source],
                                PortRegistry._by_name[target],
                                context=context)

    try:
        yield _cast
    finally:
        set_port_casts_enabled(previous)


class _IntMode(Enum):
    ON = 1


class _NameMode(Enum):
    ON = "on"


# ── silently wrong ──────────────────────────────────────────────────────

def test_enum_to_int_refuses_instead_of_answering_zero(cast):
    """``0`` is indistinguishable from a real zero downstream."""
    from weave.node.port_registry import PortCastError

    assert cast("enum", "int", _IntMode.ON) == 1

    with pytest.raises(PortCastError) as caught:
        cast("enum", "int", _NameMode.ON)
    assert "int-valued" in str(caught.value)


def test_string_to_color_refuses_what_qt_does_not_recognise(cast):
    """QColor answers an unknown name with an invalid colour, silently."""
    from weave.node.port_registry import PortCastError

    assert cast("string", "color", "#ff0000").isValid()
    assert cast("string", "color", "steelblue").isValid()

    with pytest.raises(PortCastError):
        cast("string", "color", "C:/data/input.txt")


@pytest.mark.parametrize("source", ["list", "tuple"])
def test_sequence_to_color_checks_the_channels(cast, source):
    from weave.node.port_registry import PortCastError

    seq = [10, 20, 30, 255]
    value = seq if source == "list" else tuple(seq)
    assert cast(source, "color", value).red() == 10

    for bad, _why in [([10, 20], "too few channels"),
                     ([1.5, 2, 3], "floats truncate"),
                     ([300, 0, 0], "outside 0-255")]:
        with pytest.raises(PortCastError):
            cast(source, "color",
                 bad if source == "list" else tuple(bad))


def test_filepath_to_bytes_refuses_a_missing_file(cast, tmp_path):
    """``b""`` is indistinguishable from a file that is really empty."""
    from weave.node.port_registry import PortCastError

    real = tmp_path / "there.bin"
    real.write_bytes(b"data")
    assert cast("filepath", "bytes", real) == b"data"

    empty = tmp_path / "empty.bin"
    empty.write_bytes(b"")
    assert cast("filepath", "bytes", empty) == b"", (
        "an empty file is a legitimate answer and must still convert")

    with pytest.raises(PortCastError):
        cast("filepath", "bytes", tmp_path / "missing.bin")


def test_ndarray_to_pilimage_refuses_data_it_would_truncate(cast):
    np = pytest.importorskip("numpy")
    pytest.importorskip("PIL")
    from weave.node.port_registry import PortCastError

    eight_bit = np.zeros((2, 2, 3), dtype=np.uint8)
    assert cast("ndarray", "pilimage", eight_bit) is not None

    for bad in (np.zeros((2, 2), dtype=np.float32),
                np.full((2, 2), 4000, dtype=np.uint16)):
        with pytest.raises(PortCastError) as caught:
            cast("ndarray", "pilimage", bad)
        assert "8-bit" in str(caught.value)

    # An int array that already fits is fine -- the refusal is about
    # losing data, not about the dtype label.
    assert cast("ndarray", "pilimage",
                np.full((2, 2), 200, dtype=np.int32)) is not None


# ── unstable between processes ──────────────────────────────────────────

def test_set_to_sequence_is_ordered(cast):
    """String hashing is seeded per process, so iteration order varied."""
    assert cast("set", "list", {"pear", "apple", "fig"}) == \
        ["apple", "fig", "pear"]
    assert cast("set", "tuple", {3, 1, 2}) == (1, 2, 3)


def test_an_unsortable_set_still_converts(cast):
    """Refusing a legal value to enforce tidiness would be worse."""
    result = cast("set", "list", {1, "a"})
    assert isinstance(result, list) and len(result) == 2


# ── values the target node cannot use ───────────────────────────────────

def test_a_qpixmap_cast_is_refused_for_a_worker_thread(cast):
    from PySide6.QtGui import QImage
    from weave.node.port_registry import PortCastError

    image = QImage(4, 4, QImage.Format.Format_RGB32)
    assert cast("qimage", "qpixmap", image, context="main") is not None

    with pytest.raises(PortCastError) as caught:
        cast("qimage", "qpixmap", image, context="thread")
    assert "GUI thread" in str(caught.value)


def test_qt_image_casts_are_refused_for_a_subprocess(cast):
    from PySide6.QtGui import QImage, QPixmap
    from weave.node.port_registry import PortCastError

    for source, target, value in [
        ("qimage", "qpixmap", QImage(4, 4, QImage.Format.Format_RGB32)),
        ("qpixmap", "qimage", QPixmap(4, 4)),
    ]:
        with pytest.raises(PortCastError) as caught:
            cast(source, target, value, context="process")
        assert "pickled" in str(caught.value)


def test_a_qimage_cast_is_fine_in_a_worker_thread(cast):
    """Only QPixmap is main-thread-only; the refusal must stay narrow."""
    from PySide6.QtGui import QPixmap

    assert cast("qpixmap", "qimage", QPixmap(4, 4), context="thread") \
        is not None


def test_encoding_a_qt_image_to_bytes_is_allowed_everywhere(cast):
    """Bytes pickle and carry no thread affinity -- that is the escape."""
    from PySide6.QtGui import QImage

    image = QImage(4, 4, QImage.Format.Format_RGB32)
    for context in ("main", "thread", "process"):
        assert isinstance(cast("qimage", "bytes", image, context=context),
                          bytes)


def test_each_node_family_declares_where_its_compute_runs():
    from weave.node.base import BaseControlNode
    from weave.node.threaded import ThreadedNode, ThreadedManualNode

    assert BaseControlNode._compute_context == "main"
    assert ThreadedNode._compute_context == "thread"
    assert ThreadedManualNode._compute_context == "thread"

    from weave.node.multiprocess import (
        MultiprocessingNode, MultiprocessingManualNode)

    assert MultiprocessingNode._compute_context == "process"
    assert MultiprocessingManualNode._compute_context == "process"

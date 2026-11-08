# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Three cast rules that answered rather than refused.

``docs/PORT_CASTING_AUDIT.md`` classes a rule C when what it does with
a value is not obviously the one thing the pair can mean.  Most of the
22 were settled by narrowing the rule or by dropping it.  These three
were not, and each failed in the same shape: handed something outside
the case its author had in mind, it produced a plausible-looking value
instead of stopping.

* ``JSON -> List`` turned an object into ``(k, v)`` pairs -- the
  conversion ``Dict -> List`` refuses to make one rule above -- and hit
  ``AttributeError`` on every JSON scalar, which the port's own
  validator accepts.
* ``DataFrame -> Dict`` returned polars ``Series`` as the values, so
  the Dict was not plain Python and ``Dict -> JSON`` died on the next
  hop.
* ``NdArray -> DataFrame`` tested ``ndim == 2`` with an ``else``, so a
  3-D array came out as a one-column frame of nested lists, and a 0-d
  array reached ``len()`` on an unsized object.

A refusal here is not a regression.  Casting runs at the gather site,
so a rule that guesses puts the wrong data on screen with nothing
marking it; ``PortCastError`` names the wire instead.
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import pytest  # noqa: E402


@pytest.fixture
def casting_on():
    from weave.node.port_registry import set_port_casts_enabled

    previous = set_port_casts_enabled(True)
    try:
        yield
    finally:
        set_port_casts_enabled(previous)


def _t(type_id):
    from weave.node.port_registry import PortRegistry

    return PortRegistry._by_id[type_id]


def _cast(value, src_id, tgt_id):
    from weave.node.port_registry import convert_for_port

    return convert_for_port(value, _t(src_id), _t(tgt_id))


JSON, LIST, DICT = 51, 41, 50
NDARRAY, DATAFRAME = 80, 81


# ── JSON -> List ────────────────────────────────────────────────────────

def test_a_json_array_is_the_list(casting_on):
    assert _cast('[1, 2, 3]', JSON, LIST) == [1, 2, 3]


@pytest.mark.parametrize("payload,decoded", [
    ('{"a": 1, "b": 2}', "dict"),
    ('5', "int"),
    ('true', "bool"),
    ('"hi"', "str"),
    ('null', "NoneType"),
])
def test_json_that_is_not_an_array_refuses_and_names_what_it_is(
    payload, decoded, casting_on,
):
    """Every one of these is valid JSON, so the wire connects.

    The object case used to become ``[('a', 1), ('b', 2)]`` and the
    four scalars used to raise ``AttributeError`` naming ``int`` --
    a message about Python, not about the graph.
    """
    from weave.node.port_registry import PortCastError

    with pytest.raises(PortCastError) as caught:
        _cast(payload, JSON, LIST)

    message = str(caught.value)
    assert "JSON -> List" in message, "the message must name the wire"
    assert decoded in message, "and what actually arrived"


def test_the_port_validator_really_does_accept_a_bare_scalar():
    """Why the refusal has to be at cast time and not at connect time."""
    from weave.node.port_registry import _is_valid_json

    assert _is_valid_json('5')
    assert _is_valid_json('null')


# ── DataFrame -> Dict ───────────────────────────────────────────────────

def test_a_dataframe_becomes_a_dict_of_plain_lists(casting_on):
    pl = pytest.importorskip("polars")

    result = _cast(pl.DataFrame({"a": [1, 2], "b": ["x", "y"]}), DATAFRAME, DICT)

    assert result == {"a": [1, 2], "b": ["x", "y"]}
    for column in result.values():
        assert type(column) is list, "a Series is a Dict in shape only"


def test_the_dict_survives_the_next_hop_to_json(casting_on):
    """The failure that made this class C, end to end.

    ``to_dict()`` handed back Series, and ``Dict -> JSON`` is
    ``json.dumps`` -- so a two-wire chain that looks legal at connect
    time died with *Object of type Series is not JSON serializable*.
    """
    import json

    pl = pytest.importorskip("polars")

    frame = pl.DataFrame({"a": [1, 2], "b": ["x", "y"]})
    as_json = _cast(_cast(frame, DATAFRAME, DICT), DICT, JSON)

    assert json.loads(as_json) == {"a": [1, 2], "b": ["x", "y"]}


# ── NdArray -> DataFrame ────────────────────────────────────────────────

def test_the_wire_exists_between_nodes_that_ship():
    """This rule was recorded as dormant.  It is not.

    Thirty numpy nodes declare an ``ndarray`` output and the Polars
    Table view declares a ``DataFrame`` input, and both suites are
    bundled -- so the wire is one drag apart.
    """
    pytest.importorskip("polars")
    pytest.importorskip("numpy")

    from weave.node.port_registry import PortRegistry

    assert (NDARRAY, DATAFRAME) in PortRegistry._cast_registry


@pytest.mark.parametrize("build,shape", [
    (lambda np: np.array(5), (1, 1)),
    (lambda np: np.array([1, 2, 3]), (3, 1)),
    (lambda np: np.arange(6).reshape(2, 3), (2, 3)),
])
def test_the_shapes_that_map_onto_a_table(build, shape, casting_on):
    pytest.importorskip("polars")
    np = pytest.importorskip("numpy")

    assert _cast(build(np), NDARRAY, DATAFRAME).shape == shape


def test_a_0d_array_is_one_cell_rather_than_a_typeerror(casting_on):
    """``len()`` of an unsized object was the old answer."""
    pytest.importorskip("polars")
    np = pytest.importorskip("numpy")

    frame = _cast(np.array(5), NDARRAY, DATAFRAME)

    assert frame.to_dict(as_series=False) == {"col_0": [5]}


def test_a_3d_array_refuses_instead_of_nesting_lists_in_one_column(
    casting_on,
):
    """The worst of the three: it rendered, and it was not the data."""
    from weave.node.port_registry import PortCastError

    pytest.importorskip("polars")
    np = pytest.importorskip("numpy")

    with pytest.raises(PortCastError) as caught:
        _cast(np.arange(8).reshape(2, 2, 2), NDARRAY, DATAFRAME)

    message = str(caught.value)
    assert "NdArray -> DataFrame" in message
    assert "3-dimensional" in message and "(2, 2, 2)" in message


def test_the_reverse_direction_is_untouched(casting_on):
    pl = pytest.importorskip("polars")
    pytest.importorskip("numpy")

    array = _cast(pl.DataFrame({"a": [1, 2], "b": [3, 4]}), DATAFRAME, NDARRAY)

    assert array.shape == (2, 2)

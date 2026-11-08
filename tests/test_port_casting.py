# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The cast table's shape, as the audit fixed it.

``docs/PORT_CASTING_AUDIT.md`` classified every registered cast rule
into three groups.  These tests pin the one the audit *changed*: the
thirteen class-B rules that permit a connection without claiming to
transform the value, and the neighbouring class-A rules they are most
easily confused with.

The point of pinning them is that the difference is invisible at the
call site.  ``get_converter`` reports ``(True, None)`` for a
pass-through rule, and ``(True, None)`` is also what identity, an
inheritance upcast and a Generic target return -- so a converter quietly
reinstated here would go unnoticed until a value crossed a wire and came
out as its own repr.
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.node.port_registry import PortRegistry  # noqa: E402


#: (source, target) for every rule the audit put in class B.  ``DataFrame``
#: and ``NdArray`` are optional dependencies; a pair whose type is absent
#: is skipped rather than failed, because a cast table is per environment.
PASS_THROUGH_PAIRS = [
    ("string", "list"),        # characters, not a wrapped string
    ("string", "tuple"),       # same
    ("dirpath", "list"),       # folder contents, and filesystem I/O
    ("dict", "set"),           # drops every value
    ("dict", "list"),          # keys() drops values, items() changes iteration
    ("dict", "tuple"),         # same
    ("dict", "string"),        # repr; Dict -> JSON is the real one
    ("list", "string"),        # repr
    ("tuple", "string"),       # repr
    ("set", "string"),         # repr, in non-deterministic order
    ("ndarray", "string"),     # numpy's *truncated* repr
    ("pilimage", "string"),    # a description of the image
    ("dataframe", "string"),   # polars' box-drawing pretty-print
]


def _pair(source_name, target_name):
    src = PortRegistry._by_name.get(source_name)
    tgt = PortRegistry._by_name.get(target_name)
    return src, tgt


def test_every_class_b_pair_is_registered_but_has_no_converter():
    seen = 0
    for source_name, target_name in PASS_THROUGH_PAIRS:
        src, tgt = _pair(source_name, target_name)
        if src is None or tgt is None:
            continue                      # optional dependency absent
        seen += 1
        key = (src.type_id, tgt.type_id)
        assert key in PortRegistry._cast_registry, (
            f"{source_name} -> {target_name} must stay in the table: "
            "removing it would make the wire illegal, which is a "
            "different change from removing the conversion")
        assert PortRegistry._cast_registry[key] is None, (
            f"{source_name} -> {target_name} grew a converter again")
    assert seen >= 8, "the non-optional class-B pairs should all be present"


def test_a_pass_through_pair_still_connects():
    """Class B is about the *value*, not the wire."""
    src, tgt = _pair("string", "list")
    assert tgt.can_connect_from(src)
    is_valid, converter = PortRegistry.get_converter(src, tgt)
    assert is_valid and converter is None


def test_a_pass_through_cast_hands_back_the_same_object():
    src, tgt = _pair("dict", "set")
    value = {"a": 1, "b": 2}
    assert tgt.cast_value(value, src) is value, (
        "Dict -> Set used to return the keys and drop every value")


def test_the_conversions_class_b_is_confused_with_still_convert():
    """The neighbours that *are* real conversions, so the edit stayed narrow."""
    by = PortRegistry._by_name
    # Dict -> JSON is serialization, unlike Dict -> String.
    assert by["json"].cast_value({"a": 1}, by["dict"]) == '{"a": 1}'
    # List -> Tuple wraps rather than reprs; it is only out of a *Dict*
    # that a sequence target has no single right answer.
    assert by["tuple"].cast_value([1, 2], by["list"]) == (1, 2)
    # DirPath -> String is a path as text; it is DirPath -> List that listed.
    assert isinstance(by["string"].cast_value(by["dirpath"].default_factory(),
                                              by["dirpath"]), str)


def test_no_pass_through_rule_leaked_into_the_rest_of_the_table():
    """Exactly the audited thirteen, and nothing else, converts nothing."""
    actual = {
        (PortRegistry._by_id[s].name.lower(),
         PortRegistry._by_id[t].name.lower())
        for (s, t), conv in PortRegistry._cast_registry.items()
        if conv is None
    }
    assert actual <= set(PASS_THROUGH_PAIRS), (
        f"unaudited pass-through rules: {actual - set(PASS_THROUGH_PAIRS)}")

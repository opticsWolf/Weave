# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

``node_deprecated``: kept for saved scenes, hidden from the palette.

The flag is Weave's half of Silk's ONNX plan (S3): a node class that a
release is phasing out stays registered so saved graphs still load it,
disappears from the add-node menus (both the category tree and the
drag-to-connect search), and the linter says so on every lint. These
tests are Qt-free -- the registry and the AST linter need no widgets.
"""
import os
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.registry.core import NodeRegistry  # noqa: E402
from weave_lint.common import MODE_BY_NAME  # noqa: E402
from weave_lint.engine import run_linter  # noqa: E402
from weave_lint.node import DOMAIN as NODE_DOMAIN  # noqa: E402

STRICT = MODE_BY_NAME["strict"]


class _Base:
    node_class = "Demo"
    node_subclass = "Sub"
    node_name = "Base"


class DeprecatedNode(_Base):
    node_name = "Old"
    node_deprecated = True


class CurrentNode(_Base):
    node_name = "New"


def _registry():
    registry = NodeRegistry()
    registry.register(DeprecatedNode, notify=False)
    registry.register(CurrentNode, notify=False)
    return registry


def test_the_palette_skips_a_deprecated_node():
    tree = _registry().get_tree()
    assert tree == {"Demo": {"Sub": [CurrentNode]}}


def test_the_tree_can_still_be_asked_for_everything():
    everything = _registry().get_tree(include_deprecated=True)
    assert set(everything["Demo"]["Sub"]) == {DeprecatedNode, CurrentNode}


def test_a_saved_scene_still_finds_the_class():
    registry = _registry()
    assert registry.get_node_class("DeprecatedNode") is DeprecatedNode
    assert DeprecatedNode in registry.get_all_nodes()


DEPRECATED_SOURCE = '''\
from weave.node.base import ActiveNode
from weave.registry import register_node


@register_node
class OldNode(ActiveNode):
    node_name = "Old"
    node_deprecated = True

    def __init__(self):
        super().__init__("Old")
'''


def _lint(source: str) -> list:
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "node.py")
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(source)
        diags, _, _ = run_linter(NODE_DOMAIN, [path], STRICT, {"WV523"}, set())
        return diags


def test_the_linter_warns_on_a_deprecated_node():
    diags = _lint(DEPRECATED_SOURCE)
    assert [d.code for d in diags] == ["WV523"]
    assert "remove the class and the flag" in diags[0].message


def test_the_linter_is_quiet_without_the_flag():
    assert _lint(DEPRECATED_SOURCE.replace("    node_deprecated = True\n", "")) == []

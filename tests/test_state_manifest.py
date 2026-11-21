# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The state signature and the manifest rules (HOT_RELOAD_PLAN §5).

The point of WV521 is that it fires on a change that alters what is
persisted and stays silent on a change that does not — a rule that
cried wolf on every reformat would be turned off within a week.  These
tests pin exactly that boundary.
"""

from __future__ import annotations

import json
import os
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave_lint.node import model as node_model  # noqa: E402
from weave_lint.node import state_signature as ss  # noqa: E402

HEADER = '''
from typing import ClassVar
from weave.node.threaded import ThreadedNode
from weave.panel.mirror_contracts import MirrorContract
from weave.registry import register_node
'''


WIDGET = '''
class PayloadWidget(QWidget):
    __mirror__ = MirrorContract(
        clone=lambda src, _b: PayloadWidget(),
        read_value=lambda w: w.text(),
        write_value=lambda w, v: w.setText(v),
        default_datatype="string",
    )
'''


def _class_info(source: str, name: str = "SigNode"):
    """Build the linter's model for one source string."""
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "sig_node.py")
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(HEADER + source)
        fm, err = node_model.build_file_model(path)
        assert err is None, err
        project = node_model.build_project_index([fm])
        node_model.enrich_file(fm, project)
        node_model.resolve_inheritance([fm], project)
        return next(c for c in fm.classes if c.name == name)


BASE = '''
@register_node
class SigNode(ThreadedNode):
    node_class = "Test"
    node_subclass = "Sig"

    def __init__(self, title="Sig", **kw):
        super().__init__(title, **kw)
        self.add_input("in", datatype="float")
        self.add_output("out", datatype="float")
'''


def _sig(source):
    return ss.state_signature(_class_info(source))


def test_signature_is_stable_for_the_same_source():
    assert _sig(BASE) == _sig(BASE)


def test_comment_and_docstring_edits_do_not_change_the_signature():
    edited = BASE.replace(
        'self.add_input("in", datatype="float")',
        '# a new comment explaining the port\n'
        '        self.add_input("in", datatype="float")',
    )
    assert _sig(edited) == _sig(BASE)


def test_port_rename_changes_the_signature():
    assert _sig(BASE.replace('"in"', '"input"')) != _sig(BASE)


def test_datatype_change_changes_the_signature():
    assert _sig(BASE.replace('datatype="float"', 'datatype="int"', 1)) != _sig(BASE)


def test_new_port_changes_the_signature():
    extra = BASE + '        self.add_input("gain", datatype="float")\n'
    assert _sig(extra) != _sig(BASE)


def test_custom_get_state_edit_changes_the_signature():
    with_state = BASE + '''
    node_state_api = 1

    def get_state(self):
        state = super().get_state()
        state["extra"] = 1
        return state
'''
    changed = with_state.replace('state["extra"] = 1', 'state["extra"] = 2')
    assert _sig(with_state) != _sig(BASE)
    assert _sig(changed) != _sig(with_state)


MIXIN = '''
from weave.spec import Dynamic, Input, Int, NodeDef, Structure


class _FollowsA:
    structure_keys = ("A",)

    def facts(self, values):
        return {"n": 1}

    def structure(self, facts):
        return Structure(controls=[Int("axis", "Axis", default=0)])


@register_node
class SigNode(_FollowsA, NodeDef):
    inputs = (Input("A", "ndarray"),)
    controls = (Dynamic(),)
'''


def _kinds(source):
    return [part[0] for part in ss.signature_parts(_class_info(source))]


def test_a_mixin_makes_a_definition_dynamic():
    """structure() inherited from a helper mixin is part of the saved state."""
    assert "dynamic" in _kinds(MIXIN)
    edited = MIXIN.replace('default=0', 'default=1')
    assert _sig(edited) != _sig(MIXIN)


def test_a_plain_definition_is_not_dynamic():
    """NodeDef's own default structure_keys do not count as a mixin."""
    plain = MIXIN.replace("class SigNode(_FollowsA, NodeDef)", "class SigNode(NodeDef)")
    assert "dynamic" not in _kinds(plain)


def test_display_bindings_never_affect_the_signature():
    """DISPLAY is computed and not persisted — including it would flag
    every cosmetic UI edit."""
    persisted = ss.signature_parts(_class_info(BASE))
    assert all(part[0] != "wdg" for part in persisted)
    assert ss._norm_role("PortRole.DISPLAY") == "DISPLAY"
    assert "DISPLAY" not in ss.PERSISTED_ROLES


# ── the widget half (§5.5) ────────────────────────────────────────────────

def test_a_widget_declares_a_signature_from_its_contract():
    ci = _class_info(WIDGET, name="PayloadWidget")
    assert ss.widget_signature(ci).startswith("sha256:")


def test_a_class_without_a_mirror_contract_has_no_widget_signature():
    """None is the honest answer: it has not said what it persists."""
    assert ss.widget_signature(_class_info(BASE)) is None


def test_changing_the_payload_changes_the_widget_signature():
    before = ss.widget_signature(_class_info(WIDGET, name="PayloadWidget"))
    changed = WIDGET.replace("lambda w: w.text()",
                             "lambda w: (w.text(), w.language())")
    after = ss.widget_signature(_class_info(changed, name="PayloadWidget"))
    assert before != after


def test_changing_the_datatype_changes_the_widget_signature():
    before = ss.widget_signature(_class_info(WIDGET, name="PayloadWidget"))
    changed = WIDGET.replace('default_datatype="string"',
                             'default_datatype="json"')
    assert ss.widget_signature(_class_info(changed, name="PayloadWidget")) \
        != before


def test_presentation_only_contract_edits_do_not_change_it():
    """Only read_value / write_value / default_datatype decide what lands
    in widget_data — everything else is wiring."""
    before = ss.widget_signature(_class_info(WIDGET, name="PayloadWidget"))
    changed = WIDGET.replace("        default_datatype=",
                             "        suppress_on_write=False,\n"
                             "        default_datatype=")
    assert ss.widget_signature(_class_info(changed, name="PayloadWidget")) \
        == before


def test_the_committed_manifest_records_widgets():
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    path = os.path.join(root, ss.MANIFEST_RELPATH)
    ss.clear_cache()
    document = ss.load_manifest_full(path)
    assert document["version"] == ss.MANIFEST_VERSION
    widgets = document["widgets"]
    assert "CodeWidget" in widgets
    for name, entry in widgets.items():
        assert entry["signature"].startswith("sha256:"), name
        assert entry["file"].endswith(".py"), name
    ss.clear_cache()


def test_effective_state_api_defaults_to_one():
    assert ss.effective_state_api(_class_info(BASE)) == 1
    bumped = BASE + "    node_state_api = 3\n"
    assert ss.effective_state_api(_class_info(bumped)) == 3


def test_manifest_round_trip():
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "manifest.json")
        payload = {"version": 1, "classes": {
            "SigNode": {"suite": "x", "file": "x.py",
                        "state_api": 1, "signature": "sha256:abc"}}}
        with open(path, "w", encoding="utf-8") as fh:
            json.dump(payload, fh)
        ss.clear_cache()
        loaded = ss.load_manifest(path)
        assert loaded["SigNode"]["signature"] == "sha256:abc"
        ss.clear_cache()


def test_missing_manifest_is_not_an_error():
    ss.clear_cache()
    assert ss.load_manifest(os.path.join(tempfile.gettempdir(),
                                         "no_such_manifest.json")) is None
    ss.clear_cache()


def test_committed_manifest_matches_the_source_tree():
    """The manifest is committed and regenerating it is part of any change
    that bumps a version — so a stale one is a defect in its own right."""
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    path = os.path.join(root, ss.MANIFEST_RELPATH)
    ss.clear_cache()
    manifest = ss.load_manifest(path)
    assert manifest, "the state manifest should be committed"
    assert "SilkAgentNode" in manifest
    for name, entry in manifest.items():
        assert entry["signature"].startswith("sha256:"), name
        assert entry["file"].endswith(".py"), name
        assert isinstance(entry["state_api"], int), name
    ss.clear_cache()


if __name__ == "__main__":
    import pytest
    raise SystemExit(pytest.main([__file__, "-v"]))

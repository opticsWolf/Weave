# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Binding-policy resolution (Option C: contract-level default_policy).

Covers weave.widgetcore.core._resolve_default_policy via register_widget:

1. Explicit ``policy=`` wins over everything.
2. A caller-supplied ``role=`` maps DISPLAY → TRANSIENT / else DEFAULT and
   suppresses the contract's ``default_policy`` (the ToolTreeWidget fix).
3. With neither, the contract's ``default_policy`` applies (buttons → ACTION).
4. Otherwise the contract-defaulted role is mapped (QLabel → TRANSIENT,
   plain value widgets → OUTPUT → DEFAULT).
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import pytest


@pytest.fixture(scope="module")
def qapp():
    from PySide6.QtWidgets import QApplication
    app = QApplication.instance() or QApplication([])
    yield app


def _register(widget, **kwargs):
    from weave.widgetcore.core import WidgetCore
    core = WidgetCore()
    core.register_widget("p", widget, **kwargs)
    return core._bindings["p"]


def test_button_without_role_resolves_to_action(qapp):
    from PySide6.QtWidgets import QPushButton
    from weave.widgetcore.binding_policy import ACTION
    from weave.widgetcore.port_models import PortRole

    b = _register(QPushButton("Run"), add_to_layout=False)
    assert b.policy is ACTION
    # Topology still comes from the contract's default_role.
    assert b.role is PortRole.INTERNAL


def test_toolbutton_without_role_resolves_to_action(qapp):
    from PySide6.QtWidgets import QToolButton
    from weave.widgetcore.binding_policy import ACTION

    assert _register(QToolButton(), add_to_layout=False).policy is ACTION


def test_caller_data_role_overrides_contract_policy(qapp):
    """The ToolTreeWidget fix: an explicit data role forces DEFAULT even
    when the contract carries a default_policy / action_signal."""
    from PySide6.QtWidgets import QPushButton
    from weave.widgetcore.binding_policy import DEFAULT
    from weave.widgetcore.port_models import PortRole

    b = _register(QPushButton("Go"), role=PortRole.INTERNAL, add_to_layout=False)
    assert b.policy is DEFAULT


def test_explicit_policy_beats_role_and_contract(qapp):
    from PySide6.QtWidgets import QPushButton
    from weave.widgetcore.binding_policy import PASSIVE
    from weave.widgetcore.port_models import PortRole

    b = _register(QPushButton("Go"), role=PortRole.INTERNAL,
                  policy=PASSIVE, add_to_layout=False)
    assert b.policy is PASSIVE


def test_display_role_maps_to_transient(qapp):
    from PySide6.QtWidgets import QLabel
    from weave.widgetcore.binding_policy import TRANSIENT
    from weave.widgetcore.port_models import PortRole

    # Caller-supplied DISPLAY role
    b = _register(QLabel("x"), role=PortRole.DISPLAY, add_to_layout=False)
    assert b.policy is TRANSIENT

    # Contract-defaulted DISPLAY role (QLabel: default_role="display")
    b2 = _register(QLabel("y"), add_to_layout=False)
    assert b2.role is PortRole.DISPLAY
    assert b2.policy is TRANSIENT


def test_value_widget_defaults_to_output_default(qapp):
    from PySide6.QtWidgets import QSpinBox
    from weave.widgetcore.binding_policy import DEFAULT
    from weave.widgetcore.port_models import PortRole

    b = _register(QSpinBox(), add_to_layout=False)
    assert b.role is PortRole.OUTPUT
    assert b.policy is DEFAULT


def test_custom_contract_default_policy_applies(qapp):
    from PySide6.QtWidgets import QWidget
    from weave.panel.mirror_contracts import MirrorContract
    from weave.widgetcore.binding_policy import STREAM_ONLY

    class StreamSurface(QWidget):
        __mirror__ = MirrorContract(
            clone=lambda src, _b: type(src)(),
            default_role="internal",
            default_policy=STREAM_ONLY,
        )

    assert _register(StreamSurface(), add_to_layout=False).policy is STREAM_ONLY


def test_invalid_role_string_raises(qapp):
    from PySide6.QtWidgets import QSpinBox

    with pytest.raises(ValueError, match="Invalid role"):
        _register(QSpinBox(), role="action", add_to_layout=False)

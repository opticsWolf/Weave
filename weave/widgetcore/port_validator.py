# widget_port_validator.py (Corrected)
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only
"""
from weave.widgetcore.port_models import PortRole, PortDefinition, WidgetBinding
from weave.widgetcore.binding_policy import DEFAULT  # <-- Explicitly import the default policy instance
from PySide6.QtWidgets import QWidget

def test_binding_defaults():
    w = QWidget()

    # Test 1: Binding instantiation and defaults
    b = WidgetBinding(port_name="gain", widget=w, role=PortRole.INPUT)
    assert b.policy is DEFAULT, "Policy should default to the global DEFAULT instance"
    assert b._debounce_timer is None, "Debounce timer should be None initially"

    # Test 2: PortDefinition immutability
    p = PortDefinition(name="out_volts", datatype="float", role=PortRole.OUTPUT)
    assert p.default is None

    try:
        p.name = "invalid_mutation"  # Should raise FrozenInstanceError
        raise AssertionError("Frozen dataclass should not allow attribute assignment")
    except Exception as e:
        assert type(e).__name__ == "FrozenInstanceError", f"Expected FrozenInstanceError, got {type(e)}"

if __name__ == "__main__":
    test_binding_defaults()
    print("All validation checks passed.")

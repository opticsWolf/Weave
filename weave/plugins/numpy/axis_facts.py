# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

axis_facts.py
-------------
An ``axis`` control ranged to the dimensions of the array on input ``A``.

Mixed into declarative NumPy nodes (``docs/DECLARATIVE_NODES.md``) ahead of
``NodeDef``: the node becomes dynamic on ``A``, the one fact is the array's
``ndim``, and ``structure()`` declares the axis with ``maximum = ndim - 1``.
The node places it with a ``Dynamic()`` in its controls.  No Qt imports.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, Optional

import numpy as np

from weave.spec import Int, Structure
from weave.spec.fields import ShowWhen


class AxisFollowsInput:
    """Dynamic on input ``A``: an ``axis`` control sized to its ``ndim``.

    With ``axis_flat`` the axis starts at -1, which reduces over the
    flattened array (the hand-written nodes showed it as "None (Flat)").
    """

    structure_keys = ("A",)

    axis_flat: ClassVar[bool] = True
    axis_label: ClassVar[str] = "Axis (-1 = flat)"
    axis_show_when: ClassVar[ShowWhen] = None

    def facts(self, values: Dict[str, Any]) -> Dict[str, Any]:
        a = values.get("A")
        if a is None:
            return {"ndim": 1}
        try:
            return {"ndim": max(1, int(np.ndim(a)))}
        except Exception:
            return {"ndim": 1}

    def structure(self, facts: Dict[str, Any]) -> Structure:
        low = -1 if self.axis_flat else 0
        return Structure(controls=[
            Int("axis", self.axis_label, default=low, minimum=low,
                maximum=max(0, facts["ndim"] - 1), show_when=self.axis_show_when),
        ])

    def legacy_facts(self, state: Dict[str, Any]) -> Optional[Dict[str, Any]]:
        # The hand-written nodes saved no shape: keep room for the saved axis.
        axis = (state.get("widget_data") or {}).get("axis")
        try:
            return {"ndim": max(1, int(axis) + 1)}
        except (TypeError, ValueError):
            return None

# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

separator_line.py
-----------------
A reusable horizontal separator for Weave node bodies.
"""

__all__ = ["SeparatorLine"]

from typing import Optional
from PySide6.QtWidgets import QFrame, QWidget
from weave.panel.mirror_contracts import MirrorContract


class SeparatorLine(QFrame):
    """
    A reusable horizontal separator for Weave nodes.
    Maintains visibility in both the node body and mirror panels
    by opting out of the proxy's ContainerTransparencyFilter.
    """

    def __init__(self, margin: int = 4, parent: Optional[QWidget] = None) -> None:
        super().__init__(parent)

        # Store for the mirror clone factory below — without this,
        # `src._margin` in __mirror__ would raise AttributeError and
        # MirrorManagerMixin would silently fall back to a vanilla QFrame.
        self._margin = margin

        self.setFrameShape(QFrame.Shape.HLine)
        self.setFrameShadow(QFrame.Shadow.Sunken)
        self.setMinimumHeight((margin * 2) + 2)

        # CRITICAL: Opt-out of WidgetCore's ContainerTransparencyFilter.
        # Without this, palette_bridge.py forcibly applies "border: none"
        # to all QFrames in the node to let the node body show through.
        self.setProperty("opaque_bg", True)

    # ── Mirror contract ───────────────────────────────────────────────────
    # Must live INSIDE the class body — resolve_mirror_contract() looks up
    # `cls.__dict__["__mirror__"]` and walks the MRO. A module-level binding
    # is invisible to it, so the manager would fall through to the generic
    # QFrame fallback (which strips `opaque_bg` and looks like the default
    # separator).
    __mirror__ = MirrorContract(
        clone=lambda src, _b: SeparatorLine(margin=src._margin),
    )
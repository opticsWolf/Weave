# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

separator_line.py
-----------------
A reusable horizontal separator for Weave node bodies.

It has no look of its own: it is a plain ``HLine`` frame, and Lace's
style draws it -- one flat stroke in Lace's outline colour, the same
line as in any Lace panel, following every theme switch.
"""

__all__ = ["SeparatorLine"]

from typing import Optional
from PySide6.QtWidgets import QFrame, QWidget
from weave.panel.mirror_contracts import MirrorContract


class SeparatorLine(QFrame):
    """
    A reusable horizontal separator for Weave nodes, drawn by Lace.
    Visible in both the node body and mirror panels: the proxy's
    ContainerTransparencyFilter leaves line frames alone, and the
    ``opaque_bg`` opt-out says so explicitly.
    """

    def __init__(self, margin: int = 4, parent: Optional[QWidget] = None) -> None:
        super().__init__(parent)

        # Store for the mirror clone factory below — without this,
        # `src._margin` in __mirror__ would raise AttributeError and
        # MirrorManagerMixin would silently fall back to a vanilla QFrame.
        self._margin = margin

        self.setFrameShape(QFrame.Shape.HLine)
        # Plain: the shadow only ever meant a bevel, and Lace draws none.
        self.setFrameShadow(QFrame.Shadow.Plain)
        self.setMinimumHeight((margin * 2) + 2)

        # Keep out of WidgetCore's ContainerTransparencyFilter, whose
        # "border: none" would erase the line.  The filter already skips
        # line frames; the opt-out states it for the reader (and WVW502).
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

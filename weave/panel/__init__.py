# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Dock-panel layer: panel mirroring of node widgets, dock properties,
and panel chrome.

Exports are lazy (see ``weave._lazy``) to stay robust against
module-level import cycles between the node, canvas, panel, and
widgetcore layers.
"""

from weave._lazy import lazy_exports

__getattr__, __dir__, __all__ = lazy_exports(__name__, globals(), {
    "MirrorContract": "weave.panel.mirror_contracts:MirrorContract",
    "DockProperties": "weave.panel.dock_properties:DockProperties",
})

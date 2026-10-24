# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

A canvas's plugin watcher (P9): a ``QTimer`` that reloads the components
whose artefact changed on disk (``weave.plugin.PluginWatcher``) and marks
the canvas's nodes of the reloaded kinds dirty, so they compute again on
the new build.
"""
from __future__ import annotations

from typing import Any, Dict, List, Optional

from weave.plugin import PluginHost, PluginWatcher

__all__ = ["CanvasPluginWatcher", "watch_plugins"]


class CanvasPluginWatcher:
    """*host*'s watcher on *canvas*, ticking every *interval_ms*."""

    def __init__(self, canvas: Any, host: PluginHost, interval_ms: int = 1000) -> None:
        from PySide6.QtCore import QTimer
        self.canvas = canvas
        host.attach(canvas)
        self.watcher = PluginWatcher(host, interval=0.0, on_reload=self._reloaded)
        self.timer = QTimer()
        self.timer.setInterval(interval_ms)
        self.timer.timeout.connect(self.tick)
        self.timer.start()

    def tick(self) -> List[Dict[str, Any]]:
        return self.watcher.tick()

    def _reloaded(self, reports: List[Dict[str, Any]]) -> None:
        kinds = {k.split(":")[-1] for r in reports if r.get("outcome") == "loaded" for k in r.get("kinds", [])}
        if not kinds:
            return
        engine = getattr(self.canvas, "canvas_engine", None)
        nodes = engine.nodes() if engine is not None else list(getattr(self.canvas, "nodes", lambda: [])())
        for node in nodes:
            if type(node).__name__ in kinds and hasattr(node, "set_dirty"):
                node.set_dirty("plugin_reload")

    def stop(self) -> None:
        self.timer.stop()


def watch_plugins(canvas: Any, host: PluginHost, interval_ms: int = 1000) -> CanvasPluginWatcher:
    """Reload *host*'s changed components while *canvas* is open."""
    return CanvasPluginWatcher(canvas, host, interval_ms)

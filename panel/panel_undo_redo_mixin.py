# weave/panel/mixins/undo_redo.py
"""Mixin for intercepting Undo/Redo keyboard events."""
from __future__ import annotations
import logging
from typing import Optional, TYPE_CHECKING

from PySide6.QtCore import QObject, QEvent, Qt, Slot
from PySide6.QtWidgets import QWidget, QGraphicsView

if TYPE_CHECKING:
    from weave.node.node_core import Node

log = logging.getLogger("NodePanel")


class UndoRedoInterceptorMixin:
    """
    Mixin responsible for intercepting keyboard events (Ctrl+Z/Ctrl+Shift+Z) 
    and forwarding them to the canvas command provider.
    
    Expects the host class to provide:
        - self._node (Optional[Node])
    """

    def eventFilter(self, obj: QObject, event: QEvent) -> bool:
        """Reroute Ctrl+Z / Ctrl+Shift+Z to the canvas command provider."""
        if event.type() != QEvent.Type.KeyPress:
            return super().eventFilter(obj, event)  # type: ignore[misc]

        # Only intercept events targeted at widgets in our subtree
        if not isinstance(obj, QWidget):
            return super().eventFilter(obj, event)  # type: ignore[misc]
            
        if obj is not self and not self.isAncestorOf(obj):
            return super().eventFilter(obj, event)  # type: ignore[misc]

        mod = event.modifiers()
        key = event.key()
        
        ctrl = bool(mod & Qt.KeyboardModifier.ControlModifier)
        meta = bool(mod & Qt.KeyboardModifier.MetaModifier)
        shift = bool(mod & Qt.KeyboardModifier.ShiftModifier)
        alt = bool(mod & Qt.KeyboardModifier.AltModifier)

        # Match exactly Ctrl+Z and Ctrl+Shift+Z (and Cmd equivalents on macOS)
        if not ((ctrl or meta) and not alt and key == Qt.Key.Key_Z):
            return super().eventFilter(obj, event)  # type: ignore[misc]

        provider = self._find_command_provider()
        
        if provider is None:
            return super().eventFilter(obj, event)  # type: ignore[misc]

        if shift:
            provider.cmd_redo()
        else:
            provider.cmd_undo()
            
        return True

    @Slot()
    def _handle_undo(self) -> None:
        """Forward an undo request to the canvas command provider."""
        provider = self._find_command_provider()
        if provider is not None:
            provider.cmd_undo()

    @Slot()
    def _handle_redo(self) -> None:
        """Forward a redo request to the canvas command provider."""
        provider = self._find_command_provider()
        if provider is not None:
            provider.cmd_redo()

    def _find_command_provider(self):
        """Locate the canvas CanvasCommandsMixin for undo/redo dispatch."""
        # 1. Via the bound node
        node = self._node
        if node is not None:
            try:
                scene = node.scene()
            except RuntimeError:
                scene = None
                
            if scene is not None:
                provider = getattr(scene, "_context_menu_provider", None)
                if provider is not None:
                    return provider

        # 2. Fallback — locate top-level window and find QGraphicsView
        try:
            win = self.window()
        except RuntimeError:
            return None
            
        if win is None:
            return None
            
        try:
            view = win.findChild(QGraphicsView)
        except RuntimeError:
            return None
            
        if view is None:
            return None
            
        try:
            scene = view.scene()
        except RuntimeError:
            return None
            
        if scene is None:
            return None
            
        return getattr(scene, "_context_menu_provider", None)

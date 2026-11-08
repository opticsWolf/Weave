# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only
"""

from typing import Dict, Any, Optional
from PySide6.QtWidgets import (
    QFrame, QGraphicsView, QGraphicsScene, QGraphicsItem, QGraphicsProxyWidget
)
from PySide6.QtCore import Qt, QEvent, QPointF, QRectF, QTimer
from PySide6.QtGui import QPainter, QMouseEvent, QColor, QPaintEvent, QRegion

from weave.themes.styles import get_style_manager, StyleCategory

#: Logical pixels the exposed region of a paint event is grown by before
#: the view picks the items to draw.  See CanvasView.paintEvent.
EXPOSED_PAD = 2


class CanvasView(QGraphicsView):
    """
    A highly optimized QGraphicsView for node editors.

    Features:
    - Configurable Zoom Limits & Sensitivity via set_config().
    - Middle-click panning (native handling without synthetic events).
    - Rubber band selection.
    - Centralized Zoom API.
    - Dynamic style management from StyleManager.
    """

    def __init__(
        self,
        scene: QGraphicsScene,
        parent=None
    ):
        super().__init__(scene, parent)
        self._style_manager = get_style_manager()
        self._style_manager.register(self, StyleCategory.CANVAS)
        self.setRenderHint(QPainter.RenderHint.Antialiasing)
        # Edge to edge in any host.  QFrame's default StyledPanel keeps a
        # 1 px margin; Lace draws no frame round dock content, so the
        # margin showed the view's Base fill (white on light themes).
        self.setFrameShape(QFrame.Shape.NoFrame)

        self._current_zoom = 1.0
        self._config: Dict[str, Any] = {}
        self._initial_theme_applied = False
        self._is_panning = False
        self._pan_start_pos = QPointF()

        self.setDragMode(QGraphicsView.DragMode.RubberBandDrag)
        self.setTransformationAnchor(QGraphicsView.ViewportAnchor.AnchorUnderMouse)
        self.setResizeAnchor(QGraphicsView.ViewportAnchor.AnchorUnderMouse)

        self._apply_initial_styles()
        self.setViewportUpdateMode(QGraphicsView.BoundingRectViewportUpdate)

    def paintEvent(self, event: QPaintEvent) -> None:
        """Paint with the exposed region grown by ``EXPOSED_PAD``.

        On a fractional device-pixel ratio (125 %, 150 % scaling) the
        backing store rounds a dirty rect outward to whole device pixels,
        but the view picks items — and items such as text and proxy
        widgets clip their own painting — by the unrounded logical rect.
        The edge row then gets background without the item over it: a
        faint line through titles and widget frames that stays until the
        next repaint there.  Growing the exposed region lets those items
        paint the edge; the painter is still clipped to the real dirty
        region, so no extra pixels are written.
        """
        grown = QRegion()
        for rect in event.region():
            grown += rect.adjusted(-EXPOSED_PAD, -EXPOSED_PAD, EXPOSED_PAD, EXPOSED_PAD)
        super().paintEvent(QPaintEvent(grown))

    def _apply_initial_styles(self):
        self.set_config(**self._get_canvas_config())
        bg_color_val = self._style_manager.get(StyleCategory.CANVAS, 'bg_color')
        parsed_color = self._parse_color(bg_color_val)
        if parsed_color:
            self._apply_bg_color(parsed_color)

    def _get_canvas_config(self) -> Dict[str, Any]:
        return {
            'zoom_min': self._style_manager.get(StyleCategory.CANVAS, 'zoom_min', 0.2),
            'zoom_max': self._style_manager.get(StyleCategory.CANVAS, 'zoom_max', 3.0),
            'zoom_factor': self._style_manager.get(StyleCategory.CANVAS, 'zoom_factor', 1.15),
            'scrollbar_policy': self._style_manager.get(StyleCategory.CANVAS, 'scrollbar_policy', 'never')
        }

    def _apply_bg_color(self, color: QColor):
        palette = self.palette()
        palette.setColor(self.backgroundRole(), color)
        self.setPalette(palette)

    def _parse_color(self, color_val: Any) -> Optional[QColor]:
        try:
            if isinstance(color_val, QColor):
                return color_val
            if isinstance(color_val, (list, tuple)) and len(color_val) >= 3:
                r, g, b = int(color_val[0]), int(color_val[1]), int(color_val[2])
                a = int(color_val[3]) if len(color_val) > 3 else 255
                return QColor(r, g, b, a)
            if isinstance(color_val, str):
                return QColor(color_val)
        except (ValueError, TypeError) as e:
            from weave.logger import get_logger
            get_logger("CanvasView").warning(f"Failed to parse view bg_color '{color_val}': {e}")
        return None

    def set_config(self, **kwargs):
        self._config.update(kwargs)
        self._apply_scrollbar_policy()

    def _apply_scrollbar_policy(self):
        policy_map = {
            "always": Qt.ScrollBarPolicy.ScrollBarAlwaysOn,
            "never":  Qt.ScrollBarPolicy.ScrollBarAlwaysOff,
            "auto":   Qt.ScrollBarPolicy.ScrollBarAsNeeded
        }
        policy_str = self._config.get('scrollbar_policy', 'never').lower()
        qt_policy = policy_map.get(policy_str, Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        self.setVerticalScrollBarPolicy(qt_policy)
        self.setHorizontalScrollBarPolicy(qt_policy)

    def showEvent(self, event) -> None:
        super().showEvent(event)
        if not self._initial_theme_applied:
            self._initial_theme_applied = True
            QTimer.singleShot(0, self._reapply_theme)

    def _reapply_theme(self) -> None:
        self._style_manager.apply_theme_and_prefs(
            self._style_manager.current_theme
        )

    def wheelEvent(self, event):
        # 1. Delegate to widget first
        item = self.itemAt(event.position().toPoint())
        while item is not None:
            if isinstance(item, QGraphicsProxyWidget):
                # Prevent QGraphicsView from scrolling its own scrollbars
                # if the widget reaches its scroll limit and ignores the event.
                h_bar = self.horizontalScrollBar()
                v_bar = self.verticalScrollBar()
                h_val = h_bar.value()
                v_val = v_bar.value()

                # Let the view translate the QWheelEvent natively
                super().wheelEvent(event)

                # Restore scrollbar values to completely block canvas scrolling bleed
                h_bar.setValue(h_val)
                v_bar.setValue(v_val)
                event.accept()
                return
            item = item.parentItem()

        # 2. Canvas zoom (only if we didn't hit a proxy widget)
        factor = self._config.get('zoom_factor', 1.15)
        zoom_factor = factor if event.angleDelta().y() > 0 else 1.0 / factor
        new_zoom = self._current_zoom * zoom_factor

        z_min = self._config.get('zoom_min', 0.2)
        z_max = self._config.get('zoom_max', 3.0)

        if z_min <= new_zoom <= z_max:
            self.scale(zoom_factor, zoom_factor)
            self._current_zoom = new_zoom

        event.accept()

    def mousePressEvent(self, event: QMouseEvent):
        # A new gesture while we still believe we are panning means the
        # middle-button release never arrived (focus change, cursor left the
        # view, a modal opened). Close the pan out before anything else so the
        # view is not left hand-scrolling and non-interactive.
        if self._is_panning and event.button() != Qt.MouseButton.MiddleButton:
            self._stop_panning(event)

        # Prevent right-click from starting a rubber band selection drag
        if event.button() == Qt.MouseButton.RightButton:
            self.setDragMode(QGraphicsView.DragMode.NoDrag)
        elif event.button() == Qt.MouseButton.LeftButton:
            self.setDragMode(QGraphicsView.DragMode.RubberBandDrag)

        # MMB policy check BEFORE scene dispatch
        if event.button() == Qt.MouseButton.MiddleButton:
            scene_pos = self.mapToScene(event.position().toPoint())
            item = self.itemAt(event.position().toPoint())
            while item is not None:
                if isinstance(item, QGraphicsProxyWidget):
                    root = item.widget()
                    if root:
                        router = getattr(self.scene(), "interaction_router", None)
                        # Resolve from the leaf under the cursor up to the proxy
                        # root, so view-like widgets (plot viewport) resolve their
                        # ancestor's contract, not the contract-less root.
                        local = item.mapFromScene(scene_pos).toPoint()
                        leaf = root.childAt(local) or root
                        policy = None
                        if router:
                            policy, _ = router.registry.resolve_policy_at(leaf, root)
                        if policy and Qt.MouseButton.MiddleButton in policy.native_buttons:
                            super().mousePressEvent(event)  # Widget handles it natively
                            return
                item = item.parentItem()

            # No proxy hit, or proxy allows canvas to handle MMB
            self._start_panning(event)
            return

        self._dispatch_press(event)

    @staticmethod
    def _shift_as_ctrl(event: QMouseEvent) -> Optional[QMouseEvent]:
        """Shift+left click selects like Ctrl+left click: it adds a node
        to the selection, or takes a selected one out (a Shift rubber band
        adds too).  Qt selects on Ctrl only, so the event gets Ctrl added;
        Shift stays on it, since Shift still inverts grid snapping while
        the nodes are dragged.  None when the event needs no change."""
        mods = event.modifiers()
        if (event.button() != Qt.MouseButton.LeftButton
                or not mods & Qt.KeyboardModifier.ShiftModifier
                or mods & Qt.KeyboardModifier.ControlModifier):
            return None
        return QMouseEvent(event.type(), event.position(), event.globalPosition(),
                           event.button(), event.buttons(),
                           mods | Qt.KeyboardModifier.ControlModifier)

    def _dispatch_press(self, event: QMouseEvent) -> None:
        mapped = self._shift_as_ctrl(event)
        super().mousePressEvent(mapped or event)
        if mapped is not None:
            event.setAccepted(mapped.isAccepted())

    def mouseMoveEvent(self, event: QMouseEvent):
        # ScrollHandDrag handles the coordinate translation automatically
        super().mouseMoveEvent(event)

    def mouseReleaseEvent(self, event: QMouseEvent):
        if event.button() == Qt.MouseButton.MiddleButton and self._is_panning:
            self._stop_panning(event)
            return
        mapped = self._shift_as_ctrl(event)
        super().mouseReleaseEvent(mapped or event)
        if mapped is not None:
            event.setAccepted(mapped.isAccepted())

    def _start_panning(self, event: QMouseEvent):
        """Drive ``ScrollHandDrag`` from the middle button.

        Qt only hand-scrolls on the **left** button, so the middle-button press
        is replayed as a synthetic left press.  The view is put in
        non-interactive mode for the duration: hand-scrolling still works (Qt
        handles it above the interaction check), but the synthetic press and
        its release are kept out of the scene.  Without that the scene sees a
        left-button press it never sees released if the real middle-button
        release goes missing — leaving an implicit mouse grab on the node under
        the cursor, which then teleports on the next click (see
        ``Canvas._drop_stale_grab``).  It also silently selected that node and
        armed the state machine's node-drag bookkeeping.
        """
        self._is_panning = True
        self.setInteractive(False)
        self.setDragMode(QGraphicsView.DragMode.ScrollHandDrag)
        fake = QMouseEvent(
            QEvent.Type.MouseButtonPress,
            event.position(), event.globalPosition(),
            Qt.MouseButton.LeftButton, Qt.MouseButton.LeftButton,
            event.modifiers()
        )
        super().mousePressEvent(fake)

    def _stop_panning(self, event: QMouseEvent):
        self._is_panning = False
        fake = QMouseEvent(
            QEvent.Type.MouseButtonRelease,
            event.position(), event.globalPosition(),
            Qt.MouseButton.LeftButton, Qt.MouseButton.NoButton,
            event.modifiers()
        )
        super().mouseReleaseEvent(fake)
        self.setDragMode(QGraphicsView.DragMode.RubberBandDrag)
        self.setInteractive(True)

    def mouseDoubleClickEvent(self, event):
        if (event.modifiers() & Qt.KeyboardModifier.ControlModifier and
            event.button() == Qt.MouseButton.RightButton):
            item = self.itemAt(event.position().toPoint())
            if item:
                self._focus_on_item(item)
            else:
                self.fit_content()
            event.accept()
        else:
            super().mouseDoubleClickEvent(event)

    def reset_zoom(self):
        rect = self.scene().itemsBoundingRect()
        target_center = rect.center() if not rect.isNull() else QPointF(0, 0)
        self._perform_safe_zoom_and_center(1.0, target_center)

    def fit_content(self):
        self._fit_rect(self.scene().itemsBoundingRect())

    def _fit_rect(self, rect: QRectF, margin: float = 0.05) -> None:
        """Zoom and centre so *rect* fits the viewport, with a margin.

        The scale is whatever makes the rect fit on its tighter axis,
        clamped to the configured zoom range — so a rect larger than the
        viewport zooms *out* to show all of it, which is the whole point
        of framing something.
        """
        if rect.isNull() or rect.width() <= 0 or rect.height() <= 0:
            return
        rect = rect.adjusted(-rect.width() * margin, -rect.height() * margin,
                              rect.width() * margin,  rect.height() * margin)
        viewport_rect = self.viewport().rect()
        if viewport_rect.width() == 0 or viewport_rect.height() == 0:
            return

        ratio_w = viewport_rect.width() / rect.width()
        ratio_h = viewport_rect.height() / rect.height()
        new_scale = min(ratio_w, ratio_h)

        z_min = self._config.get('zoom_min', 0.2)
        z_max = self._config.get('zoom_max', 3.0)
        new_scale = max(z_min, min(z_max, new_scale))

        self._perform_safe_zoom_and_center(new_scale, rect.center())

    def _focus_on_item(self, item: QGraphicsItem):
        """Frame *item*'s node — the whole of it — in the viewport.

        Two things used to go wrong here.  ``itemAt`` hands back the leaf
        under the cursor — a port, a header, a label, the embedded widget
        proxy — so the framing was computed from whichever fragment
        happened to be clicked rather than from the node.  And the zoom
        was pinned to ``zoom_max`` regardless of size, so anything bigger
        than the viewport at that scale was framed with its edges cut off.

        Resolving up to the owning node and fitting its scene rect fixes
        both: a small node still zooms in (up to ``zoom_max``), a large one
        zooms out far enough to show all of it.
        """
        target = self._owning_node(item) or item
        self._fit_rect(target.sceneBoundingRect(), margin=0.10)

    @staticmethod
    def _owning_node(item: QGraphicsItem) -> Optional[QGraphicsItem]:
        """Walk up from *item* to the node that owns it, if any."""
        from weave.node.base import BaseControlNode
        current = item
        while current is not None:
            if isinstance(current, BaseControlNode):
                return current
            current = current.parentItem()
        return None

    def _perform_safe_zoom_and_center(self, target_scale: float, center_point: QPointF):
        original_anchor = self.transformationAnchor()
        self.setTransformationAnchor(QGraphicsView.ViewportAnchor.AnchorViewCenter)
        try:
            if self._current_zoom == 0:
                self._current_zoom = 0.0001
            scale_factor = target_scale / self._current_zoom
            self.scale(scale_factor, scale_factor)
            self._current_zoom = target_scale
            self.centerOn(center_point)
        finally:
            self.setTransformationAnchor(original_anchor)

    def on_style_changed(self, category: StyleCategory, changes: Dict[str, Any]):
        if category != StyleCategory.CANVAS:
            return
        if 'bg_color' in changes:
            parsed_color = self._parse_color(changes['bg_color'])
            if parsed_color:
                self._apply_bg_color(parsed_color)
        zoom_keys = {'zoom_min', 'zoom_max', 'zoom_factor', 'scrollbar_policy'}
        if zoom_keys & changes.keys():
            self.set_config(**self._get_canvas_config())

    def closeEvent(self, event) -> None:
        self._style_manager.unregister(self, StyleCategory.CANVAS)
        self._style_manager.persist_all()
        super().closeEvent(event)

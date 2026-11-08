# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only
"""

import math
from typing import Callable, Optional, TYPE_CHECKING
from PySide6.QtWidgets import (
    QGraphicsItem, QWidget,
    QGraphicsTextItem, QStyleOptionGraphicsItem, QGraphicsObject,
    QGraphicsSceneHoverEvent,
)
from PySide6.QtCore import Qt, QRectF, QPointF, Property, QPropertyAnimation, QEasingCurve
from PySide6.QtGui import (
    QPainter, QColor, QPen, QPainterPath, QFont, QTextCursor,
    QPainterPathStroker, QBrush
)

from weave.node.enums import NodeState, highlight_colors
from weave.node.item_ownership import ParentOwnedItem

# Forward declaration (as in original)
if TYPE_CHECKING:
    from weave.node.core import Node
    from weave.node.components import NodeHeader

# _PARENTING: children attach with setParentItem after a parentless
# constructor -- a constructor parent leaves a QGraphicsObject owned by
# Python.  See weave.node.item_ownership.


# ==============================================================================
# StateSlider - Interactive State Toggle (Visual Component)
# ==============================================================================

class StateSlider(ParentOwnedItem, QGraphicsObject):
    """
    A sliding toggle switch that visually represents NodeState.

    This is a VISUAL-ONLY component. It does NOT handle mouse clicks directly.
    Click handling is done by the canvas state machine (IdleState) which detects
    clicks on the slider's bounding rect and calls the node's cycle_state() method.
    The node then calls header.sync_state_slider() to update this visual.

    States: Normal (Green/Left) -> Passthrough (Orange/Center) -> Disabled (Red/Right)
    """

    def __init__(self, parent: 'NodeHeader'):
        super().__init__()
        self.setParentItem(parent)  # not the ctor: see _PARENTING
        self._node_header = parent
        # Access the node's configuration for slider properties
        self._node = parent._node

        # Internal state
        self._anim_value = 0.0
        self._current_state = NodeState.NORMAL
        self._hovered = False

        # Shared animation instance
        self._animation = QPropertyAnimation(self, b"anim_value", self)
        self._animation.setEasingCurve(QEasingCurve.Type.OutQuad)

        # Initialize config values
        self.update_config()

        self.setAcceptHoverEvents(True)
        self.setAcceptedMouseButtons(Qt.MouseButton.NoButton)

    def update_config(self) -> None:
        """
        Refreshes slider properties from the node's configuration.
        Must be called whenever the config changes to update visuals.
        """
        cfg = self._node._config
        # Guard: only notify scene when actually in one, to prevent
        # BSP tree corruption / heap corruption via null scene pointer.
        if self.scene():
            self.prepareGeometryChange()

        # 1. Geometry properties
        base_h = cfg['state_slider_height']
        self._padding = cfg['state_slider_padding']
        self._height = base_h + (2 * self._padding)
        self._width = base_h * cfg['state_slider_width_ratio']

        # 2. Animation properties
        self._animation_duration = cfg['state_slider_animation_duration']
        self._animation.setDuration(self._animation_duration)

        self.update()

    def boundingRect(self) -> QRectF:
        return QRectF(0, 0, self._width, self._height)

    def get_scene_rect(self) -> QRectF:
        """Returns the bounding rect in scene coordinates for hit testing."""
        return self.mapRectToScene(self.boundingRect())

    # --- Animation Property ---
    def _get_anim_value(self) -> float:
        return self._anim_value

    def _set_anim_value(self, val: float):
        self._anim_value = val
        self.update()

    anim_value = Property(float, _get_anim_value, _set_anim_value)

    # --- State Synchronization (called by NodeHeader/Node) ---
    def sync_to_state(self, state: NodeState, animate: bool = True):
        """
        Synchronizes the slider position to match the given NodeState.
        Called by NodeHeader when the node's state changes via canvas state machine.
        """
        if state == self._current_state:
            return

        self._current_state = state

        end_val = 0.0
        if state == NodeState.PASSTHROUGH:
            end_val = 1.0
        elif state == NodeState.DISABLED:
            end_val = 2.0

        if animate and self._animation_duration > 0:
            self._animation.stop()
            self._animation.setStartValue(self._anim_value)
            self._animation.setEndValue(end_val)
            self._animation.start()
        else:
            self._anim_value = end_val
            self.update()

    # ------------------------------------------------------------------
    # Color Interpolation
    # ------------------------------------------------------------------

    def _interpolate_color(self) -> QColor:
        """
        Interpolates between icon_colors based on anim_value.

        Reads state_visuals through StyleManager.get() which performs
        read-time conversion of list colors → QColor.  Uses STRING keys
        ('NORMAL', 'PASSTHROUGH', 'DISABLED') matching core_theme.BASE_DEFAULTS.
        """

        v = self._anim_value
        cfg = self._node_header._node._config
        visuals = cfg['state_visuals']

        # Resolve the three relevant icon_colors (already QColor from read-time conversion)
        normal_ic    = visuals.get('NORMAL',      {}).get('icon_color', QColor(100, 220, 100))
        passthru_ic  = visuals.get('PASSTHROUGH',  {}).get('icon_color', QColor(255, 180, 50))
        disabled_ic  = visuals.get('DISABLED',     {}).get('icon_color', QColor(220, 60, 60))

        if v <= 1.0:
            ratio = v
            c1, c2 = normal_ic, passthru_ic
        else:
            ratio = v - 1.0
            c1, c2 = passthru_ic, disabled_ic

        r = c1.red()   + (c2.red()   - c1.red())   * ratio
        g = c1.green() + (c2.green() - c1.green()) * ratio
        b = c1.blue()  + (c2.blue()  - c1.blue())  * ratio
        return QColor(int(r), int(g), int(b))

    # --- Hover Feedback (visual only) ---
    def hoverEnterEvent(self, event: QGraphicsSceneHoverEvent):
        self._hovered = True
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.update()
        super().hoverEnterEvent(event)

    def hoverLeaveEvent(self, event: QGraphicsSceneHoverEvent):
        self._hovered = False
        self.setCursor(Qt.CursorShape.ArrowCursor)
        self.update()
        super().hoverLeaveEvent(event)

    # --- Rendering ---
    def paint(self, painter: QPainter, option: QStyleOptionGraphicsItem, widget: Optional[QWidget] = None) -> None:
        painter.setRenderHint(QPainter.RenderHint.Antialiasing)
        cfg = self._node_header._node._config

        h = self._height
        w = self._width
        knob_d = h - (self._padding * 2)

        # 1. Draw Track (Pill-shaped)
        track_rect = QRectF(0, 0, w, h)
        radius = h / 2.0

        # Use header outline color and body background color
        outline_color = self._node_header._outline_color
        body_bg = cfg['body_bg']

        # Apply hover highlight to background and knob only (not the edge)
        is_hover_hl = self._hovered and cfg['state_slider_highlight_on_hover']
        if is_hover_hl:
            shift = cfg['state_slider_highlight_color_shift']
            body_bg = highlight_colors(body_bg, shift / 2)

        painter.setPen(QPen(outline_color, 1.5))
        painter.setBrush(QBrush(body_bg)) # Now uses body background
        painter.drawRoundedRect(track_rect, radius, radius)

        # 2. Calculate Knob Position
        min_x = self._padding
        max_x = w - self._padding - knob_d
        norm_pos = self._anim_value / 2.0
        current_x = min_x + (max_x - min_x) * norm_pos

        knob_rect = QRectF(current_x, self._padding, knob_d, knob_d)

        # 3. Draw Knob (highlight knob color on hover)
        knob_color = self._interpolate_color()
        if is_hover_hl:
            knob_color = highlight_colors(knob_color, shift * 2)
        painter.setBrush(knob_color)
        painter.setPen(Qt.PenStyle.NoPen)
        painter.drawEllipse(knob_rect)


class HeaderIconButton(ParentOwnedItem, QGraphicsObject):
    """A small round button in a node header: geometry, hover and a click.

    Clicks never reach the item (it accepts no mouse buttons); the canvas
    state machine hit-tests ``NodeHeader.button_at`` and calls
    :meth:`click`.  A button with no ``on_click`` is handled by the state
    machine itself (the minimize button, which records undo).
    Subclasses paint.
    """

    def __init__(self, parent: 'NodeHeader', on_click: Optional[Callable[[], None]] = None):
        super().__init__()
        self.setParentItem(parent)  # not the ctor: see _PARENTING
        self._header = parent
        self._node = parent._node
        self.on_click = on_click

        self._hovered = False
        # Geometry setup - will be calculated by parent during layout
        self._rect = QRectF()
        self._btn_radius = 0.0

        self.update_config()
        self.setAcceptHoverEvents(True)
        # CRITICAL: Don't accept mouse buttons - let clicks pass through to canvas state machine
        self.setAcceptedMouseButtons(Qt.MouseButton.NoButton)
        self.setZValue(5)  # Should appear above other elements but below text

    def size(self) -> float:
        """The button's diameter."""
        return float(self._node._config['minimize_btn_size'])

    def update_config(self) -> None:
        """Refresh from the node's configuration."""
        if self.scene():
            self.prepareGeometryChange()
        self._btn_radius = self.size() / 2.0
        if not self._rect.isEmpty():
            center = self._rect.center()
            self._rect = QRectF(center.x() - self._btn_radius, center.y() - self._btn_radius,
                                self._btn_radius * 2, self._btn_radius * 2)
        self.update()

    def boundingRect(self) -> QRectF:
        return self._rect

    def shape(self) -> QPainterPath:
        """Return a circle path for accurate hit-testing."""
        path = QPainterPath()
        center = self._rect.center()
        path.addEllipse(center.x() - self._btn_radius,
                        center.y() - self._btn_radius,
                        self._btn_radius * 2,
                        self._btn_radius * 2)
        return path

    def set_rect(self, rect: QRectF) -> None:
        """Set the button's geometry rectangle."""
        if self._rect != rect:
            if self.scene():
                self.prepareGeometryChange()
            self._rect = rect
            self.update()

    def click(self) -> None:
        if self.on_click is not None:
            self.on_click()

    def hoverEnterEvent(self, event) -> None:
        """Handle mouse enter event for hover feedback."""
        self._hovered = True
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.update()
        super().hoverEnterEvent(event)

    def hoverLeaveEvent(self, event) -> None:
        """Handle mouse leave event to reset hover state."""
        self._hovered = False
        self.setCursor(Qt.CursorShape.ArrowCursor)
        self.update()
        super().hoverLeaveEvent(event)

    def paint(self, painter: QPainter, option, widget=None) -> None:
        pass


class MinimizeButton(HeaderIconButton):
    """
    A visual minimize button for nodes with hover states and different appearances
    based on node's minimized state.

    The button changes appearance when:
    - Hovered (different color)
    - When the node is minimized vs expanded
    - When the node's ports are collapsed: half in the minimized color
    """

    def __init__(self, parent: 'NodeHeader'):
        super().__init__(parent)
        self._is_minimized = False
        self._ports_collapsed = False

    def update_config(self) -> None:
        """
        Refreshes button properties from the node's configuration.
        Must be called whenever config changes to update visuals.
        """
        cfg = self._node._config
        # Colors based on configuration - no fallback needed now that schema provides all defaults
        self._normal_color = cfg['minimize_btn_normal_color']
        self._hover_color = cfg['minimize_btn_hover_color']
        self._minimized_color = cfg['minimize_btn_minimized_color']

        # Additional configuration options
        self._border_width = cfg['minimize_btn_border_width']
        self._border_color = cfg['minimize_btn_border_color']
        super().update_config()

    def sync_to_minimized_state(self, is_minimized: bool,
                                ports_collapsed: bool = False) -> None:
        """
        Syncs button appearance with node's minimized state.

        Args:
            is_minimized: True if node is currently minimized
            ports_collapsed: True if its ports are collapsed into the header
        """
        if (self._is_minimized, self._ports_collapsed) != (is_minimized, ports_collapsed):
            self._is_minimized = is_minimized
            self._ports_collapsed = ports_collapsed
            self.update()

    def paint(self, painter: QPainter, option, widget=None) -> None:
        """
        Paint the minimize button with appropriate appearance based on current state.

        Draws a circle that changes color based on:
        - Hover state (mouse over)
        - Minimized state (node's state)
        """
        if self._rect.isEmpty():
            return

        painter.setRenderHint(QPainter.RenderHint.Antialiasing)

        # Determine button color
        color = self._normal_color

        if self._hovered:
            color = self._hover_color
        elif self._is_minimized:
            color = self._minimized_color

        # Draw the circle with appropriate color and border
        painter.setBrush(color)

        # Handle border drawing
        if self._border_width > 0 and not self._border_color.alpha() == 0:
            painter.setPen(QPen(self._border_color, self._border_width))
        else:
            painter.setPen(Qt.PenStyle.NoPen)

        center = self._rect.center()
        circle = QRectF(center.x() - self._btn_radius, center.y() - self._btn_radius,
                        self._btn_radius * 2, self._btn_radius * 2)
        painter.drawEllipse(circle)

        # Ports collapsed, the body still open: the lower half filled.
        if self._ports_collapsed and not self._is_minimized and not self._hovered:
            painter.save()
            painter.setClipRect(QRectF(circle.left(), center.y(),
                                       circle.width(), self._btn_radius))
            painter.setBrush(self._minimized_color)
            painter.drawEllipse(circle)
            painter.restore()


class DiamondButton(HeaderIconButton):
    """A header button drawn as a diamond: the group's settings.

    A filled square with rounded corners, turned by 45°, as wide and tall
    as the minimize circle.  It is painted like the minimize button, so the
    two read as a pair: its colours and border, the hover colour on hover.
    """

    #: The corner radius, relative to a side.
    CORNER_SCALE = 0.25

    def __init__(self, parent: 'NodeHeader', on_click: Optional[Callable[[], None]] = None,
                 tooltip: str = ""):
        super().__init__(parent, on_click)
        if tooltip:
            self.setToolTip(tooltip)

    def update_config(self) -> None:
        cfg = self._node._config
        self._normal_color = cfg['minimize_btn_normal_color']
        self._hover_color = cfg['minimize_btn_hover_color']
        self._border_width = cfg['minimize_btn_border_width']
        self._border_color = cfg['minimize_btn_border_color']
        super().update_config()

    def paint(self, painter: QPainter, option, widget=None) -> None:
        if self._rect.isEmpty():
            return
        painter.setRenderHint(QPainter.RenderHint.Antialiasing)
        color = self._hover_color if self._hovered else self._normal_color
        # As wide and tall as the minimize circle: a corner's rounding
        # pulls its tip in by r·(√2 − 1), so the side makes up for it.
        side = self._btn_radius / (1 / math.sqrt(2) - self.CORNER_SCALE * (math.sqrt(2) - 1))
        r = side * self.CORNER_SCALE

        painter.save()
        painter.translate(self._rect.center())
        painter.rotate(45)
        if self._border_width > 0 and self._border_color.alpha() != 0:
            painter.setPen(QPen(self._border_color, self._border_width))
        else:
            painter.setPen(Qt.PenStyle.NoPen)
        painter.setBrush(color)
        painter.drawRoundedRect(QRectF(-side / 2, -side / 2, side, side), r, r)
        painter.restore()


class EditableTitle(ParentOwnedItem, QGraphicsTextItem):
    """
    Title item that handles editing and syncing back to the node.
    """
    __slots__ = ('_header',)

    def __init__(self, text: str, parent: 'NodeHeader'):
        super().__init__(text)
        self.setParentItem(parent)  # not the ctor: see _PARENTING
        self._header = parent
        self._apply_font(is_selected=False)
        self._lock_interaction()

    def set_color(self, color: QColor) -> None:
        self.setDefaultTextColor(color)

    def update_selection_style(self, is_selected: bool) -> None:
        self._apply_font(is_selected)

    def _apply_font(self, is_selected: bool) -> None:
        cfg = self._header._node._config
        font = QFont(cfg['font_family'], cfg['font_size'])
        if is_selected:
            font.setWeight(cfg['sel_font_weight'])
            font.setItalic(cfg['sel_font_italic'])
        else:
            font.setWeight(cfg['font_weight'])
            font.setItalic(cfg['font_italic'])
        self.setFont(font)

    def _lock_interaction(self) -> None:
        self.setTextInteractionFlags(Qt.TextInteractionFlag.NoTextInteraction)
        self.setAcceptedMouseButtons(Qt.MouseButton.NoButton)
        cursor = self.textCursor()
        cursor.clearSelection()
        self.setTextCursor(cursor)

    def unlock_interaction(self) -> None:
        # Restore full text before editing
        full_text = ""
        # 1. Try Node Name
        if hasattr(self._header._node, 'name'):
            val = self._header._node.name
            full_text = val() if callable(val) else str(val)

        # 2. Fallback to ToolTip
        if not full_text:
            full_text = self.toolTip()

        # 3. Apply
        if full_text and full_text != self.toPlainText():
            self.setPlainText(full_text)

        self.setTextInteractionFlags(Qt.TextInteractionFlag.TextEditorInteraction)
        self.setAcceptedMouseButtons(Qt.MouseButton.LeftButton)
        self.setFocus(Qt.FocusReason.MouseFocusReason)

        cursor = self.textCursor()
        cursor.select(QTextCursor.SelectionType.Document)
        self.setTextCursor(cursor)

    def focusOutEvent(self, event) -> None:
        """
        Called when user clicks away or hits Enter.
        Saves the text to the Node, pushes to UndoManager, and re-locks.
        """
        self._lock_interaction()

        # 1. Clean the new text (remove newlines from Enter key)
        new_name = self.toPlainText().strip()

        # 2. Capture the old name BEFORE overwriting the tooltip
        old_name = self.toolTip()

        # 3. Update ToolTip IMMEDIATELY
        self.setToolTip(new_name)

        node = self._header._node

        # 4. Push to UndoManager
        if old_name and old_name != new_name:
            try:
                from weave.canvas.undo_manager import UndoManager
                from weave.canvas.undo_commands import NodeTitleCommand, get_node_uid

                um = UndoManager.of(self.scene())
                # Only push if we aren't currently in the middle of a programmatic undo/redo
                if um is not None and not getattr(um, '_restoring', False):
                    uid = get_node_uid(node)
                    if uid:
                        um.push(NodeTitleCommand(uid, old_name, new_name))
            except ImportError:
                pass # Fail silently if undo_commands isn't set up yet

        # 5. Commit to Source of Truth (The Node)
        if hasattr(node, 'set_name') and callable(node.set_name):
            node.set_name(new_name)
        elif hasattr(node, 'name'):
            node.name = new_name

        super().focusOutEvent(event)

        # 6. Trigger Layout Update
        if hasattr(node, 'enforce_min_dimensions'):
            node.enforce_min_dimensions()

        self._header._recalculate_layout()

        # 7. Notify external listeners
        if hasattr(node, 'title_changed'):
            node.title_changed.emit(new_name)

    def keyPressEvent(self, event) -> None:
        if event.key() in (Qt.Key.Key_Return, Qt.Key.Key_Enter):
            self.clearFocus()  # This triggers focusOutEvent
            return
        super().keyPressEvent(event)

class ResizeHandle(ParentOwnedItem, QGraphicsObject):
    """Visual resize handle — hit-test and paint only.

    Input processing (mouse press / move / release) is delegated to the
    canvas state machine (``ResizeHandleHandler`` in DefaultInteractionState).
    This mirrors the pattern used by ``StateSlider`` and ``MinimizeButton``.

    The state machine calls :meth:`set_active` to control the visual
    highlight during a resize drag.
    """

    def __init__(self, node: 'Node'):
        super().__init__()
        self.setParentItem(node)  # not the ctor: see _PARENTING
        self._node = node
        self._hovered = False

        # Set by the canvas state machine during an active resize drag
        # so the handle paints in its "active" / hover style.
        self._active = False

        self._path = QPainterPath()
        self._rect = QRectF()

        self.setAcceptHoverEvents(True)
        # The handle does not process mouse buttons itself — the state
        # machine intercepts presses via scene-level hit testing.
        self.setAcceptedMouseButtons(Qt.MouseButton.NoButton)
        self.setFlag(QGraphicsItem.GraphicsItemFlag.ItemIsSelectable, False)
        self.setZValue(10)

        # Initialize geometry
        self.update_config()

    # ------------------------------------------------------------------
    # State-machine API
    # ------------------------------------------------------------------

    def set_active(self, active: bool) -> None:
        """Called by the state machine to toggle the active-resize visual."""
        if self._active != active:
            self._active = active
            self.update()

    def contains_scene_pos(self, scene_pos: QPointF, pad: Optional[float] = None) -> bool:
        """Return *True* if *scene_pos* falls within the handle's hit shape.

        *pad* widens the band around the grip (scene units); the canvas
        passes a larger one when zoomed out so the grip stays easy to hit.
        """
        local = self.mapFromScene(scene_pos)
        return self._hit_shape(pad).contains(local)

    # ------------------------------------------------------------------
    # Geometry
    # ------------------------------------------------------------------

    def _recalculate_geometry(self) -> None:
        cfg = self._node._config
        shift = cfg['resize_handle_offset'] / math.sqrt(2)
        r = cfg['resize_handle_radius']

        # New property: defines length of straight extensions
        extend = cfg.get('resize_handle_extend', 0.0)

        self._path = QPainterPath()
        vis_rect = QRectF(shift - r, shift - r, 2*r, 2*r)

        # 1. Move to the top of the upward extension (X is right-bound, Y goes up)
        self._path.moveTo(shift + r, shift - extend)

        # 2. The arcTo command implicitly draws a line from the current position
        # (the top of our extension) down to the start angle (0 degrees / 3 o'clock)
        # and then sweeps the quarter circle to -90 degrees (6 o'clock).
        self._path.arcTo(vis_rect, 0, -90)

        # 3. Draw the line extending to the left from the end of the arc
        self._path.lineTo(shift - extend, shift + r)

        margin = cfg['resize_handle_hover_width']
        total_r = r + margin

        # 4. Expand the bounding rect to account for the new extensions
        min_x = min(shift - total_r, shift - extend - margin)
        min_y = min(shift - total_r, shift - extend - margin)
        max_x = shift + total_r
        max_y = shift + total_r

        self._rect = QRectF(min_x, min_y, max_x - min_x, max_y - min_y)

    def update_config(self) -> None:
        """
        Refreshes the handle's geometry from the node's current configuration.
        """
        if self.scene():
            self.prepareGeometryChange()
        self._recalculate_geometry()
        self.update()

    def boundingRect(self) -> QRectF:
        return self._rect

    def shape(self) -> QPainterPath:
        """Return a path based on the arc for more accurate hit-testing."""
        return self._hit_shape()

    def _hit_shape(self, pad: Optional[float] = None) -> QPainterPath:
        """A band of half-width *pad* around the grip, plus the corner
        between the grip and the node's corner, so a press just inside
        the arc resizes instead of falling through to a node drag."""
        cfg = self._node._config
        if pad is None:
            pad = cfg['resize_handle_hover_width']
        stroker = QPainterPathStroker()
        stroker.setWidth(pad * 2)
        stroker.setCapStyle(Qt.PenCapStyle.RoundCap)
        # createStroke works beautifully here because self._path is now continuous!
        path = stroker.createStroke(self._path)
        shift = cfg['resize_handle_offset'] / math.sqrt(2)
        corner = QPainterPath()
        corner.addRect(QRectF(QPointF(shift, shift), QPointF(pad, pad)).normalized())
        return path.united(corner)

    def _tint_source(self, source: str) -> Optional[QColor]:
        """The node's current colour named by *source*, selection
        highlight and custom colours included, or None if unknown."""
        node = self._node
        if source == 'outline' and hasattr(node, 'body'):
            return node.body._outline_color
        if source == 'header' and hasattr(node, 'header'):
            return node.header._bg_color
        if source == 'body' and hasattr(node, 'body'):
            return node.body._bg_color
        return None

    def _grip_color(self, hover: bool) -> QColor:
        """The grip colour, mixed toward the node's own colour when
        ``resize_handle_tint_enabled`` is on."""
        cfg = self._node._config
        base = cfg['resize_handle_hover_color' if hover else 'resize_handle_color']
        if not cfg.get('resize_handle_tint_enabled', False):
            return base
        src = self._tint_source(cfg.get('resize_handle_tint_source', 'outline'))
        if src is None:
            return base
        t = max(0.0, min(1.0, float(cfg.get('resize_handle_tint_strength', 0.25))))
        return QColor(
            round(base.red() + (src.red() - base.red()) * t),
            round(base.green() + (src.green() - base.green()) * t),
            round(base.blue() + (src.blue() - base.blue()) * t),
            base.alpha(),
        )

    def paint(self, painter: QPainter, option: QStyleOptionGraphicsItem, widget: Optional[QWidget] = None) -> None:
        cfg = self._node._config

        hover = self._hovered or self._active
        color = self._grip_color(hover)
        width = cfg['resize_handle_hover_width' if hover else 'resize_handle_width']

        pen = QPen(color, width)
        pen.setCapStyle(Qt.PenCapStyle.RoundCap)
        pen.setJoinStyle(Qt.PenJoinStyle.RoundJoin)

        painter.setPen(pen)
        painter.setBrush(Qt.BrushStyle.NoBrush)
        painter.drawPath(self._path)

    def hoverEnterEvent(self, event: 'QGraphicsSceneHoverEvent') -> None:
        self._hovered = True
        self.setCursor(Qt.CursorShape.SizeFDiagCursor)
        self.update()
        super().hoverEnterEvent(event)

    def hoverLeaveEvent(self, event: 'QGraphicsSceneHoverEvent') -> None:
        self._hovered = False
        self.setCursor(Qt.CursorShape.ArrowCursor)
        self.update()
        super().hoverLeaveEvent(event)

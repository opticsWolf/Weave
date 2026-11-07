# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Refactored NodeBody and NodeHeader - Removed redundant mouse interaction
and context menu handling now managed at the canvas level.

Includes StateSlider: An interactive toggle switch for node state.
"""
import math
from typing import List, Optional, Tuple, TYPE_CHECKING
#from enum import Enum
from PySide6.QtWidgets import (
    QGraphicsItem, QGraphicsProxyWidget, QWidget, QVBoxLayout,
    QStyleOptionGraphicsItem
)
from PySide6.QtCore import Qt, QRectF, QPointF, QSizeF
from PySide6.QtGui import (
    QPainter, QColor, QPen, QPainterPath, QFontMetrics,
    QLinearGradient
)

from weave.node.enums import NodeState, highlight_colors
from weave.node.item_ownership import ParentOwnedItem
from weave.node.subcomponents import (
    StateSlider, HeaderIconButton, MinimizeButton, EditableTitle
    )
from weave.node.icons import get_node_icon_provider, icon_class_of
from weave.widgets.label_collapse import labelled_minimum_size

# Forward declaration (as in original)
if TYPE_CHECKING:
    from weave.node.core import Node

# ==============================================================================
# 1. HELPER FUNCTIONS
# ==============================================================================


def _paint_state_overlay(painter: QPainter, node, shape_path: QPainterPath) -> None:
    """Blend the node's state overlay over a child component's shape.

    The node paints its state tint (ERROR red, PASSTHROUGH purple, DISABLED
    red-orange) under these opaque header/body children, so on its own it only
    colours the exposed port/edge area.  Re-applying it here makes the tint
    cover the whole node.  Drawn over the background fill but before the icon
    and title (a child text item), so content stays readable — which is the
    point of the ERROR state (full opacity, still legible).
    """
    overlay = getattr(node, '_overlay_color', None)
    if isinstance(overlay, QColor) and overlay.alpha() > 0:
        painter.save()
        painter.setPen(Qt.PenStyle.NoPen)
        painter.setBrush(overlay)
        painter.drawPath(shape_path)
        painter.restore()


def shift_color(color: QColor, shift: int) -> QColor:
    """
    Shifts Saturation, Lightness, and Hue by a single value.
    All values cast to int to prevent PySide6 C++ signature mismatch
    with QColor.fromHsl when shift/4 produces a float.

    Args:
        color (QColor): The base color to shift
        shift (int): Amount to shift HSL channels

    Returns:
        QColor: A new color with shifted values
    """
    h, s, l, a = color.getHsl()
    s = int(max(0, min(255, s + shift)))
    l = int(max(0, min(255, l + shift)))
    if h != -1:
        h = int((h + shift / 4) % 360)
    return QColor.fromHsl(h, s, l, a)

def create_angled_gradient(rect: QRectF, angle_deg: float, color_start: QColor, color_end: QColor) -> QLinearGradient:
    """
    Creates a QLinearGradient angled across a rectangle.

    Args:
        rect (QRectF): The bounding rectangle for the gradient
        angle_deg (float): Angle in degrees
        color_start (QColor): Start color of the gradient
        color_end (QColor): End color of the gradient

    Returns:
        QLinearGradient: Configured linear gradient object
    """
    angle_rad = math.radians(angle_deg % 360)
    cx, cy = rect.center().x(), rect.center().y()
    r = math.sqrt(rect.width()**2 + rect.height()**2) / 2
    dx = r * math.cos(angle_rad)
    dy = r * math.sin(angle_rad)

    start_point = QPointF(cx - dx, cy - dy)
    end_point = QPointF(cx + dx, cy + dy)

    gradient = QLinearGradient(start_point, end_point)
    gradient.setColorAt(0.0, color_start)
    gradient.setColorAt(1.0, color_end)
    return gradient

# ==============================================================================
# 2. COMPONENTS
# ==============================================================================

class NodeHeader(ParentOwnedItem, QGraphicsItem):
    """
    Refactored header component with removed context menu handling.

    Includes StateSlider for interactive state toggling and MinimizeButton
    for visual minimize/maximize feedback.

    Removed:
    - contextMenuEvent (now handled at Canvas level)
    - mousePressEvent (selection logic now via standard flags)
    """

    __slots__ = (
        '_node', '_width', '_title', '_bg_color', '_outline_color',
        '_height', '_minimize_btn', '_buttons', '_state_slider',
        '_shape_path', '_outline_path', '_bottom_line_path',
        '_is_selected',
    )

    def __init__(self, parent: 'Node', title_text: str):
        """
        Initialize NodeHeader with a parent node.

        Args:
            parent (Node): The owning node
            title_text (str): Initial title text
        """
        super().__init__(parent)
        self._node = parent
        self._width = parent._config['width']

        self._shape_path = QPainterPath()
        self._outline_path = QPainterPath()
        self._bottom_line_path = QPainterPath()

        self.setAcceptHoverEvents(True)
        self._title = EditableTitle(title_text, self)

        # Use the node's already-configured colors
        self._bg_color = parent._config['header_bg']
        self._outline_color = parent._config['outline_color']

        self._height = parent._config['header_height']

        # Selection state — tracked so paint() can compute icon stroke weight
        self._is_selected = False

        # Create the MinimizeButton - visual component with hover states
        self._minimize_btn = MinimizeButton(self)
        # Header buttons, right to left: the minimize button first, then
        # any a node adds (add_button), each to the left of the last.
        self._buttons: List[HeaderIconButton] = [self._minimize_btn]

        # Create the StateSlider - No longer passing height directly to constructor
        self._state_slider = StateSlider(self)
        self._recalculate_layout()

    def get_height(self) -> float:
        """Get the header's current height."""
        return self._height

    def get_title_width(self) -> float:
        """Get the width of the title text as shown (possibly elided)."""
        return self._title.boundingRect().width()

    # ── Title widths ─────────────────────────────────────────────────
    #
    # The title elides to the room the header leaves it.  The node asks
    # for two widths: the room the full title needs (capped by
    # ``title_max_width``: what a node is born at) and the room its
    # shortest elision needs (the first ``title_min_chars`` characters
    # and an ellipsis: the node's hard minimum).  Both are measured from
    # the full title, never from the elided text on screen -- a minimum
    # taken from the shown text shrinks with every elision, and a drag
    # would wear the title away to nothing.

    def full_title(self) -> str:
        """The node's full title (the source the elision starts from)."""
        full_text = ""
        if hasattr(self._node, 'name'):
            val = self._node.name
            full_text = val() if callable(val) else str(val)
        if not full_text:
            full_text = self._title.toolTip()
        if not full_text:
            full_text = self._title.toPlainText()
        return full_text

    def _title_advance(self, text: str) -> float:
        if not text:
            return 0.0
        fm = QFontMetrics(self._title.font())
        return float(math.ceil(fm.horizontalAdvance(text)) + 1)

    def title_full_width(self) -> float:
        """Width the full title takes, before any cap."""
        return self._title_advance(self.full_title())

    def title_floor_width(self) -> float:
        """Width of the title's shortest elision."""
        full = self.full_title()
        keep = max(1, int(self._node._config.get('title_min_chars', 6)))
        if len(full) <= keep:
            return self._title_advance(full)
        # A little slack: elidedText rounds the room down and measures the
        # ellipsis on its own, and the floor must still show *keep* chars.
        return min(self._title_advance(full),
                   self._title_advance(full[:keep].rstrip() + "\u2026") + 2)

    def chrome_width(self) -> float:
        """The header's width that is not the title's room.

        Padding, the node icon, the state slider and the header
        buttons, with the spacing between them: the header's width less
        this is what the title may use.
        """
        cfg = self._node._config
        left_padding = cfg.get('header_left_padding', 'header_h_padding')
        right_padding = cfg.get('header_right_padding', 'header_h_padding')
        title_slider_spacing = cfg.get('header_title_slider_spacing', 'header_item_spacing')
        slider_minimize_spacing = cfg.get('header_slider_minimize_spacing', 'header_item_spacing')
        return (left_padding + self._icon_reserved()
                + title_slider_spacing / 2
                + self._state_slider.boundingRect().width()
                + slider_minimize_spacing
                + self._buttons_width()
                + right_padding)

    def _buttons_width(self) -> float:
        buttons = getattr(self, '_buttons', [])
        spacing = self._node._config.get('header_button_spacing', 6)
        return (sum(b.size() for b in buttons)
                + spacing * max(0, len(buttons) - 1))

    def add_button(self, button: HeaderIconButton) -> None:
        """Show *button* left of the header's other buttons."""
        self._buttons.append(button)
        self._recalculate_layout()

    def buttons(self) -> List[HeaderIconButton]:
        """The header buttons, right to left."""
        return list(self._buttons)

    def button_at(self, pos: QPointF, pad: float = 0.0) -> Optional[HeaderIconButton]:
        """The button under *pos* (header coordinates), hit areas grown
        by *pad*; the nearest one where padded areas overlap."""
        best, best_d = None, None
        for button in getattr(self, '_buttons', []):
            if not button.isVisible():
                continue
            rect = QRectF(button.pos() + button.boundingRect().topLeft(),
                          button.boundingRect().size())
            if rect.isEmpty() or not rect.adjusted(-pad, -pad, pad, pad).contains(pos):
                continue
            d = (rect.center() - pos).manhattanLength()
            if best_d is None or d < best_d:
                best, best_d = button, d
        return best

    def title_room(self, full: bool) -> float:
        """Header width that shows the title: whole (*full*, capped) or at
        its shortest elision."""
        floor = self.title_floor_width()
        if full:
            cap = self._node._config.get('title_max_width', 300)
            title = max(floor, min(self.title_full_width(), cap))
        else:
            title = floor
        return self.chrome_width() + title

    def _icon_reserved(self) -> float:
        """Horizontal space left of the title for the node icon."""
        cfg = self._node._config
        if cfg.get('header_icon', True) and getattr(icon_class_of(self._node), 'node_icon', None):
            fm = QFontMetrics(self._title.font())
            icon_h = max(10, fm.height())
            icon_spacing = cfg.get('header_item_spacing', 10)
            return float(icon_h + icon_spacing / 3)
        return 0.0

    def set_colors(self, bg: QColor, outline: QColor, text: QColor) -> None:
        """
        Set all header colors at once.

        Args:
            bg (QColor): Background color
            outline (QColor): Outline color
            text (QColor): Text color
        """
        self._bg_color = bg
        self._outline_color = outline
        self._title.set_color(text)
        # Update slider since it uses our outline color
        if hasattr(self, '_state_slider'):
            self._state_slider.update()
        # The buttons: the icon buttons take the title colour
        for button in getattr(self, '_buttons', []):
            button.update()
        self.update()

    def sync_state_slider(self, state: NodeState, animate: bool = True) -> None:
        """
        Synchronizes the StateSlider to reflect the current node state.
        Called by Node when state changes.

        Args:
            state (NodeState): Current node state
            animate (bool): Whether to animate the change
        """
        if hasattr(self, '_state_slider'):
            self._state_slider.sync_to_state(state, animate)

    def get_state_slider_rect(self) -> QRectF:
        """
        Returns the StateSlider's bounding rect in NODE-LOCAL coordinates.
        Used by canvas state machine for hit testing.

        Returns:
            QRectF: Slider rectangle
        """
        if hasattr(self, '_state_slider'):
            # Get slider rect in header coords, then map to node coords
            slider_rect = self._state_slider.boundingRect()
            slider_pos = self._state_slider.pos()
            return QRectF(slider_pos.x(), slider_pos.y(),
                         slider_rect.width(), slider_rect.height())
        return QRectF()

    def sync_minimize_button(self, is_minimized: bool,
                             ports_collapsed: bool = False) -> None:
        """
        Synchronizes the MinimizeButton appearance with the node's minimized state.
        Called by Node when minimize state changes.

        Args:
            is_minimized (bool): Whether node is currently minimized
            ports_collapsed (bool): Whether its ports are collapsed into
                the header's summary ports
        """
        if hasattr(self, '_minimize_btn'):
            self._minimize_btn.sync_to_minimized_state(is_minimized, ports_collapsed)

    def get_minimize_btn_rect(self) -> QRectF:
        """
        Returns the MinimizeButton's bounding rect in NODE-LOCAL coordinates.
        Used by canvas state machine for hit testing.

        Returns:
            QRectF: Button rectangle
        """
        if hasattr(self, '_minimize_btn'):
            btn_rect = self._minimize_btn.boundingRect()
            btn_pos = self._minimize_btn.pos()
            return QRectF(btn_pos.x(), btn_pos.y(),
                         btn_rect.width(), btn_rect.height())
        return QRectF()

    # Removed hoverMoveEvent/hoverLeaveEvent - now handled at canvas level
    # with global mouse move tracking for better performance

    def update_selection_style(self, is_selected: bool):
        """Update title style based on selection state."""
        self._is_selected = is_selected
        self._title.update_selection_style(is_selected)
        self._recalculate_layout()

    def _recalculate_layout(self):
        """
        Recalculates layout using a unidirectional dependency chain:
        Button (Fixed) <- Slider (Dependent) <- Title (Dependent & Elided).

        Strictly prevents text wrapping (multiline) by eliding text
        that exceeds the available horizontal space.
        """
        # prepareGeometryChange() MUST be called BEFORE any attribute that
        # affects boundingRect (_height, _width) is modified. Only call when
        # in a scene to avoid PySide6 null-deref on scene-less items.
        if self.scene():
            self.prepareGeometryChange()

        cfg = self._node._config

        # Update sub-component configs before layout positioning
        if hasattr(self, '_state_slider'):
            self._state_slider.update_config()
        for button in getattr(self, '_buttons', []):
            button.update_config()

        # --- 1. Load Configuration ---
        left_padding = cfg.get('header_left_padding', 'header_h_padding')
        right_padding = cfg.get('header_right_padding', 'header_h_padding')
        title_slider_spacing = cfg.get('header_title_slider_spacing', 'header_item_spacing')
        slider_minimize_spacing = cfg.get('header_slider_minimize_spacing', 'header_item_spacing')

        # --- 2. Calculate Vertical Geometry ---
        font = self._title.font()
        fm = QFontMetrics(font)
        req_height = fm.height() + (cfg['header_v_padding'] * 2)
        self._height = max(cfg['header_height'], req_height)

        # Vertical centering
        slider_bounds = self._state_slider.boundingRect()
        slider_y = (self._height - slider_bounds.height()) / 2

        title_y = (self._height - self._title.boundingRect().height()) / 2

        # --- 2b. Header Icon Reserved Space ---
        # Reserve horizontal space left of the title when an icon is present.
        # Icon height matches the font metrics height for optical alignment.
        _icon_reserved = self._icon_reserved()

        # --- 3. Position the Buttons (Primary Anchor), right to left ---
        btn_spacing = cfg.get('header_button_spacing', 6)
        btn_x = self._width - right_padding
        for i, button in enumerate(getattr(self, '_buttons', [])):
            size = button.size()
            btn_x -= size + (btn_spacing if i else 0)
            button.set_rect(QRectF(0, 0, size, size))
            button.setPos(btn_x, (self._height - size) / 2)

        # --- 4. Position Slider (Button-Anchored) ---
        slider_x = btn_x - slider_minimize_spacing - slider_bounds.width()
        slider_x = max(0.0, slider_x)
        self._state_slider.setPos(slider_x, slider_y)

        # --- 5. Position Title ---
        title_x = left_padding + _icon_reserved
        max_title_width = slider_x - title_slider_spacing/2 - title_x
        max_title_width = max(0.0, max_title_width)

        full_text = self.full_title()

        # round, not int(): float sums land just under a whole width (96.99…),
        # and truncating it elides a title that fits exactly.
        elided_text = fm.elidedText(full_text, Qt.ElideRight, round(max_title_width))
        if full_text and not elided_text:
            # Narrower than an ellipsis (mid-animation, a node below its
            # minimum): say there is a title rather than show none.
            elided_text = "\u2026"
        if self._title.toPlainText() != elided_text:
            self._title.setPlainText(elided_text)
        if self._title.toolTip() != full_text:
            self._title.setToolTip(full_text)
        self._title.setPos(title_x, title_y)

        # --- 6. Finalize ---
        self._build_shape_path()

    def _build_shape_path(self):
        cfg = self._node._config
        r = cfg['radius']
        w = self._width
        h = self._height
        is_minimized = self._node.is_minimized
        border_w = cfg['border_width']

        stroke_inset = border_w / 2.0
        effective_r = min(r, h / 2) if is_minimized else r

        fill_path = QPainterPath()
        fill_path.moveTo(0, h if not is_minimized else h - effective_r)
        fill_path.lineTo(0, effective_r)
        fill_path.arcTo(0, 0, 2*effective_r, 2*effective_r, 180, -90)
        fill_path.lineTo(w - effective_r, 0)
        fill_path.arcTo(w - 2*effective_r, 0, 2*effective_r, 2*effective_r, 90, -90)

        if is_minimized:
            fill_path.lineTo(w, h - effective_r)
            fill_path.arcTo(w - 2*effective_r, h - 2*effective_r, 2*effective_r, 2*effective_r, 0, -90)
            fill_path.lineTo(effective_r, h)
            fill_path.arcTo(0, h - 2*effective_r, 2*effective_r, 2*effective_r, 270, -90)
            fill_path.closeSubpath()
            self._outline_path = fill_path
            self._bottom_line_path = QPainterPath()
        else:
            fill_path.lineTo(w, h)
            fill_path.lineTo(0, h)
            fill_path.closeSubpath()

            bottom_line_active = cfg.get('header_bottom_line_enabled', False)
            outline_path = QPainterPath()
            outline_path.moveTo(0, h)
            outline_path.lineTo(0, effective_r)
            outline_path.arcTo(0, 0, 2*effective_r, 2*effective_r, 180, -90)
            outline_path.lineTo(w - effective_r, 0)
            outline_path.arcTo(w - 2*effective_r, 0, 2*effective_r, 2*effective_r, 90, -90)
            outline_path.lineTo(w, h)

            if not bottom_line_active:
                outline_path.lineTo(0, h)
                outline_path.closeSubpath()
                self._bottom_line_path = QPainterPath()
            else:
                line_path = QPainterPath()
                line_path.moveTo(stroke_inset, h)
                line_path.lineTo(w - stroke_inset, h)
                self._bottom_line_path = line_path

            self._outline_path = outline_path

        self._shape_path = fill_path

    def set_width(self, width: float) -> None:
        """
        Set the header's width and update layout.

        Args:
            width (float): New width
        """
        if self._width != width:
            if self.scene():
                self.prepareGeometryChange()
            self._width = width
            self._recalculate_layout()
            self.update()

    def boundingRect(self) -> QRectF:
        """Get the header's bounding rectangle."""
        return QRectF(0, 0, self._width, self._height)

    def shape(self) -> QPainterPath:
        """Return the shape path for accurate hit-testing with rounded corners."""
        return self._shape_path

    def paint(self, painter: QPainter, option: QStyleOptionGraphicsItem, widget: Optional[QWidget] = None) -> None:
        """
        Paint the header component.

        Args:
            painter (QPainter): The painter
            option (QStyleOptionGraphicsItem): Style options
            widget (QWidget, optional): Widget being painted on
        """
        cfg = self._node._config

        if cfg.get('header_gradient_enabled', False):
            shift = cfg['header_gradient_shift']
            angle = cfg['header_gradient_angle']
            col_start = self._bg_color
            col_end = shift_color(col_start, shift)
            grad = create_angled_gradient(self.boundingRect(), angle, col_start, col_end)
            painter.setBrush(grad)
        else:
            painter.setBrush(self._bg_color)

        painter.setPen(Qt.PenStyle.NoPen)
        painter.drawPath(self._shape_path)

        _paint_state_overlay(painter, self._node, self._shape_path)

        pen = QPen(self._outline_color, cfg['border_width'])
        pen.setJoinStyle(Qt.PenJoinStyle.RoundJoin)
        if cfg.get('header_bottom_line_enabled', False) and not self._node.is_minimized:
             pen.setCapStyle(Qt.PenCapStyle.FlatCap)

        painter.setPen(pen)
        painter.setBrush(Qt.BrushStyle.NoBrush)
        painter.drawPath(self._outline_path)

        if not self._bottom_line_path.isEmpty() and cfg.get('header_bottom_line_enabled', False):
            line_shift = cfg['header_bottom_line_shift']
            line_color = self._bg_color
            line_color = highlight_colors(line_color, line_shift, line_shift)

            line_pen = QPen(line_color, cfg['header_bottom_line_width'])
            line_pen.setCapStyle(Qt.PenCapStyle.FlatCap)
            painter.setPen(line_pen)
            painter.drawPath(self._bottom_line_path)

        # --- Draw header icon ---
        # Rendered only when header_icon=True and the node class defines a
        # node_icon stem.  Tint = current title-text colour (already
        # selection-state and highlight-aware from set_colors).
        # Stroke weight scales with the live title font weight so Normal,
        # Bold, and ExtraBold headers all feel visually consistent.
        if cfg.get('header_icon', True):
            _node_cls = icon_class_of(self._node)
            if getattr(_node_cls, 'node_icon', None):
                _fm       = QFontMetrics(self._title.font())
                _icon_h   = max(10, _fm.height())
                # Scale stroke: Bold(700) → base_width × 1.0; heavier/lighter scales linearly.
                _base_sw  = float(cfg.get('header_icon_default_width', 1.5))
                _fw_int   = self._title.font().weight()   # int: 400=Normal, 700=Bold …
                _stroke_w = _base_sw * (max(100, _fw_int) / 400.0)
                _color    = self._title.defaultTextColor().name()  # "#rrggbb"

                _pixmap = get_node_icon_provider().for_header_pixmap(
                    _node_cls, _color, _icon_h, _stroke_w
                )
                if _pixmap is not None:
                    _ix = float(cfg.get('header_left_padding',
                                        cfg.get('header_h_padding', 10)))
                    # Logical height: the pixmap is oversampled (DPR 2).
                    _iy = (self._height
                           - _pixmap.deviceIndependentSize().height()) / 2.0
                    painter.save()
                    painter.setPen(Qt.PenStyle.NoPen)
                    painter.setBrush(Qt.BrushStyle.NoBrush)
                    # Filtered, so a zoomed-out canvas shrinks the icon
                    # smoothly instead of dropping pixels.
                    painter.setRenderHint(
                        QPainter.RenderHint.SmoothPixmapTransform, True)
                    painter.drawPixmap(QPointF(_ix, _iy), _pixmap)
                    painter.restore()

        # Note: MinimizeButton and StateSlider are QGraphicsObject children and paint themselves


class NodeProxyWidget(ParentOwnedItem, QGraphicsProxyWidget):
    """Proxy that notifies its parent ``NodeWidgetHost`` when Qt adds or
    removes a child item (combo-box popup rendering).

    ``NodeWidgetHost`` uses these callbacks to temporarily raise its own
    z-value so the popup paints above sibling items (ports, resize handle).
    """

    def __init__(self, host: 'NodeWidgetHost'):
        super().__init__(host)
        self._host = host
        self._popup_children: int = 0

        # PERFORMANCE FIX: Removed ItemSendsGeometryChanges
        # It is absolutely not required for ItemChildAddedChange events, and it
        # causes brutal layout-invalidation lag during PyQtGraph pan/zoom cycles.

    def itemChange(self, change, value):
        if change == QGraphicsItem.GraphicsItemChange.ItemChildAddedChange:
            self._popup_children += 1
            if self._popup_children == 1:
                self._host._on_popup_open()

        elif change == QGraphicsItem.GraphicsItemChange.ItemChildRemovedChange:
            self._popup_children = max(0, self._popup_children - 1)
            if self._popup_children == 0:
                self._host._on_popup_close()

        return super().itemChange(change, value)

    def mousePressEvent(self, event):
        """Keep the mouse grab when the embedded widget ignores a press it
        should own.

        View-like widgets (pyqtgraph ``PlotWidget`` etc.) drive panning from
        *move* events and leave the press **ignored**.  Inside a proxy an
        ignored press propagates up to the movable ``Node``, which grabs the
        mouse and drags the node instead of letting the widget pan.  If the
        widget's interaction contract claims this button as native, accept the
        press here so the proxy stays the scene's mouse grabber and Qt forwards
        the following moves into the widget (F2, WIDGET_INTERACTION_PLAN).

        Passive widgets (empty ``native_buttons``) still fall through to node
        dragging exactly as designed.
        """
        super().mousePressEvent(event)
        if event.isAccepted():
            return

        scene = self.scene()
        router = getattr(scene, "interaction_router", None) if scene else None
        root = self.widget()
        if router is None or root is None:
            return

        leaf = root.childAt(event.pos().toPoint()) or root
        policy, _owner = router.registry.resolve_policy_at(leaf, root)
        if policy and event.button() in policy.native_buttons:
            event.accept()


class NodeWidgetHost(ParentOwnedItem, QGraphicsItem):
    """Transparent host for the ``QGraphicsProxyWidget`` that contains the
    node's embedded Qt widgets (``WidgetCore``).

    Lives as a direct child of ``Node`` — a sibling of ``NodeHeader``,
    ``NodeBody``, ports, and the ``ResizeHandle``.  This means its z-value
    can be raised above those siblings when a combo popup opens, which was
    impossible when the proxy lived inside ``NodeBody``'s subtree.

    This item has **no paint output**.  It exists solely to own the proxy
    and participate in the scene's z-ordering.
    """

    __slots__ = (
        '_node', '_proxy', '_widget', '_saved_z', '_rect',
    )

    def __init__(self, parent: 'Node'):
        super().__init__(parent)
        self._node = parent
        self._saved_z: Optional[float] = None
        self._rect = QRectF()

        self._proxy = NodeProxyWidget(self)
        self._widget = QWidget()
        # The proxy root container must NOT have a stylesheet.
        # Stylesheets in Qt override QPalette for the widget and ALL
        # descendants.
        # Transparent background: QWidget defaults to autoFillBackground=
        # False, so the QPainter-drawn node body shows through.
        self._widget.setLayout(QVBoxLayout())
        self._widget.layout().setContentsMargins(0, 0, 0, 0)
        self._proxy.setWidget(self._widget)

        # Focus routing for interactive widgets
        self._proxy.setFlag(
            QGraphicsItem.GraphicsItemFlag.ItemIsFocusable, True,
        )
        self._proxy.setAcceptHoverEvents(True)
        self._proxy.setFocusPolicy(Qt.FocusPolicy.StrongFocus)

    # ── Layout ───────────────────────────────────────────────────────

    def update_layout(
        self, widget_y: float, widget_h: float, body_width: float,
    ) -> None:
        """Reposition and resize the proxy within the body area.

        Coordinates are in body-local space (this item is positioned at
        the same origin as ``NodeBody``).

        Args:
            widget_y:   Y offset inside the body for the widget area.
            widget_h:   Available height for the widget.
            body_width: Full width of the body.
        """
        pad = self._padding()
        new_rect = QRectF(pad, widget_y, max(0, body_width - 2 * pad), max(0, widget_h))
        target = QSizeF(new_rect.width(), new_rect.height())

        # CRITICAL PERFORMANCE FIX:
        # Prevents an infinite layout-invalidation loop. PyQtGraph axes continuously
        # push QEvent.LayoutRequests during mouse drag. If we unconditionally call
        # prepareGeometryChange() here, we destroy the Qt rendering pipeline.
        #
        # The proxy-size term keeps the guard honest across a two-phase
        # shrink: QGraphicsProxyWidget clamps resize() to its *cached*
        # minimum-size hint, which only refreshes one event-loop tick after
        # child widgets are hidden (e.g. bind_visibility). The synchronous
        # resize below is therefore clamped to the old (larger) height and
        # _rect is stored at the new (smaller) target. Without the size
        # term, the deferred update_geometry that follows would early-return
        # on the matching _rect and the proxy would stay latched at the old
        # height — the embedded widget then overflows the node body. Once
        # the hint settles, the follow-up call finds proxy.size() != target
        # and completes the shrink.
        if self._rect == new_rect and self._sizes_match(self._proxy.size(), target):
            return

        if self.scene():
            self.prepareGeometryChange()

        self._rect = new_rect
        self._proxy.setPos(pad, widget_y)
        self._proxy.resize(target)

    def _padding(self) -> float:
        """The theme's gap between the body's sides and the widgets."""
        return float(self._node._config.get('body_padding', 10))

    @staticmethod
    def _sizes_match(a: QSizeF, b: QSizeF) -> bool:
        return abs(a.width() - b.width()) < 0.5 and abs(a.height() - b.height()) < 0.5

    def get_content_min_size(self, labelled: bool = False) -> Tuple[float, float]:
        """Minimum size required by the content widget (with padding).

        *labelled* measures it with every collapsing button label kept
        (:func:`~weave.widgets.label_collapse.labelled_minimum_size`):
        the width a node is born at, rather than the one it can be
        squeezed to.
        """
        hint = (labelled_minimum_size(self._widget) if labelled
                else self._widget.minimumSizeHint())
        return hint.width() + 2 * self._padding(), hint.height()

    def set_content(self, widget: QWidget) -> None:
        """Replace the content widget inside the proxy root."""
        layout = self._widget.layout()
        while layout.count():
            item = layout.takeAt(0)
            if item.widget():
                item.widget().deleteLater()
        layout.addWidget(widget)

    # ── Popup z-raise ────────────────────────────────────────────────

    def _on_popup_open(self) -> None:
        if self._saved_z is None:
            self._saved_z = self.zValue()
            self.setZValue(10_000)

    def _on_popup_close(self) -> None:
        if self._saved_z is not None:
            self.setZValue(self._saved_z)
            self._saved_z = None
        # Force Qt to re-query boundingRect so the stale popup area
        # no longer intercepts hit-testing.
        self.prepareGeometryChange()

    # ── QGraphicsItem boilerplate ────────────────────────────────────

    def boundingRect(self) -> QRectF:
        return self._rect

    def shape(self) -> QPainterPath:
        """Constrain hit-testing to the actual widget area."""
        path = QPainterPath()
        path.addRect(self._rect)
        return path

    def paint(self, painter, option, widget=None):
        pass  # Transparent — no visual output


class NodeBody(ParentOwnedItem, QGraphicsItem):
    """
    Body component responsible for painting the node body background,
    outline, gradient, and port area indicators.

    Widget hosting has been extracted into ``NodeWidgetHost``.
    """

    __slots__ = (
        '_node', '_width', '_height', '_bg_color', '_outline_color',
        '_shape_path', '_outline_path',
        '_input_area_rect', '_output_area_rect'
    )

    def __init__(self, parent: 'Node'):
        """
        Initialize NodeBody with a parent node.

        Args:
            parent (Node): The owning node
        """
        super().__init__(parent)
        self._node = parent
        self._width = parent._config['width']
        self._height = 100
        self._bg_color = parent._config['body_bg']
        self._outline_color = parent._config['outline_color']

        self._shape_path = QPainterPath()
        self._outline_path = QPainterPath()
        self._input_area_rect = QRectF()
        self._output_area_rect = QRectF()

        self._recalculate_path()

    def update_layout(self, width: float, height: float,
                     input_rect: QRectF, output_rect: QRectF):
        """
        Updates the geometry of the body (paint area only).

        Args:
            width (float): New width
            height (float): New height
            input_rect (QRectF): Input area rectangle
            output_rect (QRectF): Output area rectangle
        """
        # CRITICAL PERFORMANCE FIX: Prevent unconditional scene invalidation
        if (self._width == width and self._height == height and
            self._input_area_rect == input_rect and self._output_area_rect == output_rect):
            return

        if self.scene():
            self.prepareGeometryChange()

        self._width = width
        self._height = height
        self._input_area_rect = input_rect
        self._output_area_rect = output_rect

        self._recalculate_path()
        self.update()

    def set_size(self, width: float, height: float) -> None:
        """
        Compatibility wrapper for update_layout.

        Args:
            width (float): New width
            height (float): New height
        """
        self.update_layout(width, height, QRectF(), QRectF())

    def set_colors(self, bg: QColor, outline: QColor) -> None:
        """
        Set body colors.

        Args:
            bg (QColor): Background color
            outline (QColor): Outline color
        """
        self._bg_color = bg
        self._outline_color = outline
        self.update()

    def _recalculate_path(self):
        cfg = self._node._config
        r = cfg['radius']
        w = self._width
        h = self._height

        fill_path = QPainterPath()
        fill_path.moveTo(0, 0)
        fill_path.lineTo(w, 0)
        fill_path.lineTo(w, h - r)
        fill_path.arcTo(w - 2*r, h - 2*r, 2*r, 2*r, 0, -90)
        fill_path.lineTo(r, h)
        fill_path.arcTo(0, h - 2*r, 2*r, 2*r, 270, -90)
        fill_path.lineTo(0, 0)
        fill_path.closeSubpath()
        self._shape_path = fill_path

        outline_path = QPainterPath()
        outline_path.moveTo(0, 0)
        outline_path.lineTo(0, h - r)
        outline_path.arcTo(0, h - 2*r, 2*r, 2*r, 180, 90)
        outline_path.lineTo(w - r, h)
        outline_path.arcTo(w - 2*r, h - 2*r, 2*r, 2*r, 270, 90)
        outline_path.lineTo(w, 0)
        self._outline_path = outline_path

    def boundingRect(self) -> QRectF:
        """Get the body's bounding rectangle."""
        return QRectF(0, 0, self._width, self._height)

    def shape(self) -> QPainterPath:
        """Return the shape path for accurate hit-testing with rounded corners."""
        return self._shape_path

    def paint(self, painter: QPainter, option: QStyleOptionGraphicsItem, widget: Optional[QWidget] = None) -> None:
        """
        Paint the body component.
        """
        cfg = self._node._config

        if cfg['body_gradient_enabled']:
            shift = cfg['body_gradient_shift']
            angle = cfg['body_gradient_angle']
            col_start = self._bg_color
            col_end = shift_color(col_start, shift)
            grad = create_angled_gradient(self.boundingRect(), angle, col_start, col_end)
            painter.setBrush(grad)
        else:
            painter.setBrush(self._bg_color)

        painter.setPen(Qt.PenStyle.NoPen)
        painter.drawPath(self._shape_path)

        _paint_state_overlay(painter, self._node, self._shape_path)

        # Draw Port Areas if enabled
        if cfg.get('enable_port_area', False):
            area_bg = cfg.get('port_area_bg')
            if area_bg is not None:
                painter.setBrush(area_bg)
                if not self._input_area_rect.isEmpty():
                    painter.drawRect(self._input_area_rect)
                if not self._output_area_rect.isEmpty():
                    painter.drawRect(self._output_area_rect)

        pen = QPen(self._outline_color, cfg['border_width'])
        pen.setCapStyle(Qt.PenCapStyle.FlatCap)
        painter.setPen(pen)
        painter.setBrush(Qt.BrushStyle.NoBrush)
        painter.drawPath(self._outline_path)


class InnerOutline(ParentOwnedItem, QGraphicsItem):
    """The inner stroke of a node's double outline (a node group).

    A line inside the node's body, ``group_outline_gap`` clear of the
    outline: down one side, round the bottom corners and up the other,
    its ends straight against the header, which closes the frame.
    ``group_outline_width`` wide, in the body outline's colour -- so
    selection recolours it with the outline -- with its alpha scaled by
    ``group_outline_opacity``.
    The header stays plain, and a minimized node, which has no body,
    shows none.  It paints above the body and takes no mouse input: its
    shape is empty.  ``Node.set_outline_style("double")`` makes one; the
    node's ``_recalculate_paths`` keeps it on the body.
    """

    def __init__(self, node: 'Node'):
        super().__init__(node)
        self._node = node
        self._path = QPainterPath()
        self._rect = QRectF()
        self.setAcceptedMouseButtons(Qt.MouseButton.NoButton)
        self.setAcceptHoverEvents(False)
        self.setFlag(QGraphicsItem.GraphicsItemFlag.ItemIsSelectable, False)

    def inset(self) -> float:
        """Distance from the frame's edge to the inner stroke's centre."""
        cfg = self._node._config
        return (cfg['border_width'] / 2.0 + cfg['group_outline_gap']
                + cfg['group_outline_width'] / 2.0)

    def set_frame(self, width: float, height: float, radius: float, top: float = 0.0) -> None:
        """Follow the node's frame: *width* x *height*, corner *radius*,
        with the body starting at *top* (the header's height)."""
        inset = self.inset()
        # Open at the top: the sides run straight up and end at the
        # header's edge, which closes the frame.
        rect = QRectF(0, top, width, height - top).adjusted(inset, 0, -inset, -inset)
        path = QPainterPath()
        if rect.width() > 0 and rect.height() > 0:
            extra = float(self._node._config.get('group_outline_radius_extra', 0.0))
            r = max(0.0, min(max(0.0, radius - inset) + extra,
                             rect.height(), rect.width() / 2))
            left, right, bottom = rect.left(), rect.right(), rect.bottom()
            path.moveTo(left, rect.top())
            path.lineTo(left, bottom - r)
            path.arcTo(QRectF(left, bottom - 2 * r, 2 * r, 2 * r), 180, 90)
            path.lineTo(right - r, bottom)
            path.arcTo(QRectF(right - 2 * r, bottom - 2 * r, 2 * r, 2 * r), 270, 90)
            path.lineTo(right, rect.top())
        pad = self._node._config['group_outline_width']
        bounds = rect.adjusted(-pad, -pad, pad, pad) if not path.isEmpty() else QRectF()
        if bounds != self._rect and self.scene():
            self.prepareGeometryChange()
        self._rect = bounds
        self._path = path
        self.update()

    def color(self) -> QColor:
        return self._node.body._outline_color

    def pen_color(self) -> QColor:
        """:meth:`color` with its alpha scaled by ``group_outline_opacity``."""
        color = QColor(self.color())
        opacity = self._node._config.get('group_outline_opacity', 1.0)
        color.setAlphaF(color.alphaF() * max(0.0, min(1.0, float(opacity))))
        return color

    def boundingRect(self) -> QRectF:
        return self._rect

    def shape(self) -> QPainterPath:
        return QPainterPath()   # never hit: clicks go to what lies beneath

    def paint(self, painter: QPainter, option: QStyleOptionGraphicsItem, widget: Optional[QWidget] = None) -> None:
        if self._path.isEmpty():
            return
        painter.setRenderHint(QPainter.RenderHint.Antialiasing)
        pen = QPen(self.pen_color(), self._node._config['group_outline_width'])
        pen.setJoinStyle(Qt.PenJoinStyle.RoundJoin)
        pen.setCapStyle(Qt.PenCapStyle.FlatCap)   # the ends meet the header square
        painter.setPen(pen)
        painter.setBrush(Qt.BrushStyle.NoBrush)
        painter.drawPath(self._path)

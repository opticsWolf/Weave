# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The group node's body (``docs/NODE_GROUPS_PLAN.md`` §4.3): a splitter
tree of :class:`MemberPane`s, one per member.

A pane holds a caption and the member's own content widgets -- its live
``WidgetCore``, *moved* out of the member's proxy root, not cloned.  So
every binding, interaction policy, popup and plot view keeps working.
:meth:`MemberPane.adopt` takes the widgets in; :meth:`MemberPane.release`
gives them back for the member's own body.
"""

from __future__ import annotations

from typing import Dict, List, Mapping, Optional

from PySide6.QtCore import QPointF, QRectF, QSize, Qt
from PySide6.QtGui import QColor, QFont, QFontMetrics, QPainter, QPixmap
from PySide6.QtWidgets import QHBoxLayout, QLabel, QSizePolicy, QVBoxLayout, QWidget

from weave.group.model import SplitNode
from weave.group.splitter import WeaveGroupSplitter, build_splitters
from weave.logger import get_logger
from weave.node.icons import get_node_icon_provider
from weave.widgets.layout_items import release_item

log = get_logger("GroupBody")

__all__ = ["CaptionIcon", "MemberCaption", "MemberPane", "GroupBody"]


class CaptionIcon(QWidget):
    """A member's icon in its pane caption, drawn the way the node header
    draws its own (``NodeHeader.paint``): the icon provider's
    ``for_header_pixmap``, tinted with the caption's text colour, painted
    with smooth filtering.

    The colour is read when painting, once the caption's stylesheet has
    reached its palette.
    """

    def __init__(self, color_of: QWidget, parent: Optional[QWidget] = None) -> None:
        super().__init__(parent)
        self._color_of = color_of
        self._node_cls: Optional[type] = None
        self._size = 0
        self._stroke = 0.0
        self.setVisible(False)

    def set_icon(self, node_cls: Optional[type], size: int, stroke: float) -> None:
        """Show *node_cls*'s icon at *size* logical px with *stroke*, or
        none (``None``, or a class without an icon)."""
        self._node_cls, self._size, self._stroke = node_cls, int(size), stroke
        shown = node_cls is not None and self.pixmap() is not None
        if not shown:
            self._node_cls, self._size = None, 0
        self.setFixedSize(self._size, self._size)
        self.setVisible(shown)
        self.update()

    def has_icon(self) -> bool:
        return self._node_cls is not None

    def sizeHint(self) -> QSize:
        return QSize(self._size, self._size)

    def pixmap(self) -> Optional[QPixmap]:
        """The provider's header pixmap, in the caption's text colour."""
        if self._node_cls is None:
            return None
        widget = self._color_of
        color = widget.palette().color(widget.foregroundRole()).name()
        try:
            return get_node_icon_provider().for_header_pixmap(
                self._node_cls, color, self._size, self._stroke)
        except Exception as e:  # an icon is decoration: never fail a paint
            log.debug(f"caption icon skipped: {e}")
            return None

    def paintEvent(self, event) -> None:
        pixmap = self.pixmap()
        if pixmap is None or pixmap.isNull():
            return
        painter = QPainter(self)
        # As the header: filtered, so a zoomed canvas scales it smoothly.
        painter.setRenderHint(QPainter.RenderHint.SmoothPixmapTransform, True)
        painter.drawPixmap(QPointF(0, 0), pixmap)
        painter.end()


class MemberCaption(QWidget):
    """A pane's caption: the member's icon and title, on a tint that
    shows the member's state (none while it is NORMAL)."""

    def __init__(self, title: str, parent: Optional[QWidget] = None) -> None:
        super().__init__(parent)
        self._tint: Optional[QColor] = None
        row = QHBoxLayout(self)
        row.setContentsMargins(4, 1, 4, 1)
        row.setSpacing(4)
        self.title = QLabel(title)
        self.title.setObjectName("groupMemberCaption")
        self.icon = CaptionIcon(self.title)
        row.addWidget(self.icon, 0, Qt.AlignmentFlag.AlignVCenter)
        row.addWidget(self.title, 1)

    def text(self) -> str:
        return self.title.text()

    def set_title_font(self, font: QFont) -> None:
        """The title's font (a node header's); call before
        :meth:`show_icon_of`, whose metrics follow it."""
        self.title.setFont(font)

    def set_icon(self, node_cls: Optional[type], size: int, stroke: float) -> None:
        """The member's icon: *node_cls*'s, as its header draws it."""
        self.icon.set_icon(node_cls, size, stroke)

    def show_icon_of(self, node_cls: Optional[type], base_stroke: float) -> None:
        """*node_cls*'s icon with the header's metrics: the title font's
        height, and *base_stroke* (``header_icon_default_width``) scaled
        by its weight."""
        font = self.title.font()
        size = max(10, QFontMetrics(font).height())
        weight = font.weight()
        stroke = base_stroke * (max(100, int(getattr(weight, "value", weight))) / 400.0)
        self.set_icon(node_cls, size, stroke)

    def tint(self) -> Optional[QColor]:
        return QColor(self._tint) if self._tint is not None else None

    def set_tint(self, color: Optional[QColor]) -> None:
        """Fill the caption with *color* (translucent), or nothing."""
        if color is not None and color.alpha() == 0:
            color = None
        if color != self._tint:
            self._tint = QColor(color) if color is not None else None
            self.update()

    def paintEvent(self, event) -> None:
        if self._tint is not None:
            painter = QPainter(self)
            painter.setRenderHint(QPainter.RenderHint.Antialiasing)
            painter.setPen(Qt.PenStyle.NoPen)
            painter.setBrush(self._tint)
            painter.drawRoundedRect(QRectF(self.rect()), 3, 3)
            painter.end()
        super().paintEvent(event)


class MemberPane(QWidget):
    """One member's pane: a caption above the member's content."""

    def __init__(self, member: str, title: str,
                 parent: Optional[QWidget] = None) -> None:
        super().__init__(parent)
        self.member = member
        self._content: List[QWidget] = []
        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(2)
        self.caption = MemberCaption(title)
        layout.addWidget(self.caption)

    def set_title(self, title: str) -> None:
        self.caption.title.setText(title)

    def set_caption_visible(self, visible: bool) -> None:
        self.caption.setVisible(visible)

    def content(self) -> List[QWidget]:
        """The member widgets the pane holds now."""
        return list(self._content)

    def adopt(self, widgets: List[QWidget]) -> None:
        """Take *widgets* (in order) into the pane, below the caption.

        They sit at the top of the pane: a widget that wants to grow
        vertically (an expanding size policy) takes the spare height,
        otherwise a stretch under the last one does.
        """
        layout = self.layout()
        self._drop_stretch()
        for widget in widgets:
            layout.addWidget(widget, 1 if _expands_vertically(widget) else 0)
            widget.show()
            self._content.append(widget)
        if not any(_expands_vertically(w) for w in self._content):
            layout.addStretch(1)

    def release(self) -> List[QWidget]:
        """Give back the member widgets, out of the pane's layout.

        They stay parented to the pane until the caller re-homes them.
        """
        layout = self.layout()
        widgets, self._content = self._content, []
        for widget in widgets:
            layout.removeWidget(widget)
        self._drop_stretch()
        return widgets

    def _drop_stretch(self) -> None:
        layout = self.layout()
        for i in reversed(range(layout.count())):
            item = layout.itemAt(i)
            is_spacer = item.spacerItem() is not None
            release_item(item)
            if is_spacer:
                layout.takeAt(i)   # Python owns the taken spacer and frees it


def _expands_vertically(widget: QWidget) -> bool:
    """Whether a layout would give *widget* spare height: its own policy
    expands, or it may grow and its layout holds something that expands
    (a table in a widget core's form, say).  Qt's own rule
    (``QWidgetItem::expandingDirections``)."""
    policy = widget.sizePolicy()
    vertical = policy.verticalPolicy().value
    if vertical & QSizePolicy.PolicyFlag.ExpandFlag.value:
        return True
    layout = widget.layout()
    return bool(layout is not None
                and vertical & QSizePolicy.PolicyFlag.GrowFlag.value
                and layout.expandingDirections() & Qt.Orientation.Vertical)


class GroupBody(QWidget):
    """The splitter tree of member panes."""

    def __init__(self, layout_tree: SplitNode, titles: Mapping[str, str], *,
                 captions: bool = True, parent: Optional[QWidget] = None) -> None:
        super().__init__(parent)
        self.panes: Dict[str, MemberPane] = {
            member: MemberPane(member, titles.get(member, member))
            for member in layout_tree.members()
        }
        self._root = build_splitters(layout_tree, self.panes)
        outer = QVBoxLayout(self)
        outer.setContentsMargins(0, 0, 0, 0)
        outer.addWidget(self._root)
        self.set_captions(captions)

    @property
    def root(self) -> QWidget:
        """The top splitter (or the single pane)."""
        return self._root

    def pane(self, member: str) -> MemberPane:
        return self.panes[member]

    def set_captions(self, visible: bool) -> None:
        for pane in self.panes.values():
            pane.set_caption_visible(visible)

    def to_tree(self) -> SplitNode:
        """The live layout, sizes as the user left them."""
        if isinstance(self._root, WeaveGroupSplitter):
            return self._root.to_tree()
        return SplitNode.leaf(next(iter(self.panes)))

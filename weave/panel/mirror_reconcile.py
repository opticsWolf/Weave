# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: AGPL-3.0-only

Keep a panel's mirrors in the *source's* order — incrementally.

A node's ``WidgetCore`` is a tree: a root layout whose rows hold bound
widgets, captions, headings, separators, nested layouts and containers
(splitters, group boxes, plain framed widgets), which hold more of the
same.  A panel shows a mirror of that tree.  Building it once is easy;
the hard part is a node that changes after the panel opened — a dynamic
port count, a data-driven slicer, a declarative node's reshape — where
mirrors used to be appended at the end and decorations never added.

:class:`MirrorReconciler` makes the panel match the source in one
synchronous pass:

* **Keyed reuse.**  A bound widget's mirror is keyed by its port name;
  every other mirrored widget (caption, heading, separator, container,
  splitter, nested layout) by the source object it stands for.  Anything
  that still exists is *moved*, never rebuilt, so its value, focus,
  selection, scroll position and signal wiring survive.
* **Order from the source.**  A layout is rearranged only when the
  sequence of its children differs from the source's — by taking items
  out (``takeRow`` / ``takeAt``, which leave widgets alive) and adding
  them back in order.  An unchanged layout is not touched at all.
* **No flicker.**  The pass runs with the panel's updates suspended and
  without returning to the event loop, so no intermediate state is ever
  painted; reused widgets are never destroyed and re-created, and a new
  widget is never shown before it has a parent (that would flash a
  top-level window).
* **Nothing lost.**  A binding the walk cannot place — it sits in a
  container the engine does not mirror, such as a tab widget or a scroll
  area — is appended at the end of the panel, as the old flat fallback
  did, and the container is reported once.

The panel (``MirrorManagerMixin``) runs a pass for a full build and
schedules one, coalesced per event-loop turn, on ``widget_registered``,
``widget_unregistered`` and ``WidgetCore.structure_changed``.
"""
from __future__ import annotations

import logging
from typing import TYPE_CHECKING, Any, Dict, List, Optional, Set, Tuple

import shiboken6
from PySide6.QtWidgets import (QBoxLayout, QFormLayout, QFrame, QGridLayout,
                               QGroupBox, QHBoxLayout, QLabel, QLayout, QLayoutItem,
                               QSpacerItem, QSplitter, QVBoxLayout, QWidget)

from weave.widgets.layout_items import item_widget, release_item

if TYPE_CHECKING:
    from weave.widgetcore.port_models import WidgetBinding

log = logging.getLogger("NodePanel")

__all__ = ["MirrorReconciler"]

_LINES = (QFrame.Shape.HLine, QFrame.Shape.VLine)


def _valid(obj: Any) -> bool:
    try:
        return obj is not None and shiboken6.isValid(obj)
    except Exception:
        return False


def _spacer_shape(spacer: QSpacerItem) -> Tuple[Any, Any]:
    """A layout spacer's size hint and policy, its wrapper released
    (``weave.widgets.layout_items``): the layout still owns the spacer."""
    shape = (spacer.sizeHint(), spacer.sizePolicy())
    release_item(spacer)
    return shape


def _explicitly_visible(widget: QWidget) -> bool:
    """Visible *by its own choice* — not hidden because its node or panel is."""
    return not widget.isHidden()


def _set_visible(widget: QWidget, visible: bool) -> None:
    """Hide, or un-hide — but never show a parentless widget (a window flash).

    A widget added to a layout is shown by Qt unless it was explicitly
    hidden, so a new mirror only ever needs the hide.
    """
    if not visible:
        if not widget.isHidden():
            widget.hide()
    elif widget.isHidden() and widget.parentWidget() is not None:
        widget.show()


class MirrorReconciler:
    """One reconcile pass over a panel (a ``MirrorManagerMixin`` host)."""

    def __init__(self, panel: Any) -> None:
        self.panel = panel
        core_of = getattr(panel, "_mirrored_core", None)
        wc = core_of(panel._node) if core_of is not None \
            else getattr(panel._node, "_widget_core", None)
        self.wc = wc
        self.bindings: Dict[str, "WidgetBinding"] = wc.bindings() if wc is not None else {}
        self.port_of: Dict[int, str] = {id(b.widget): pn for pn, b in self.bindings.items()}
        self.placed: Set[str] = set()
        # Source-object id -> (source, mirror) for everything not keyed by port.
        self.extras: Dict[int, Tuple[Any, Any]] = panel._mirror_extras
        # Source-object id -> source, for unmirrorable widgets already reported.
        self.dropped: Dict[int, Any] = panel._mirror_dropped
        self.seen: Set[int] = set()
        # Widgets taken out of a layout this pass, and every widget placed.
        # A taken widget may be placed again by a *later* layout (one that
        # moved between levels), so leftovers are settled at the end.
        self.taken: List[QWidget] = []
        self.used: Set[int] = set()

    # ── entry point ─────────────────────────────────────────────────

    def run(self) -> None:
        panel, wc = self.panel, self.wc
        if wc is None or not _valid(wc) or wc.layout() is None:
            return
        src_root = wc.layout()
        dst_root = self._root_layout_for(src_root)
        self._sync_layout(src_root, dst_root, root=True)
        self._release_leftovers()
        self._drop_unseen()
        self._drop_dead_bound_mirrors()
        for key in [k for k, src in self.dropped.items() if not _valid(src)]:
            del self.dropped[key]
        if (panel._mirrors or self.extras) and hasattr(panel, "_placeholder") \
                and panel._placeholder.parent() is panel._body:
            panel._park_placeholder()

    # ── layouts ─────────────────────────────────────────────────────

    def _root_layout_for(self, src_root: QLayout) -> QLayout:
        """The body's mirror layout, of the source root's kind (made if needed)."""
        body = self.panel._body
        dst = body.layout()
        if dst is not None and dst.property("weave_mirror_root") \
                and self._layout_kind(dst) == self._layout_kind(src_root):
            return dst
        if hasattr(self.panel, "_placeholder") and self.panel._placeholder.parent() is body:
            self.panel._park_placeholder()
        if dst is not None:
            dummy = QWidget()
            dummy.setLayout(dst)
            dummy.deleteLater()
        dst = self._new_layout_like(src_root, body)
        dst.setContentsMargins(8, 8, 8, 8)
        dst.setSpacing(6)
        dst.setProperty("weave_mirror_root", True)
        return dst

    @staticmethod
    def _layout_kind(layout: QLayout) -> str:
        if isinstance(layout, QFormLayout):
            return "form"
        if isinstance(layout, QGridLayout):
            return "grid"
        if isinstance(layout, QBoxLayout):
            return f"box{layout.direction().value}"
        return "box-other"

    @staticmethod
    def _new_layout_like(src: QLayout, parent: Optional[QWidget]) -> QLayout:
        if isinstance(src, QFormLayout):
            return QFormLayout(parent)
        if isinstance(src, QGridLayout):
            return QGridLayout(parent)
        if isinstance(src, QHBoxLayout):
            return QHBoxLayout(parent)
        if isinstance(src, QVBoxLayout):
            return QVBoxLayout(parent)
        if isinstance(src, QBoxLayout):
            return QBoxLayout(src.direction(), parent)
        return QVBoxLayout(parent)

    def _sync_layout(self, src: QLayout, dst: QLayout, root: bool = False) -> None:
        if isinstance(src, QFormLayout) and isinstance(dst, QFormLayout):
            self._sync_form(src, dst, root)
        elif isinstance(src, QGridLayout) and isinstance(dst, QGridLayout):
            self._sync_grid(src, dst, root)
        else:
            self._sync_box(src, dst, root)

    def _release_leftovers(self) -> None:
        """Hide widgets taken out of a layout and placed nowhere this pass.

        Keyed mirrors among them are dropped later (``_drop_unseen``,
        ``_drop_dead_bound_mirrors``); a caption no row uses any more is
        dropped here.
        """
        labels = self.panel._mirror_labels
        by_label = {id(label): port for port, label in labels.items()}
        for w in self.taken:
            if id(w) in self.used or not _valid(w):
                continue
            w.hide()
            port = by_label.get(id(w))
            if port is not None and labels.get(port) is w:
                del labels[port]
                w.setParent(None)
                w.deleteLater()

    @staticmethod
    def _detach(widget: Optional[QWidget], dst: QLayout) -> None:
        """Take *widget* out of another layout before *dst* adopts it.

        Qt would move it anyway, but with an "already in a layout" warning.
        """
        if widget is None:
            return
        owner = widget.parentWidget()
        other = owner.layout() if owner is not None else None
        if other is not None and other is not dst and other.indexOf(widget) >= 0:
            other.removeWidget(widget)

    # ── form ────────────────────────────────────────────────────────

    def _sync_form(self, src: QFormLayout, dst: QFormLayout, root: bool) -> None:
        desired: List[Tuple[Optional[QWidget], QWidget]] = []      # (caption, field)
        for row in range(src.rowCount()):
            span = src.itemAt(row, QFormLayout.ItemRole.SpanningRole)
            if span is not None:
                w = self._mirror_item(span)
                release_item(span)
                if w is not None:
                    desired.append((None, w))
                continue
            field = src.itemAt(row, QFormLayout.ItemRole.FieldRole)
            label = src.itemAt(row, QFormLayout.ItemRole.LabelRole)
            try:
                w = self._mirror_item(field)
                if w is not None:
                    desired.append((self._mirror_caption(label, field), w))
            finally:
                release_item(field)
                release_item(label)
        if root:
            desired += [(self._caption_for_port(pn), w) for pn, w in self._orphans()]

        self.used.update(id(w) for pair in desired for w in pair if w is not None)
        current = self._form_rows(dst)
        if [(id(c) if c else 0, id(f)) for c, f in current] == \
                [(id(c) if c else 0, id(f)) for c, f in desired]:
            return
        self.taken += [w for pair in current for w in pair if w is not None]
        while dst.rowCount():
            dst.takeRow(0)
        for caption, widget in desired:
            self._detach(caption, dst)
            self._detach(widget, dst)
            if caption is None:
                dst.addRow(widget)
            else:
                dst.addRow(caption, widget)

    @staticmethod
    def _form_rows(dst: QFormLayout) -> List[Tuple[Optional[QWidget], Optional[QWidget]]]:
        out: List[Tuple[Optional[QWidget], Optional[QWidget]]] = []
        for row in range(dst.rowCount()):
            span = dst.itemAt(row, QFormLayout.ItemRole.SpanningRole)
            if span is not None:
                out.append((None, span.widget()))
                release_item(span)
                continue
            field = dst.itemAt(row, QFormLayout.ItemRole.FieldRole)
            label = dst.itemAt(row, QFormLayout.ItemRole.LabelRole)
            out.append((label.widget() if label is not None else None,
                        field.widget() if field is not None else None))
            release_item(field)
            release_item(label)
        return out

    # ── box ─────────────────────────────────────────────────────────

    def _sync_box(self, src: QLayout, dst: QLayout, root: bool) -> None:
        # kind, widget | spacer (hint, policy), stretch, align.  A spacer is
        # kept as its numbers: its item wrapper is released below.
        desired: List[Tuple[str, Any, int, Any]] = []
        for i in range(src.count()):
            item = src.itemAt(i)
            if item is None:
                continue
            try:
                stretch = src.stretch(i) if isinstance(src, QBoxLayout) else 0
                spacer = item.spacerItem()
                if spacer is not None:
                    desired.append(("spacer", _spacer_shape(spacer), stretch, None))
                    continue
                w = self._mirror_item(item)
                if w is not None:
                    desired.append(("widget", w, stretch, item.alignment()))
            finally:
                release_item(item)
        if root:
            desired += [("widget", w, 0, None) for _pn, w in self._orphans()]

        self.used.update(id(w) for kind, w, _s, _a in desired if kind == "widget")
        if self._box_signature(dst) == [self._entry_signature(kind, w, stretch)
                                        for kind, w, stretch, _a in desired]:
            return
        while dst.count():
            item = dst.takeAt(0)
            if item is not None and item.widget() is not None:
                self.taken.append(item.widget())
        box = dst if isinstance(dst, QBoxLayout) else None
        for kind, w, stretch, align in desired:
            if kind == "spacer":
                hint, policy = w
                clone = QSpacerItem(hint.width(), hint.height(),
                                    policy.horizontalPolicy(), policy.verticalPolicy())
                if box is not None:
                    box.addSpacerItem(clone)
                    box.setStretch(box.count() - 1, stretch)
                else:
                    dst.addItem(clone)
                continue
            self._detach(w, dst)
            if box is not None:
                if align:
                    box.addWidget(w, stretch, align)
                else:
                    box.addWidget(w, stretch)
            else:
                dst.addWidget(w)

    @staticmethod
    def _entry_signature(kind: str, w: Any, stretch: int) -> Tuple[Any, ...]:
        if kind == "widget":
            return ("widget", id(w), stretch)
        hint = w[0]
        return ("spacer", hint.width(), hint.height(), stretch)

    def _box_signature(self, dst: QLayout) -> List[Tuple[Any, ...]]:
        out = []
        for i in range(dst.count()):
            item = dst.itemAt(i)
            stretch = dst.stretch(i) if isinstance(dst, QBoxLayout) else 0
            spacer = item.spacerItem()
            if spacer is not None:
                out.append(self._entry_signature("spacer", _spacer_shape(spacer), stretch))
            else:
                out.append(self._entry_signature("widget", item.widget(), stretch))
            release_item(item)
        return out

    # ── grid ────────────────────────────────────────────────────────

    def _sync_grid(self, src: QGridLayout, dst: QGridLayout, root: bool) -> None:
        desired: List[Tuple[QWidget, Tuple[int, int, int, int]]] = []
        last_row = -1
        for i in range(src.count()):
            pos = src.getItemPosition(i)
            last_row = max(last_row, pos[0] + pos[2] - 1)
            item = src.itemAt(i)
            w = self._mirror_item(item)
            release_item(item)
            if w is not None:
                desired.append((w, pos))
        if root:
            for _pn, w in self._orphans():
                last_row += 1
                desired.append((w, (last_row, 0, 1, max(1, src.columnCount()))))

        self.used.update(id(w) for w, _pos in desired)
        current = [(id(item_widget(dst, i)), tuple(dst.getItemPosition(i)))
                   for i in range(dst.count())]
        if current == [(id(w), tuple(pos)) for w, pos in desired]:
            return
        while dst.count():
            item = dst.takeAt(0)
            if item is not None and item.widget() is not None:
                self.taken.append(item.widget())
        for w, (r, c, rs, cs) in desired:
            self._detach(w, dst)
            dst.addWidget(w, r, c, rs, cs)

    # ── one source item → its mirror widget ─────────────────────────

    def _mirror_item(self, item: Optional[QLayoutItem]) -> Optional[QWidget]:
        if item is None:
            return None
        sw = item.widget()
        if sw is not None:
            return self._mirror_widget(sw)
        sub = item.layout()
        if sub is not None:
            return self._mirror_sublayout(sub)
        return None

    def _mirror_widget(self, sw: QWidget) -> Optional[QWidget]:
        port = self.port_of.get(id(sw))
        if port is not None:
            return self._bound_mirror(port)                 # bound always wins
        if isinstance(sw, QSplitter):
            return self._mirror_splitter(sw)
        layout = sw.layout()
        if layout is not None and (type(sw) in (QWidget, QFrame) or isinstance(sw, QGroupBox)):
            return self._mirror_container(sw, layout)
        return self._mirror_decoration(sw)

    def _bound_mirror(self, port: str) -> Optional[QWidget]:
        panel = self.panel
        self.placed.add(port)
        mirror = panel._mirrors.get(port)
        if _valid(mirror):
            return mirror
        binding = self.bindings[port]
        mirror = panel._create_mirror(binding)
        if mirror is None:
            return None
        panel._mirrors[port] = mirror
        mirror.setEnabled(binding.widget.isEnabled())
        value = self.wc.get_port_value(port) if self.wc is not None else None
        if value is not None:
            panel._set_mirror_value(mirror, value)
        if not _explicitly_visible(binding.widget):
            mirror.hide()
        panel._connect_mirror_signal(port, mirror, binding)
        return mirror

    def _remember(self, src: Any, make: Any) -> Any:
        """The mirror recorded for *src*, or a new one from ``make()``."""
        key = id(src)
        entry = self.extras.get(key)
        if entry is not None and entry[0] is src and _valid(entry[1]):
            self.seen.add(key)
            return entry[1]
        clone = make()
        if clone is not None:
            self.extras[key] = (src, clone)
            self.seen.add(key)
        return clone

    def _mirror_decoration(self, sw: QWidget) -> Optional[QWidget]:
        key = id(sw)
        if self.dropped.get(key) is sw:
            return None                                 # reported already
        clone = self._remember(sw, lambda: self.panel._clone_decorative_widget(sw))
        if clone is None:
            self.dropped[key] = sw
            return None
        if isinstance(sw, QLabel) and isinstance(clone, QLabel) and clone.text() != sw.text():
            clone.setText(sw.text())
        _set_visible(clone, _explicitly_visible(sw))
        return clone

    def _mirror_splitter(self, sw: QSplitter) -> QSplitter:
        from weave.widgets.weave_splitter import WeaveSplitter
        restacks = isinstance(sw, WeaveSplitter)

        def make() -> QSplitter:
            if restacks:
                clone: QSplitter = WeaveSplitter(
                    getattr(sw, "_preferred", sw.orientation()),
                    restack=getattr(sw, "_restack", False),
                    bounded_only=getattr(sw, "_bounded_only", False))
            else:
                clone = QSplitter(sw.orientation())  # noqa: WV606 -- mirrors a plain source splitter as it is
            clone.setChildrenCollapsible(sw.childrenCollapsible())
            clone._weave_fresh = True
            return clone

        clone = self._remember(sw, make)
        # A WeaveSplitter restacks itself to the panel's width; a plain
        # one follows the source's orientation.
        if not restacks and clone.orientation() != sw.orientation():
            clone.setOrientation(sw.orientation())
        panes = [p for p in (self._mirror_widget(sw.widget(i)) for i in range(sw.count()))
                 if p is not None]
        self.used.update(id(p) for p in panes)
        for index, pane in enumerate(panes):
            if clone.indexOf(pane) != index:
                clone.insertWidget(index, pane)
        keep = {id(p) for p in panes}
        for i in range(clone.count() - 1, -1, -1):
            pane = clone.widget(i)
            if id(pane) not in keep:
                self.taken.append(pane)
                pane.hide()
                pane.setParent(None)
        if getattr(clone, "_weave_fresh", False):
            clone._weave_fresh = False
            if len(sw.sizes()) == clone.count():
                clone.setSizes(sw.sizes())
        _set_visible(clone, _explicitly_visible(sw))
        return clone

    def _mirror_container(self, sw: QWidget, layout: QLayout) -> QWidget:
        def make() -> QWidget:
            if isinstance(sw, QGroupBox):
                box = QGroupBox(sw.title())
                box.setFlat(sw.isFlat())
                return box
            if type(sw) is QFrame:
                frame = QFrame()
                frame.setFrameShape(sw.frameShape())
                frame.setFrameShadow(sw.frameShadow())
                return frame
            return QWidget()

        clone = self._remember(sw, make)
        if isinstance(sw, QGroupBox) and clone.title() != sw.title():
            clone.setTitle(sw.title())
        self._sync_child_layout(layout, clone)
        _set_visible(clone, _explicitly_visible(sw))
        return clone

    def _mirror_sublayout(self, sub: QLayout) -> QWidget:
        """A nested layout, held by a container widget of its own."""
        holder = self._remember(sub, QWidget)
        self._sync_child_layout(sub, holder)
        return holder

    def _sync_child_layout(self, src: QLayout, holder: QWidget) -> None:
        dst = holder.layout()
        if dst is None or self._layout_kind(dst) != self._layout_kind(src):
            if dst is not None:
                dummy = QWidget()
                dummy.setLayout(dst)
                dummy.deleteLater()
            dst = self._new_layout_like(src, holder)
            m = src.contentsMargins()
            dst.setContentsMargins(m.left(), m.top(), m.right(), m.bottom())
            dst.setSpacing(max(0, src.spacing()))
        self._sync_layout(src, dst)

    # ── captions ────────────────────────────────────────────────────

    def _mirror_caption(self, label_item: Optional[QLayoutItem],
                        field_item: QLayoutItem) -> Optional[QWidget]:
        src_label = label_item.widget() if label_item is not None else None
        if src_label is None:
            return None
        text = src_label.text() if callable(getattr(src_label, "text", None)) else ""
        field = field_item.widget()
        port = self.port_of.get(id(field)) if field is not None else None
        if port is None:
            caption = self._remember(src_label, lambda: QLabel(text))
        else:
            labels = self.panel._mirror_labels
            caption = labels.get(port)
            if not _valid(caption):
                caption = QLabel(text)
                labels[port] = caption
        if caption.text() != text:
            caption.setText(text)
        _set_visible(caption, _explicitly_visible(field if field is not None else src_label))
        return caption

    def _caption_for_port(self, port: str) -> Optional[QLabel]:
        text = self.panel._discover_label_text(self.bindings[port].widget)
        if text is None:
            return None
        labels = self.panel._mirror_labels
        label = labels.get(port)
        if not _valid(label):
            label = QLabel(text)
            labels[port] = label
        return label

    # ── bindings the walk could not place ───────────────────────────

    def _orphans(self) -> List[Tuple[str, QWidget]]:
        out = []
        for port in self.bindings:
            if port in self.placed:
                continue
            mirror = self._bound_mirror(port)
            if mirror is not None:
                out.append((port, mirror))
        return out

    # ── cleanup ─────────────────────────────────────────────────────

    def _drop_unseen(self) -> None:
        for key in list(self.extras):
            if key in self.seen:
                continue
            _src, clone = self.extras.pop(key)
            if _valid(clone):
                clone.hide()
                clone.setParent(None)
                clone.deleteLater()

    def _drop_dead_bound_mirrors(self) -> None:
        for port in list(self.panel._mirrors):
            if port not in self.bindings:
                self.panel._drop_bound_mirror(port)

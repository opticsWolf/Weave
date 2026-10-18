# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The canvas's mirror core on the Rust engine (R5e).

A node panel's mirrors are a *surface* of ``weave_core::bindings``, the
same surfaces a GPUI view or a control-API client opens. The core decides
what each surface shows; the panel only renders its events:

* **value** -- a value to show (an edit on another surface, an undo, the
  node's own write). Never sent back to the surface that wrote it.
* **ui** -- a control's visibility and enabled flags.
* **display** / **stream** -- a status the node pushed, a streamed preview.
* **rebuild** -- the node changed shape: the panel re-syncs its mirrors.

A mirror edit is *admitted* by the core first (refused for a disabled
control or a read-only one), then applied to the node's own widget, so the
canvas undo manager records it with its coalescing rules and baselines
(R5d-2: a ``SetParam`` op for a parameter the engine holds), then
reported to the core, which shows it on every other surface. A pressed
mirror button is an *action*: the core forwards it, and this host runs it
on the node's widget.

:class:`CanvasBindings` is the host side: one per canvas, over the
canvas's document history (``History.on_engine``). It feeds the node's
own changes into the core (``WidgetCore`` and node signals), once per
node however many panels show it.

Available when the canvas runs on the engine and its undo history is the
document's (``WEAVE_RUST_CANVAS=1 WEAVE_RUST_UNDO=1``) and the node is
held by the engine. Otherwise :func:`for_node` returns ``None`` and the
panel keeps its direct path.
"""
from __future__ import annotations

import weakref
from typing import Any, Callable, Dict, List, Optional, Tuple

from weave.logger import get_logger

try:  # the compiled extension (rust/crates/weave-py)
    import weave_rs
except ImportError:  # pragma: no cover - exercised when not built
    weave_rs = None

log = get_logger("RustBindings")

__all__ = ["CanvasBindings", "CanvasSurface", "available", "for_canvas", "for_node"]

_ATTR = "_canvas_bindings"


def available() -> bool:
    return weave_rs is not None and hasattr(getattr(weave_rs, "Bindings", None), "admit")


def _document_history(canvas: Any) -> Optional[Any]:
    """The canvas's undo history, when it is the engine document's."""
    if getattr(canvas, "canvas_engine", None) is None:
        return None
    history = getattr(getattr(canvas, "undo_manager", None), "_h", None)
    try:
        return history if history is not None and history.on_document else None
    except Exception:  # noqa: BLE001 - a plain history has no document
        return None


def for_canvas(canvas: Any) -> Optional["CanvasBindings"]:
    """The canvas's bindings (made on first use), or ``None`` when the
    canvas's document is not on the engine."""
    if canvas is None or not available():
        return None
    history = _document_history(canvas)
    if history is None:
        return None
    existing = getattr(canvas, _ATTR, None)
    if existing is not None and existing.history is history:
        return existing
    bindings = CanvasBindings(canvas, history)
    setattr(canvas, _ATTR, bindings)
    return bindings


def for_node(node: Any) -> Optional["CanvasBindings"]:
    """The bindings of *node*'s canvas, if the engine holds *node*."""
    state = getattr(node, "_engine_state", None)
    if state is None:
        return None
    try:
        canvas = node.scene()
    except RuntimeError:
        return None
    bindings = for_canvas(canvas)
    if bindings is None or state.engine is not canvas.canvas_engine.engine:
        return None
    return bindings


class CanvasSurface:
    """One panel's surface on one node: what the panel calls, and where
    the core's events for it arrive (``on_event``)."""

    def __init__(self, bindings: "CanvasBindings", sid: int, uid: str,
                 on_event: Callable[[Dict[str, Any]], None]) -> None:
        self.bindings = bindings
        self.id = sid
        self.uid = uid
        self.on_event = on_event
        self.closed = False

    def admit(self, name: str) -> bool:
        """Whether a user edit of *name* may go ahead (refused for a
        disabled or read-only control)."""
        return self.bindings._admit(self, name)

    def wrote(self, name: str, value: Any) -> None:
        """The edit was applied to the node: show it on the other surfaces."""
        self.bindings._wrote(self, name, value)

    def invoke(self, name: str, args: Tuple[Any, ...] = ()) -> None:
        """A mirror button was pressed: the core forwards it to the node."""
        self.bindings._invoke(self, name, args)

    def close(self) -> None:
        if not self.closed:
            self.closed = True
            self.bindings._close(self)


class _Watch:
    """The node signals a node's surfaces are fed from (one set per node)."""

    __slots__ = ("node", "pairs")

    def __init__(self, node: Any) -> None:
        self.node = weakref.ref(node)
        self.pairs: List[Tuple[Any, Callable]] = []


class CanvasBindings:
    """The host side of ``weave_rs.Bindings`` on one canvas."""

    def __init__(self, canvas: Any, history: Any) -> None:
        self._canvas = weakref.ref(canvas)
        self.history = history
        self._b = weave_rs.Bindings()
        self._surfaces: Dict[int, CanvasSurface] = {}
        self._watches: Dict[str, _Watch] = {}
        # Signal arguments of a pressed button, until its action runs.
        self._action_args: Dict[Tuple[int, str], Tuple[Any, ...]] = {}

    # -- surfaces -------------------------------------------------------

    def open(self, node: Any, on_event: Callable[[Dict[str, Any]], None]) -> Optional[CanvasSurface]:
        """A surface on *node* for a panel, or ``None`` if the engine
        cannot serve one now (the panel then keeps its direct path)."""
        state = getattr(node, "_engine_state", None)
        wc = getattr(node, "_widget_core", None)
        if state is None or wc is None:
            return None
        uid = state.uid
        self._sync_params(node)
        try:
            sid, _params = self._b.open(self.history, uid, "mirror")
        except Exception as exc:  # noqa: BLE001 - e.g. the engine is busy
            log.debug("bindings: no surface on %s (%s)", uid, exc)
            return None
        surface = CanvasSurface(self, sid, uid, on_event)
        self._surfaces[sid] = surface
        self._seed_flags(uid, wc)
        if uid not in self._watches:
            self._watch(uid, node, wc)
        self.dispatch()
        return surface

    def surface_count(self, uid: str) -> int:
        return self._b.surface_count(uid)

    def _close(self, surface: CanvasSurface) -> None:
        self._b.close(surface.id)
        self._surfaces.pop(surface.id, None)
        for key in [k for k in self._action_args if k[0] == surface.id]:
            del self._action_args[key]
        if self._b.surface_count(surface.uid) == 0:
            self._unwatch(surface.uid)

    def _seed_flags(self, uid: str, wc: Any) -> None:
        """The core's visibility and enabled flags, from the node's widgets."""
        try:
            bindings = wc.bindings()
        except Exception:  # noqa: BLE001
            return
        for name, binding in bindings.items():
            widget = getattr(binding, "widget", None)
            if widget is None:
                continue
            try:
                flags = (not widget.isHidden(), widget.isEnabled())
            except RuntimeError:
                continue
            if tuple(self._b.ui(uid, name)) != flags:
                self._b.set_ui(uid, name, *flags)

    @staticmethod
    def _sync_params(node: Any) -> None:
        """The node's widget values and roles, as engine parameters, so the
        core knows which controls are read-only."""
        link = getattr(node, "_engine_link", None)
        if link is None:
            return
        try:
            link._sync_params(node)
        except Exception as exc:  # noqa: BLE001 - the next gather syncs them
            log.debug("bindings: syncing parameters of %s failed (%s)", link.uid, exc)

    # -- writes and actions from a surface -------------------------------

    def _admit(self, surface: CanvasSurface, name: str) -> bool:
        try:
            self._b.admit(self.history, surface.id, name)
        except ValueError as exc:   # refused: disabled or read-only
            log.debug("bindings: %s refused (%s)", name, exc)
            return False
        except Exception as exc:  # noqa: BLE001 - busy engine: let the node decide
            log.debug("bindings: admitting %s without the core (%s)", name, exc)
        return True

    def _wrote(self, surface: CanvasSurface, name: str, value: Any) -> None:
        try:
            self._b.wrote(surface.id, name, value)
        except Exception as exc:  # noqa: BLE001
            log.debug("bindings: fan-out of %s failed (%s)", name, exc)
            return
        self.dispatch()

    def _invoke(self, surface: CanvasSurface, name: str, args: Tuple[Any, ...]) -> None:
        try:
            self._b.invoke(surface.id, name)
        except ValueError as exc:   # a disabled button
            log.debug("bindings: action %s refused (%s)", name, exc)
            return
        except KeyError:            # the surface has closed
            return
        self._action_args[(surface.id, name)] = tuple(args)
        self.dispatch()

    def _run_action(self, uid: str, name: str, origin: int) -> None:
        """Run a forwarded action on the node's own widget: what the
        mirror's button would have done on the node."""
        from weave.panel.mirror_contracts import action_invoker_for, resolve_mirror_contract
        args = self._action_args.pop((origin, name), ())
        watch = self._watches.get(uid)
        node = watch.node() if watch is not None else None
        wc = getattr(node, "_widget_core", None) if node is not None else None
        binding = wc.bindings().get(name) if wc is not None else None
        widget = getattr(binding, "widget", None)
        if widget is None:
            return
        contract = resolve_mirror_contract(widget)
        invoker = action_invoker_for(contract) if contract is not None else None
        if invoker is None:
            return
        try:
            invoker(widget, args)
        except Exception as exc:  # noqa: BLE001 - as the direct action proxy
            log.error(f"Action proxy invocation failed on source {type(widget).__name__}: {exc}")

    # -- the node's own changes, into the core --------------------------

    def _watch(self, uid: str, node: Any, wc: Any) -> None:
        watch = _Watch(node)
        me = weakref.ref(self)

        def slot(method: str) -> Callable:
            def call(*args: Any) -> None:
                owner = me()
                if owner is not None:
                    getattr(owner, method)(uid, *args)
            return call

        for signal_name, method in (
                ("value_changed", "_node_value"),
                ("port_value_written", "_node_value"),
                ("port_enabled_changed", "_node_enabled"),
                ("widget_visibility_changed", "_node_visible"),
                ("widget_display_pushed", "_node_display"),
                ("widget_registered", "_node_reshaped"),
                ("widget_unregistered", "_node_reshaped"),
                ("structure_changed", "_node_reshaped")):
            signal = getattr(wc, signal_name, None)
            if signal is not None:
                handler = slot(method)
                signal.connect(handler)
                watch.pairs.append((signal, handler))
        streamed = getattr(node, "node_streamed", None)
        if streamed is not None:
            try:
                handler = slot("_node_stream")
                streamed.connect(handler)
                watch.pairs.append((streamed, handler))
            except (RuntimeError, TypeError):
                pass
        self._watches[uid] = watch

    def _unwatch(self, uid: str) -> None:
        from weave.panel.mirror_contracts import disconnect_pairs
        watch = self._watches.pop(uid, None)
        if watch is not None:
            disconnect_pairs(watch.pairs)

    def _core_of(self, uid: str) -> Optional[Any]:
        watch = self._watches.get(uid)
        node = watch.node() if watch is not None else None
        return getattr(node, "_widget_core", None) if node is not None else None

    def _node_value(self, uid: str, name: str = "", *_value: Any) -> None:
        wc = self._core_of(uid)
        if wc is None or not name:
            return
        try:
            value = wc.get_port_value(name)
        except Exception:  # noqa: BLE001 - a widget mid-teardown
            return
        if self._b.show(uid, name, value):
            self.dispatch()

    def _node_enabled(self, uid: str, name: str, enabled: bool) -> None:
        visible, _ = self._b.ui(uid, name)
        self._b.set_ui(uid, name, visible, bool(enabled))
        self.dispatch()

    def _node_visible(self, uid: str, name: str, visible: bool) -> None:
        _, enabled = self._b.ui(uid, name)
        self._b.set_ui(uid, name, bool(visible), enabled)
        self.dispatch()

    def _node_display(self, uid: str, name: str, value: Any) -> None:
        self._b.push_display(uid, name, value)
        self.dispatch()

    def _node_stream(self, uid: str, port: str, value: Any) -> None:
        self._b.push_stream(uid, port, value)
        self.dispatch()

    def _node_reshaped(self, uid: str, *_args: Any) -> None:
        watch = self._watches.get(uid)
        node = watch.node() if watch is not None else None
        if node is not None:
            self._sync_params(node)
            wc = getattr(node, "_widget_core", None)
            if wc is not None:
                self._seed_flags(uid, wc)
        try:
            self._b.structure_changed(self.history, uid)
        except Exception as exc:  # noqa: BLE001 - the node is gone or the engine busy
            log.debug("bindings: rebuild of %s not announced (%s)", uid, exc)
            for surface in [s for s in self._surfaces.values() if s.uid == uid]:
                surface.on_event({"type": "rebuild", "surface": surface.id, "params": []})
        self.dispatch()

    # -- events ---------------------------------------------------------

    def dispatch(self) -> None:
        """Deliver the core's events to their surfaces and run actions."""
        for ev in self._b.take_events():
            if ev["type"] == "action":
                self._run_action(ev["uid"], ev["name"], ev["origin"])
                continue
            surface = self._surfaces.get(ev["surface"])
            if surface is None or surface.closed:
                continue
            if ev["type"] == "closed":
                surface.closed = True
                self._surfaces.pop(surface.id, None)
            try:
                surface.on_event(ev)
            except Exception as exc:  # noqa: BLE001 - one view must not stop the rest
                log.warning("bindings: surface %s failed on %s: %s", surface.id, ev["type"], exc)

# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Undo history, editable graph and mirror core on the Rust engine.

Step R3/R4 of ``docs/RUST_UNTANGLE_PLAN.md``. Three things that live in
the Qt layer today move into ``weave_core`` and are reachable from here
with no Qt import:

* :class:`RustDocument` -- the graph as recorded edits with undo/redo
  (``weave/canvas/undo_manager.py`` + ``undo_commands.py``). Macros close
  when the evaluation fence has been idle for two ticks and stopped
  growing; value edits merge in a 600 ms window; echoes during an undo are
  dropped and structural edits deferred; the revision tracks a clean mark.
  The clock is the caller's: :meth:`RustDocument.tick` steps it.
* the **fence** -- every engine job holds a token that releases itself,
  so it cannot leak; ``engine.hold_fence()`` covers work outside jobs.
* :class:`RustBindings` -- the panel-mirror semantics
  (``weave/panel/mirror_*``) as events: a write from one surface is
  validated, recorded and shown on every other surface; undo reaches all
  of them; displays fan out; actions are forwarded to the node, or run by
  the engine (:meth:`Surface.press`, C2).

A Qt canvas drives the clock with :class:`weave.canvas.rust_history_pump.
HistoryPump`; a test drives it by hand; a GPUI host from its frame loop.

Example::

    from weave.engine.rust_document import RustDocument
    from weave.library.python_math import PythonArithmeticNode

    doc = RustDocument()
    a = doc.add("weave.core.constant")
    m = doc.add(PythonArithmeticNode, pos=(200, 0))
    doc.set_param(a, "value", 21.0)
    doc.set_param(m, "op", "Multiply (A * B)")
    doc.set_param(m, "B", 2.0)
    doc.connect(a, "out", m, "A")
    doc.settle()
    assert doc.request(m, "result") == 42.0
    doc.undo(); doc.settle()            # the whole build was one step
    assert doc.node_count() == 0
"""
from __future__ import annotations

import time
from typing import Any, Callable, Dict, Iterable, List, Optional, Tuple, Type, Union

from weave.engine.rust_backend import _SourceKernel, _kernel_for, definition_recipe

try:  # optional: the compiled extension (rust/crates/weave-py)
    import weave_rs
except ImportError:  # pragma: no cover - exercised when not built
    weave_rs = None

__all__ = ["available", "RustDocument", "RustBindings", "Surface"]


def available() -> bool:
    return weave_rs is not None and hasattr(weave_rs, "Document")


def _require() -> Any:
    if not available():
        raise ImportError(
            "weave_rs with Document is not installed: build rust/crates/weave-py "
            "(maturin build --release) and pip install the wheel")
    return weave_rs


def _ms(clock: Callable[[], float]) -> int:
    return int(clock() * 1000)


class RustDocument:
    """An editable graph on the Rust engine, with undo.

    Nodes are addressed by uid (stable across undo; engine handles are
    not). Native kinds and ``NodeDef`` subclasses can be mixed; a removed
    Python node comes back through the definitions this document has seen.
    """

    def __init__(self, engine: Any = None, *, clock: Callable[[], float] = time.monotonic,
                 max_steps: int = 100, merge_window_ms: int = 600,
                 fence_budget_ms: int = 10_000, fence_hard_limit_ms: int = 120_000) -> None:
        rs = _require()
        self.engine = engine if engine is not None else rs.Engine()
        self.clock = clock
        self._definitions: Dict[str, Type[Any]] = {}
        self._kinds: Dict[str, str] = {}
        self._doc = rs.Document(self.engine, self._factory, max_steps=max_steps,
                                merge_window_ms=merge_window_ms,
                                fence_budget_ms=fence_budget_ms,
                                fence_hard_limit_ms=fence_hard_limit_ms)

    # -- the factory the core calls to bring a node back --------------

    def _factory(self, class_name: str) -> Optional[tuple]:
        if class_name == "HeadlessNode":
            return (_SourceKernel(), [], [], [], False)
        defn = self._definitions.get(class_name)
        if defn is None:
            return None
        return definition_recipe(defn, _kernel_for(defn))

    def register(self, definition: Type[Any]) -> None:
        """Let the document (re)build nodes of *definition* (static or
        dynamic: a dynamic node comes back in the shape it was saved in)."""
        self._definitions[definition.__name__] = definition

    def now(self) -> int:
        return _ms(self.clock)

    # -- edits ----------------------------------------------------------

    def add(self, definition: Union[str, Type[Any]], pos: Tuple[float, float] = (0.0, 0.0),
            title: str = "") -> str:
        """A new node: a native kind (``"weave.core.constant"``) or a
        ``NodeDef`` subclass. Returns its uid."""
        if isinstance(definition, str):
            spec = weave_rs.kernels().get(definition)
            class_name = spec["class"] if spec else definition
        else:
            self.register(definition)
            class_name = definition.__name__
        uid = self._doc.add_node(class_name, pos, self.now())
        if title:
            self._doc.set_title(uid, title, self.now())
        return uid

    def remove(self, *uids: str) -> None:
        self._doc.remove_nodes(list(uids), self.now())

    def connect(self, src: str, output: str, dst: str, input: str) -> None:
        self._doc.connect(src, output, dst, input, self.now())

    def disconnect(self, dst: str, input: str) -> None:
        self._doc.disconnect(dst, input, self.now())

    def set_param(self, uid: str, name: str, value: Any, coalesce: str = "window") -> Optional[str]:
        return self._doc.set_param(uid, name, value, coalesce, self.now())

    # -- groups (C2) ------------------------------------------------------

    #: The size a node with no recorded size counts as when a group is
    #: laid out around it (a canvas node's usual body).
    DEFAULT_NODE_SIZE = (180.0, 100.0)

    def group(self, uids: List[str], title: Optional[str] = None) -> str:
        """Group nodes, as the canvas would (``weave.group.model.build_spec``:
        the pane layout from where the nodes sit, the member ports exposed
        that are not wired to another member). Undoable; returns the
        group's uid."""
        return self.group_spec(self.layout_group(uids, title))

    def layout_group(self, uids: List[str], title: Optional[str] = None,
                     uid: Optional[str] = None) -> Dict[str, Any]:
        """The spec a group of *uids* gets (nothing is applied)."""
        from weave.group.model import PortRef, Wire, build_spec
        eng = self.engine
        rects, titles, ports = {}, {}, {}
        for uid in uids:
            nid = self.node_id(uid)
            (x, y), size, _minimized = self._doc.meta(uid)
            w, h = size or self.DEFAULT_NODE_SIZE
            rects[uid] = (x, y, w, h)
            titles[uid] = eng.title(nid)
            ports[uid] = ([PortRef(uid, n, False) for n, _t in eng.inputs(nid)]
                          + [PortRef(uid, n, True) for n, _t in eng.outputs(nid)])
        wires = [Wire(eng.uid(s), o, eng.uid(d), i) for s, o, d, i in eng.connections()
                 if eng.uid(s) in rects or eng.uid(d) in rects]
        spec = build_spec(rects, titles, ports, wires, uuid=uid)
        if title:
            spec.title = title
        return spec.to_dict()

    def group_spec(self, spec: Dict[str, Any]) -> str:
        """Group nodes from a full spec (``GroupSpec.to_dict()``)."""
        return self._doc.group_nodes(spec, self.now())

    def ungroup(self, uid: str) -> None:
        self._doc.ungroup(uid, self.now())

    @property
    def groups(self) -> List[Dict[str, Any]]:
        """Every group's spec, in the order they were made."""
        return self._doc.groups()

    def group_of(self, uid: str) -> Optional[str]:
        """The uid of the group node *uid* is in, if any."""
        return self._doc.group_of(uid)

    def press(self, uid: str, name: str) -> Optional[str]:
        """Press the ``Action`` *name* of *uid* (C2): the handler runs on the
        engine; its control edits (``ui.set``) are one undo step named after
        the button. Returns what the history did, or ``None`` when the
        handler edited nothing."""
        return self._doc.press(uid, name, self.now())

    def set_title(self, uid: str, title: str) -> None:
        self._doc.set_title(uid, title, self.now())

    def set_state(self, uid: str, state: str) -> None:
        self._doc.set_state(uid, state, self.now())

    def move(self, moves: Dict[str, Tuple[float, float]]) -> None:
        self._doc.move_nodes(list(moves.items()), self.now())

    def resize(self, uid: str, size: Tuple[float, float]) -> None:
        self._doc.resize_node(uid, size, self.now())

    def set_minimized(self, uid: str, minimized: bool) -> None:
        self._doc.set_minimized(uid, minimized, self.now())

    def begin_macro(self, label: str) -> None:
        self._doc.begin_macro(label)

    def end_macro(self) -> None:
        self._doc.end_macro()

    # -- history ---------------------------------------------------------

    def tick(self, host_fence: int = 0) -> None:
        """One step of the history clock (a 0 ms timer, a frame)."""
        self._doc.tick(self.now(), host_fence)

    def settle(self, ticks: int = 8, host_fence: int = 0) -> None:
        """Tick until open macros close and restores settle (tests,
        scripts, headless)."""
        for _ in range(ticks):
            self.tick(host_fence)

    def undo(self) -> bool:
        return self._doc.undo(self.now())

    def redo(self) -> bool:
        return self._doc.redo(self.now())

    def mark_clean(self) -> None:
        self._doc.mark_clean()

    def mark_dirty(self) -> None:
        self._doc.mark_dirty()

    def take_events(self) -> List[tuple]:
        return self._doc.take_events()

    # -- sessions (C1) ---------------------------------------------------

    def save(self, sections: Optional[Dict[str, Any]] = None) -> str:
        """The document as a session file (``weave-document-1``): nodes,
        wires, layout, groups and *sections* (the host's own part). Saving
        a loaded session gives the same bytes."""
        import json
        return self._doc.save_session(json.dumps(sections or {}))

    def load(self, text: str) -> Dict[str, Any]:
        """Load a session file: nodes come back through this document's
        definitions and the native catalog; a class neither has becomes a
        placeholder that keeps its saved record. The history starts clean.
        Returns ``{"nodes", "dropped_wires", "groups", "dropped_groups",
        "sections"}`` (sections parsed)."""
        import json
        loaded = dict(self._doc.load_session(text))
        loaded["sections"] = json.loads(loaded["sections"])
        return loaded

    def placeholders(self) -> List[str]:
        """The uids of the nodes standing in for a class this document
        cannot build (ghosts): they keep their saved entry and save back
        as they came."""
        return list(self._doc.placeholders())

    def reconcile(self, definitions: Iterable[Type[Any]] = ()) -> Dict[str, List[str]]:
        """Bind every ghost whose class this document can build now (P2, a
        plugin load's step 6): *definitions* are registered first (a set's
        newly loaded ``NodeDef`` classes), then each ghost of theirs becomes
        the node its saved entry describes, in place -- same uid, wires,
        position, values and record. Not an undo step. Returns
        ``{"bound": [uid], "missing": [uid], "failed": ["uid: why"]}``."""
        for definition in definitions:
            self.register(definition)
        return {k: list(v) for k, v in dict(self._doc.reconcile()).items()}

    def save_file(self, path: str, sections: Optional[Dict[str, Any]] = None) -> None:
        with open(path, "w", encoding="utf-8") as f:
            f.write(self.save(sections))

    def load_file(self, path: str) -> Dict[str, Any]:
        with open(path, "r", encoding="utf-8") as f:
            return self.load(f.read())

    can_undo = property(lambda self: self._doc.can_undo)
    can_redo = property(lambda self: self._doc.can_redo)
    is_dirty = property(lambda self: self._doc.is_dirty)
    revision = property(lambda self: self._doc.revision)
    generation = property(lambda self: self._doc.generation)
    in_macro = property(lambda self: self._doc.in_macro)
    restoring = property(lambda self: self._doc.restoring)
    undo_depth = property(lambda self: self._doc.undo_depth)
    next_undo_label = property(lambda self: self._doc.next_undo_label)
    next_redo_label = property(lambda self: self._doc.next_redo_label)

    # -- reading ---------------------------------------------------------

    def node_id(self, uid: str) -> int:
        return self._doc.resolve(uid)

    def node_count(self) -> int:
        return len(self.engine.node_ids())

    def param(self, uid: str, name: str) -> Any:
        return self.engine.param(self.node_id(uid), name)

    def request(self, uid: str, port: str) -> Any:
        return self.engine.request(self.node_id(uid), port)

    def meta(self, uid: str) -> Tuple[Tuple[float, float], Optional[Tuple[float, float]], bool]:
        return self._doc.meta(uid)

    def title(self, uid: str) -> str:
        return self.engine.title(self.node_id(uid))

    def state(self, uid: str) -> str:
        return self.engine.state(self.node_id(uid))

    def inputs(self, uid: str) -> List[str]:
        return [name for name, _t in self.engine.inputs(self.node_id(uid))]

    def outputs(self, uid: str) -> List[str]:
        return [name for name, _t in self.engine.outputs(self.node_id(uid))]

    def facts(self, uid: str) -> Dict[str, Any]:
        """What a dynamic node's shape was built for (``{}`` if static)."""
        return dict(self.engine.facts(self.node_id(uid)) or {})


class Surface:
    """One view of one node's parameters (a node body, a panel mirror,
    a GPUI view). The view renders; the core decides what it shows."""

    def __init__(self, bindings: "RustBindings", sid: int, uid: str,
                 params: List[Dict[str, Any]],
                 on_event: Optional[Callable[[Dict[str, Any]], None]]) -> None:
        self.bindings = bindings
        self.id = sid
        self.uid = uid
        self.params = {p["name"]: dict(p) for p in params}
        self.on_event = on_event
        self.closed = False

    def write(self, name: str, value: Any) -> Optional[str]:
        return self.bindings._write(self, name, value)

    def invoke(self, action: str) -> None:
        self.bindings._b.invoke(self.id, action)
        self.bindings.dispatch()

    def press(self, action: str) -> Optional[str]:
        """Press *action* and let the engine run its handler (C2): for a
        front end with no runner of its own. :meth:`invoke` hands the
        press to ``on_action`` instead. What the handler changes reaches
        every surface (labels, enabled flags, displays, values)."""
        result = self.bindings._b.press(self.bindings.document._doc, self.id, action,
                                        self.bindings.document.now())
        self.bindings.refresh()
        return result

    def close(self) -> None:
        self.bindings._b.close(self.id)
        self.bindings._surfaces.pop(self.id, None)
        self.closed = True

    def value(self, name: str) -> Any:
        return self.params[name]["value"]

    def _apply(self, ev: Dict[str, Any]) -> None:
        kind = ev["type"]
        if kind in ("value", "display"):
            self.params.setdefault(ev["name"], {"name": ev["name"]})["value"] = ev["value"]
        elif kind == "ui":
            p = self.params.setdefault(ev["name"], {"name": ev["name"]})
            p["visible"], p["enabled"] = ev["visible"], ev["enabled"]
        elif kind == "rebuild":
            self.params = {p["name"]: dict(p) for p in ev["params"]}
        elif kind == "closed":
            self.closed = True
        if self.on_event is not None:
            self.on_event(ev)


class RustBindings:
    """Surfaces over a :class:`RustDocument`; events are delivered to each
    surface's ``on_event`` by :meth:`dispatch` (called after every write
    and by :meth:`refresh`)."""

    def __init__(self, document: RustDocument,
                 on_action: Optional[Callable[[str, str, int], None]] = None) -> None:
        self.document = document
        self._b = _require().Bindings()
        self._surfaces: Dict[int, Surface] = {}
        self.on_action = on_action
        # Displays, flags, labels and shape changes reach the surfaces
        # through the engine's events, which :meth:`refresh` drains.
        document.engine.record_events(True)

    def open(self, uid: str, kind: str = "mirror",
             on_event: Optional[Callable[[Dict[str, Any]], None]] = None) -> Surface:
        sid, params = self._b.open(self.document._doc, uid, kind)
        surface = Surface(self, sid, uid, params, on_event)
        self._surfaces[sid] = surface
        return surface

    def set_coalesce(self, uid: str, name: str, coalesce: str) -> None:
        self._b.set_coalesce(uid, name, coalesce)

    def set_ui(self, uid: str, name: str, visible: bool = True, enabled: bool = True) -> None:
        self._b.set_ui(uid, name, visible, enabled)
        self.dispatch()

    def structure_changed(self, uid: str) -> None:
        self._b.structure_changed(self.document._doc, uid)
        self.dispatch()

    def refresh(self) -> None:
        """After undo/redo/load/evaluation: bring every surface up to date."""
        self._b.refresh(self.document._doc)
        self.dispatch()

    def _write(self, surface: Surface, name: str, value: Any) -> Optional[str]:
        result = self._b.write(self.document._doc, surface.id, name, value,
                               self.document.now())
        surface.params.setdefault(name, {"name": name})["value"] = value
        self.dispatch()
        return result

    def dispatch(self) -> None:
        for ev in self._b.take_events():
            if ev["type"] == "action":
                if self.on_action is not None:
                    self.on_action(ev["uid"], ev["name"], ev["origin"])
                continue
            surface = self._surfaces.get(ev["surface"])
            if surface is None:
                continue
            surface._apply(ev)
            if ev["type"] == "closed":
                self._surfaces.pop(surface.id, None)

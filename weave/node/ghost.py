# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

GhostNode — the placeholder that keeps a graph file honest.

When a saved graph names a class this session does not have (plugin not
installed, suite renamed, node deleted), the old behaviour was to skip
the node and, with it, every connection touching it — a silent,
unrecoverable edit of the user's file on the next save.  A ghost stands
in instead: it rebuilds the saved ports so connections still resolve,
holds the original record verbatim so a re-save loses nothing, and says
plainly what is missing.

Ghosts are deliberately **not registered**.  They cannot be placed from
a menu, and they never appear in a file under their own name: the
serializer asks each node for its record identity, and a ghost answers
with the class it is standing in for.  Installing the plugin later and
reloading brings the real node back with its data intact
(``docs/HOT_RELOAD_PLAN.md`` §3.3).
"""

from __future__ import annotations

import copy
from typing import Any, ClassVar, Dict, Optional

from weave.node.base import BaseControlNode
from weave.node.enums import NodeState
from weave.logger import get_logger

log = get_logger("GhostNode")

__all__ = ["GhostNode"]


class GhostNode(BaseControlNode):
    """Stand-in for a node class that is not available in this session.

    Attributes:
        is_ghost:        Always ``True`` — the marker the rehydration
                         pass (Phase 2) and the UI look for.
        ghost_class:     Class name recorded in the file.
        ghost_suite:     Module path recorded in the file, if any.
        ghost_version:   ``node_version`` recorded in the file.
        ghost_state_api: ``node_state_api`` recorded in the file.
    """

    node_class: ClassVar[str] = "System"
    node_subclass: ClassVar[str] = "System"
    node_name: ClassVar[str] = "Missing Node"
    node_description: ClassVar[str] = (
        "Placeholder for a node class this session does not have."
    )
    node_icon: ClassVar[str] = "node"

    #: Class-level marker so callers can test ``getattr(n, 'is_ghost', False)``
    #: without importing this module (it pulls in Qt).
    is_ghost: ClassVar[bool] = True

    def __init__(self, title: str = "Missing Node", **kwargs):
        super().__init__(title, **kwargs)
        self.ghost_class: str = ""
        self.ghost_suite: Optional[str] = None
        self.ghost_version: int = 1
        self.ghost_state_api: int = 1
        self._ghost_state: Dict[str, Any] = {}
        self._ghost_note: str = ""

    # ------------------------------------------------------------------
    # Identity
    # ------------------------------------------------------------------

    def adopt(
        self,
        cls_name: str,
        state: Dict[str, Any],
        *,
        suite: Optional[str] = None,
        version: int = 1,
        state_api: int = 1,
        note: str = "",
    ) -> None:
        """Take on the identity of a missing class and restore its shape.

        Called by the serializer immediately after construction, before
        the node reaches the scene.

        Args:
            cls_name:  The class name the file recorded.
            state:     The saved state, kept verbatim for re-save.
            suite:     Module path from the file, used in the tooltip.
            version:   ``node_version`` from the file.
            state_api: ``node_state_api`` from the file.
            note:      The resolution note, shown in the tooltip.
        """
        self.ghost_class = cls_name
        self.ghost_suite = suite
        self.ghost_version = int(version)
        self.ghost_state_api = int(state_api)
        self._ghost_state = copy.deepcopy(state or {})
        self._ghost_note = note

        # Rebuild geometry and, crucially, the saved port list — this is
        # what lets _restore_connections find every port by name and keep
        # the wires.  Only the GUI half of restore is used: there is no
        # widget layout to restore into and no dataflow contract to honour.
        try:
            super().restore_state(self._ghost_state)
        except Exception as exc:
            log.warning("Ghost for '%s' could not rebuild its shape: %s",
                        cls_name, exc)

        # A ghost exists to survive data it does not understand, so the
        # port list cannot depend on the rest of the restore succeeding:
        # `Node.restore_state` aborts on the first bad field (a malformed
        # id, an unparseable colour) and would take the ports — and with
        # them every connection — down with it.
        self._ensure_ports(self._ghost_state)

        saved_title = self._ghost_state.get("title") or cls_name
        display = f"{saved_title}  ⟨?⟩"
        self.header._title.setToolTip(display)
        self.header._title.setPlainText(display)

        where = f"\nSuite: {self.ghost_suite}" if self.ghost_suite else ""
        self.setToolTip(
            f"Missing node class: {cls_name}{where}\n"
            f"Saved with version {self.ghost_version} "
            f"(state api {self.ghost_state_api}).\n"
            f"Its data and connections are preserved; install the plugin "
            f"and reload to restore it."
        )

        # Ghosts never compute.  DISABLED already excludes them from
        # evaluation, so there is no separate "don't run me" flag to keep
        # in sync.
        self.set_state(NodeState.DISABLED)

    def _ensure_ports(self, state: Dict[str, Any]) -> None:
        """Add any saved port the normal restore did not produce.

        Idempotent: ports already rebuilt by ``Node.restore_state`` are
        left alone, so this is a safety net rather than a second path.
        """
        existing_in = {getattr(p, "name", "") for p in self.inputs}
        existing_out = {getattr(p, "name", "") for p in self.outputs}

        for p_data in state.get("inputs", []) or ():
            name = (p_data or {}).get("name")
            if not name or name in existing_in:
                continue
            try:
                self.add_input(name, p_data.get("datatype", "flow"),
                               p_data.get("description", ""))
            except Exception as exc:
                log.warning("Ghost could not rebuild input '%s': %s", name, exc)

        for p_data in state.get("outputs", []) or ():
            name = (p_data or {}).get("name")
            if not name or name in existing_out:
                continue
            try:
                self.add_output(name, p_data.get("datatype", "flow"),
                                p_data.get("description", ""))
            except Exception as exc:
                log.warning("Ghost could not rebuild output '%s': %s", name, exc)

    # ------------------------------------------------------------------
    # Serialization
    # ------------------------------------------------------------------

    def apply_resize(self, target_w: float, target_h: float) -> None:
        """A resize by the user: from now on the ghost saves its own size."""
        self._ghost_resized = True
        super().apply_resize(target_w, target_h)

    def get_record_identity(self) -> Dict[str, Any]:
        """Identity the serializer writes instead of ``GhostNode``.

        A ghost is a rendering of an absent class, not a class of its
        own; writing its own name into the file would make the loss
        permanent on the first re-save.
        """
        identity: Dict[str, Any] = {"class": self.ghost_class}
        if self.ghost_suite:
            identity["suite"] = self.ghost_suite
        identity["version"] = self.ghost_version
        identity["state_api"] = self.ghost_state_api
        return identity

    def get_state(self) -> Dict[str, Any]:
        """Re-emit the original record, refreshed only where the user can
        legitimately have changed it.

        Everything the missing class owned — widget data, dataflow
        metadata, ports, anything unrecognised — comes back byte-identical.
        Position, size and minimised state are the ghost's own, so they
        are read from the live item; an untouched ghost still round-trips
        unchanged.
        """
        state = copy.deepcopy(self._ghost_state)
        try:
            state["pos"] = (self.pos().x(), self.pos().y())
            # The scene lays a ghost out to its own (smaller) body, so its
            # live size is the saved one only once the user resized it.
            if getattr(self, "_ghost_resized", False) or "width" not in state:
                state["width"] = self._width
                state["height"] = self._total_height
            state["minimized"] = bool(self.is_minimized)
            if self.ports_collapsed or "ports_collapsed" in state:
                state["ports_collapsed"] = bool(self.ports_collapsed)
        except Exception as exc:
            log.debug("Ghost geometry refresh skipped: %s", exc)
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        """Restore as a ghost.

        Reached when a ghost is re-restored (undo, duplicate); ``adopt``
        is the normal entry point, so keep the recorded identity and just
        take the new payload.
        """
        self.adopt(
            self.ghost_class or state.get("title", "Unknown"),
            state,
            suite=self.ghost_suite,
            version=self.ghost_version,
            state_api=self.ghost_state_api,
            note=self._ghost_note,
        )

    # ------------------------------------------------------------------
    # Evaluation
    # ------------------------------------------------------------------

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """A ghost has no logic.  DISABLED keeps it out of evaluation."""
        return {}

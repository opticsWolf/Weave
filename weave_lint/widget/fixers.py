#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

weave_lint.widget.fixers — auto-fixers and --explain docs for the widget rules.

Only mechanical, always-safe rewrites are auto-fixable. The CLI re-parses
the result to guarantee the edit kept the file valid before it is written.
"""
from __future__ import annotations

import re
from typing import Callable

from .model import CITE_RE


def _fix_wvw602(source: str) -> tuple[str, int]:
    """Strip leftover `[cite: N]` authoring artifacts (TODO/FIXME are left
    alone — removing real reminders would be unsafe)."""
    n = len(re.findall(r"\[cite:\s*\d+\]", source))
    if n == 0:
        return source, 0
    return CITE_RE.sub("", source), n


FIXERS: dict[str, Callable[[str], tuple[str, int]]] = {
    "WVW602": _fix_wvw602,   # [cite: N] authoring artifacts
}


RULE_DOCS: dict[str, str] = {
    "WVW101": "The mirror resolver (§12.1) searches: class __mirror__, the "
              "custom registry, built-in types, then auto-synthesis from a "
              "USER Qt property. A custom widget that hits none of those "
              "cannot be mirrored into a dock panel. Either subclass "
              "CompositeValueWidget or declare a __mirror__.",
    "WVW102": "Qt widgets take `parent` as their first constructor argument; "
              "the mirror clone factory and node-body parenting both rely on "
              "it. Keep `def __init__(self, parent=None, ...)`.",
    "WVW103": "super().__init__() builds the QWidget half of the object — "
              "layouts, the focus proxy, and (for CompositeValueWidget) the "
              "suppression flag. Running widget code before it touches "
              "half-initialised state. A `raise` guard clause may precede it.",
    "WVW104": "A widget that accepts `parent` but drops it on the floor is "
              "created unparented; it can leak or render in the wrong window. "
              "Forward it: super().__init__(parent).",
    "WVW201": "CompositeValueWidget._read raises NotImplementedError. A "
              "subclass that never implements it crashes the first time the "
              "mirror engine reads the widget's value.",
    "WVW202": "CompositeValueWidget._write raises NotImplementedError. Without "
              "it, every programmatic value write (restore, upstream push) "
              "crashes.",
    "WVW203": "A CompositeValueWidget must route its inner widgets' native "
              "change signals to self._notify_value_changed (directly or via "
              "an intermediate slot). Skip it and user edits never reach the "
              "mirror — the widget looks dead. Read-only widgets that wire no "
              "inner signals at all are exempt.",
    "WVW204": "Overriding set_value() instead of _write() bypasses the base "
              "class's dedup and inner-signal blocking, reopening the feedback "
              "loops the base exists to prevent. Dodging the scalar `==` check "
              "for ndarray/DataFrame values used to be the one defensible "
              "reason; _values_equal() now covers it in one line, so the copy "
              "buys nothing. Relaxed still downgrades this to info.",
    "WVW205": "set_value() blocks the signals of every widget returned by "
              "_internal_signal_sources() before calling _write(). An inner "
              "widget wired straight to _notify_value_changed but absent from "
              "that list will re-fire during a programmatic write and emit "
              "value_changed twice.",
    "WVW206": "_read / _write / _internal_signal_sources are called *by* "
              "set_value(); calling set_value() back from inside one of them "
              "risks unbounded recursion. Mutate the inner widgets directly.",
    "WVW207": "value_changed and the USER `value` Property are defined once on "
              "CompositeValueWidget. Re-declaring either on a subclass shadows "
              "the canonical version the mirror engine binds to.",
    "WVW301": "resolve_mirror_contract() looks up cls.__dict__['__mirror__'] "
              "and walks the MRO. A module-level __mirror__ is invisible to "
              "it, so the manager falls through to a generic clone — the "
              "widget loses its custom mirroring. Move it inside the class.",
    "WVW302": "The clone lambda runs `WidgetClass(arg=src._foo)`. If `_foo` is "
              "never stored on self in __init__, the attribute access raises "
              "AttributeError and MirrorManagerMixin silently substitutes a "
              "vanilla widget. Store every constructor arg on self.",
    "WVW303": "A CompositeValueWidget already exposes a USER `value` property "
              "that the resolver's auto-synthesis path picks up. Adding "
              "explicit read_value/write_value/value_signal to its __mirror__ "
              "creates a second, competing value path. Declare `clone` only.",
    "WVW304": "Without a `clone` factory the panel system has no way to "
              "construct the docked copy of the widget and falls back to a "
              "generic placeholder. Every __mirror__ needs at least `clone`.",
    "WVW305": "The resolver invokes the clone factory as clone(src, builder) — "
              "two positional arguments. A one-arg lambda raises TypeError at "
              "clone time. Use `lambda src, _b: ...`.",
    "WVW306": "value_signal / action_signal / display_properties name Qt "
              "signals by string. A name with no matching `Signal(...)` class "
              "attribute means the mirror binding silently never connects — "
              "usually a typo.",
    "WVW307": "Each display_properties entry must be a (property_name, "
              "signal_name) 2-tuple so the mirror knows which property to read "
              "and which signal announces its change.",
    "WVW308": "A __mirror__ value_signal that the widget never emits means the "
              "mirror is bound to a signal that never fires — the docked copy "
              "never observes a value change. Emit it from your setter.",
    "WVW310": "The mirror resolves a display property the Qt way: reader "
              "name() or isName(), writer setName() (first letter "
              "capitalised, nothing else changed), else a Qt Property of "
              "that name. An unresolved pair is skipped with only a debug "
              "log. Name it in camelCase (libraryPath with libraryPath() / "
              "setLibraryPath(), forwarding to set_library_path()) or drop "
              "it if the value payload already carries the state.",
    "WVW311": "sync_selection needs selectionModel(), view_state_sync "
              "'expanded'/'collapsed' need expanded/collapsed signals plus "
              "expand()/collapse()/model(), the scroll-bar states need "
              "horizontalScrollBar()/verticalScrollBar() and "
              "'headerDataChanged' needs horizontalHeader(). A composite "
              "that wraps a view must forward them to it, or the mirror "
              "finds nothing to wire.",
    "WVW312": "Selection sync connects to the selection models current when "
              "the mirror is wired; setModel() after construction gives the "
              "view a new one and sync stops. Refill the model in place "
              "(beginResetModel/endResetModel) instead of swapping it.",
    "WVW401": "An action widget's __mirror__ needs action_signal (typically "
              "\"clicked\") so the dock mirror can forward clicks back to the "
              "source. value_signal alone mirrors the label but drops the "
              "click (§18.9).",
    "WVW402": "ACTION policy is contract-driven: declare default_policy=ACTION "
              "in the widget's __mirror__ (action_signal only wires mirror "
              "click-forwarding and plays no part in policy resolution). The "
              "contract's default_policy applies only when register_widget "
              "receives neither policy= nor role= — a caller-supplied data "
              "role (INTERNAL, BIDIRECTIONAL, INPUT, OUTPUT) forces DEFAULT "
              "because it marks the widget as graph state. A button contract "
              "without default_policy=ACTION resolves to DEFAULT, and a label "
              "change can be misread as a value write that cancels a running "
              "worker.",
    "WVW403": "QPushButton emits no signal on enable/disable. To mirror the "
              "`enabled` property a custom action widget must override "
              "changeEvent() and emit its paired signal on "
              "QEvent.Type.EnabledChange — otherwise setEnabled() never "
              "reaches the dock mirror.",
    "WVW501": "Separators, dividers and headers carry no value and fire no "
              "actions. A decorative __mirror__ that declares read_value / "
              "write_value / value_signal / action_signal makes the framework "
              "treat scenery as stateful. Declare `clone` only (§14).",
    "WVW502": "WidgetCore's ContainerTransparencyFilter forces `border: none` "
              "on QFrames in the node body so the body shows through. A "
              "decorative QFrame must opt out with "
              "setProperty('opaque_bg', True) or it renders borderless and "
              "invisible.",
    "WVW601": "Registering with StyleManager (or any similar registry) without "
              "a matching unregister(self) in cleanup() leaves the widget "
              "pinned for theme callbacks for the rest of the process. Mirror "
              "every register() with an unregister().",
    "WVW602": "Leftover `[cite: N]` / TODO / FIXME authoring artifacts. The "
              "[cite:] form is auto-strippable with --fix; TODO/FIXME are left "
              "for you to triage.",
    "WVW603": "A bare print() in widget code writes to stdout in production. "
              "Use the framework logger (get_logger) instead — it is "
              "level-controlled and routed.",
    "WVW801": "A labelled SyncButton / SyncToolButton collapses to its icon "
              "when its row gets too narrow, so a node can be dragged "
              "narrower than its labels (§13.1). A button with no icon has "
              "nothing to collapse to: it keeps its label's width, and so do "
              "its row and the node or pane around it. Pass initial_icon=, "
              "add the label to the button's SEMANTIC_CATEGORIES, or opt out "
              "with collapsible=False.",
    "WVW802": "A plain QSplitter's grip follows no theme (a stylesheet "
              "freezes it at Qt's default grey) and it cannot restack when "
              "its panes get cramped. WeaveSplitter "
              "(weave.widgets.weave_splitter) paints its grip from the live "
              "palette and restacks with restack=True (§14.1). Standalone "
              "tools that deliberately import nothing from Weave can noqa it.",
    "WVW803": "A node is born at its content's minimum, so every restacking "
              "splitter in it starts out cramped. A side-by-side one stacks "
              "and the node grows taller, which is the point; a stacked "
              "(vertical) one turns side by side and makes the node wide and "
              "short. bounded_only=True restacks only where the space is set "
              "from outside, inside a scroll area's viewport such as a dock "
              "pane (§14.1).",
}

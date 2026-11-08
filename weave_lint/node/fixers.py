#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

weave_lint.node.fixers — auto-fixers and --explain docs for the node rules.

Only mechanical, unambiguous rewrites are auto-fixable. Each fixer takes the
source text and returns (new_text, n_fixes). The CLI re-parses the result to
guarantee the edit kept the file valid before it is written back.
"""
from __future__ import annotations

import ast
import re
from typing import Callable

from .model import dotted_name, last_segment, str_const

_ANNOTATION_FIX = {
    "node_class": "ClassVar[str]",
    "node_subclass": "ClassVar[str]",
    "node_name": "ClassVar[Optional[str]]",
    "node_description": "ClassVar[Optional[str]]",
    "node_tags": "ClassVar[Optional[List[str]]]",
    "node_icon": "ClassVar[Optional[str]]",
    "vertical_size_policy": "ClassVar[VerticalSizePolicy]",
}


def _fix_wv104(source: str) -> tuple[str, int]:
    """Rewrite ClassVar metadata annotations to the documented Optional[...] form."""
    try:
        tree = ast.parse(source)
    except SyntaxError:
        return source, 0
    edits: list[tuple[int, int, int, str]] = []  # (lineno, col, end_col, new)
    for node in ast.walk(tree):
        if not isinstance(node, ast.ClassDef):
            continue
        for stmt in node.body:
            if isinstance(stmt, ast.AnnAssign) and isinstance(stmt.target, ast.Name):
                want = _ANNOTATION_FIX.get(stmt.target.id)
                if not want or stmt.annotation is None:
                    continue
                end_col = stmt.annotation.end_col_offset
                if end_col is None:
                    continue
                cur = ast.unparse(stmt.annotation)
                if cur.replace(" ", "") != want.replace(" ", ""):
                    edits.append((stmt.annotation.lineno,
                                  stmt.annotation.col_offset,
                                  end_col, want))
    if not edits:
        return source, 0
    lines = source.splitlines(keepends=True)
    # apply per line, right-to-left so columns stay valid
    by_line: dict[int, list[tuple[int, int, str]]] = {}
    for ln, col, end, new in edits:
        by_line.setdefault(ln, []).append((col, end, new))
    for ln, spans in by_line.items():
        line = lines[ln - 1]
        for col, end, new in sorted(spans, reverse=True):
            line = line[:col] + new + line[end:]
        lines[ln - 1] = line
    return "".join(lines), len(edits)


def _fix_wv801(source: str) -> tuple[str, int]:
    """Strip leftover `[cite: N]` authoring artifacts (TODO/FIXME are left alone —
    removing real reminders would be unsafe)."""
    n = len(re.findall(r"\[cite:\s*\d+\]", source))
    if n == 0:
        return source, 0
    # also clean a doubled space left behind by the removal
    cleaned = re.sub(r" *\[cite:\s*\d+\]", "", source)
    return cleaned, n


def _fix_wv702(source: str) -> tuple[str, int]:
    """Delete redundant `set_dirty('port_removed')` statements — the rulebook
    states cache invalidation after remove_ports() is automatic, so the call is
    a guaranteed no-op. Only standalone single-line statements are removed (a
    trailing comment on the same line is removed with them)."""
    try:
        tree = ast.parse(source)
    except SyntaxError:
        return source, 0
    lines = source.splitlines()
    drop: set[int] = set()
    for node in ast.walk(tree):
        if not (isinstance(node, ast.Expr) and isinstance(node.value, ast.Call)):
            continue
        call = node.value
        if last_segment(dotted_name(call.func)) != "set_dirty" or not call.args:
            continue
        if str_const(call.args[0]) != "port_removed":
            continue
        if node.lineno != getattr(node, "end_lineno", node.lineno):
            continue  # multi-line — leave it alone
        if not (1 <= node.lineno <= len(lines)):
            continue
        line = lines[node.lineno - 1]
        before = line[:node.col_offset]
        after = line[getattr(node, "end_col_offset", len(line)):]
        # standalone iff only indentation precedes it and only blank / a
        # comment follows it on the same physical line
        if before.strip() == "" and (after.strip() == "" or
                                     after.lstrip().startswith("#")):
            drop.add(node.lineno)
    if not drop:
        return source, 0
    kept = [ln for i, ln in enumerate(source.splitlines(keepends=True), 1)
            if i not in drop]
    return "".join(kept), len(drop)


# Only mechanical, always-safe rewrites are auto-fixable. We deliberately keep
# this set small — a linter must never silently rewrite semantic structure.
FIXERS: dict[str, Callable[[str], tuple[str, int]]] = {
    "WV104": _fix_wv104,   # ClassVar annotation form
    "WV702": _fix_wv702,   # redundant set_dirty('port_removed')
    "WV801": _fix_wv801,   # [cite: N] authoring artifacts
}


# Short rationale per rule: the failure mode it prevents and the fix pattern.
# Rules absent here fall back to their catalog row + emit-message wording.
RULE_DOCS: dict[str, str] = {
    "WV520": "node_version and node_state_api are compared as integers by "
             "the loader, so a string or an expression matches nothing. A "
             "class that overrides get_state()/restore_state() owns a state "
             "shape the framework cannot derive, so it must declare "
             "node_state_api itself. A bumped api needs migrate_state() for "
             "older files to travel through, and node_supersedes must not "
             "name a class that is still registered — that would hand its "
             "saved graphs to a different node.",
    "WV521": "The rule that actually protects users: the persisted-state "
             "shape changed but the compatibility number did not, so every "
             "saved graph restores the old shape into the new class. Compares "
             "against weave_lint/node_state_manifest.json — commit it, and "
             "regenerate it with --write-state-manifest as part of the change "
             "that bumps a version. Heuristic on the ~1/5 of nodes with a "
             "custom get_state(): any real edit there counts as a shape "
             "change, because no static analysis can diff what it stores. "
             "A bound widget that changes its MirrorContract payload "
             "(read_value / write_value / default_datatype) fires here too, "
             "on every node that binds it: the widget has no version number "
             "of its own, and the node is the thing carrying one.",
    "WV522": "A class recorded in the manifest no longer exists, so every "
             "saved graph containing it loads a missing-node placeholder. If "
             "it was replaced, node_supersedes on the replacement turns the "
             "disappearance into a rename — and this is the only moment "
             "anyone will think of it.",
    "WV101": "Only @register_node classes are discoverable by the node graph. "
             "An undecorated concrete node silently never appears in the "
             "palette. Fix: decorate the class. (Abstract base classes that "
             "other nodes subclass are exempt.)",
    "WV102": "Every node must ultimately derive from exactly one of "
             "ActiveNode / ManualNode / ThreadedNode / ThreadedManualNode — "
             "they provide incompatible evaluation machinery. Deriving from a "
             "project-local base that itself resolves to one of these is fine.",
    "WV103": "node_class … vertical_size_policy drive palette grouping, search "
             "and layout. Missing metadata yields an unsearchable, mis-sized "
             "node. Inherited metadata counts.",
    "WV104": "The documented annotation forms keep the metadata block "
             "consistent and tooling-friendly. Auto-fixable with --fix.",
    "WV111": "super().__init__() wires up ports, the proxy and signals; running "
             "any node code before it touches half-initialised state. It must "
             "be the very first statement.",
    "WV112": "WidgetCore needs a back-reference to its node to route port "
             "values; without set_node(self) the widgets are inert.",
    "WV113": "set_content_widget() mounts the WidgetCore into the node body — "
             "skip it and the node renders empty.",
    "WV114": "patch_proxy() finalises the QGraphicsProxyWidget embedding. Note "
             "this is strict-only: some reference nodes deliberately omit it "
             "(see the FIX 3 comment in the pyqtgraph node).",
    "WV115": "refresh_widget_palettes() applies the active theme to freshly "
             "built widgets; without it new nodes ignore the current theme "
             "until the next theme switch.",
    "WV116": "The initial on_ui_change() performs the first structural sync so "
             "the graph sees the node's ports. Without it the node may not "
             "evaluate until the first manual UI change.",
    "WV117": "WidgetCore already binds widget value_changed / port_value_written "
             "signals. Wiring them again causes double updates and feedback "
             "loops. Just register the widget and let WidgetCore bind it.",
    "WV118": "QLineEdit/QTextEdit emit on every keystroke; without a "
             "debounced(...) policy each character triggers a graph "
             "evaluation. Fix: policy=debounced(300).",
    "WV119": "DISPLAY widgets are cosmetic — never persisted, never evaluated. "
             "A non-transient policy makes the framework treat a display as "
             "stateful. Leave it default, or STREAM_ONLY for streamed values.",
    "WV120": "The construction recipe is `def __init__(self, ..., **kwargs)` "
             "forwarding to `super().__init__(..., **kwargs)`. Dropping kwargs "
             "breaks deserialisation and future base-class parameters.",
    "WV201": "INTERNAL widgets are auto-gathered into compute()'s inputs; also "
             "calling add_input() for the same name creates a duplicate, "
             "conflicting port. Remove the add_input().",
    "WV202": "A widget registered INPUT/BIDIRECTIONAL is meant to back a graph "
             "port — without the matching add_input() the port never exists "
             "and upstream connections cannot be made.",
    "WV203": "DISPLAY widgets are never persisted and never reach compute(); "
             "backing a graph *input* with one means the input value is "
             "silently dropped. (Sharing a name with an output is fine.)",
    "WV204": "Datatypes must be lowercase registry identifiers so ports "
             "type-check at connection time. Unknown identifiers connect to "
             "anything or nothing.",
    "WV205": "Two ports with the same name on the same side collide; the "
             "second silently shadows the first. Branch-exclusive declarations "
             "in dynamic nodes are not duplicates.",
    "WV206": "A datatype that is neither builtin nor registered via "
             "PortRegistry.register() anywhere in the project will not "
             "type-check. Register custom types in plugin init (§16.3).",
    "WV301": "compute() runs on a worker thread. Touching Qt widgets or "
             "WidgetCore from it is a data race that crashes unpredictably. "
             "Read everything from the `inputs` dict; push UI updates via "
             "signals or on_evaluate_finished().",
    "WV302": "The evaluator maps compute()'s return dict onto output ports by "
             "key. Returning a non-dict (or bare return) means downstream "
             "nodes receive nothing.",
    "WV303": "Long compute() loops should poll is_compute_cancelled() at chunk "
             "boundaries so the node stops promptly when inputs change or the "
             "graph is torn down.",
    "WV304": "A return-dict key that is not a declared output port is dropped "
             "silently — almost always a typo. Make the key match an "
             "add_output() name.",
    "WV311": "on_upstream_stream() must hand ports it does not itself handle to "
             "super().on_upstream_stream(), or streamed values for those ports "
             "vanish.",
    "WV312": "on_pulse() overrides must call super().on_pulse(); ManualNode "
             "relies on the base implementation to auto-trigger execute().",
    "WV321": "emit_stream() with a name that is not a declared output port or "
             "registered widget streams the value into the void — usually a "
             "typo in the port name.",
    "WV322": "A widget registered STREAM_ONLY only ever updates via "
             "emit_stream(). If the node never emits that name the widget is "
             "permanently dead. Emit it, or use a different policy.",
    "WV401": "Calling setText() directly on a DISPLAY widget bypasses "
             "WidgetCore, so dock mirrors and persistence desync. Use "
             "push_display('name', value) instead.",
    "WV402": "apply_port_value() on an action/button widget is interpreted as a "
             "value write and can cancel the running worker. Use "
             "btn.set_label(...) / btn.setEnabled(...) directly.",
    "WV403": "user_edit=True tells the framework a write came from the human, "
             "polluting undo history and triggering eval. It is framework-"
             "internal — never pass it from node code.",
    "WV501": "on_evaluate_finished() must call super() first; the base "
             "implementation refreshes cached values that your override then "
             "reads.",
    "WV502": "super().cleanup() must be the LAST statement — it detaches "
             "signals and the proxy. Code after it runs against a half-"
             "destroyed node and can segfault.",
    "WV503": "A threaded node's cleanup() should cancel_compute() before "
             "super().cleanup() so no worker thread is still running as the "
             "node is torn down.",
    "WV504": "Threaded nodes own a worker thread and signal connections; "
             "without a cleanup() those leak. An inherited cleanup() counts.",
    "WV505": "restore_state() must wrap value restoration in "
             "`with self._widget_core.suppress_signals():` — otherwise each "
             "restored value triggers eval and writes false undo history.",
    "WV506": "Overriding get_state() without restore_state() means the node's "
             "dynamic structure is saved but never rebuilt on load.",
    "WV507": "A custom signal connected but never disconnected in cleanup() "
             "leaves a cross-thread callback that can fire into a half-"
             "destroyed node. Mirror every connect() with a disconnect().",
    "WV511": "set_state(NodeState.COMPUTING) is driven by ThreadedNode "
             "internals. Setting it by hand desyncs the evaluator's state "
             "machine.",
    "WV512": "An on_ui_change() override must call super().on_ui_change() or "
             "the graph is never marked dirty and the node stops re-"
             "evaluating.",
    "WV513": "Imperative setVisible() in on_ui_change() fights the framework's "
             "layout pass. Declare visibility once with bind_visibility() in "
             "__init__.",
    "WV514": "bind_visibility() referencing a port name that was never "
             "registered silently does nothing — usually a typo.",
    "WV601": "MirrorContract must be a class attribute; a module-level "
             "__mirror__ is never found by the mirror resolver, so the widget "
             "will not mirror into docks.",
    "WV602": "A CompositeValueWidget must connect its inner widgets' signals to "
             "self._notify_value_changed, or the composite never reports value "
             "changes and looks dead.",
    "WV603": "Declaring both an explicit read_value/write_value contract and a "
             "USER Qt property gives the resolver two competing value paths. "
             "Pick one (strict-only — a reference widget intentionally does "
             "both).",
    "WV604": "A decorative widget (separator, divider) should declare only "
             "`clone` in its __mirror__; value/action keys make the framework "
             "treat scenery as stateful.",
    "WV701": "remove_ports() takes a list. Passing a bare string iterates it "
             "character-by-character and throws. Use remove_ports(['name']).",
    "WV702": "Cache invalidation after remove_ports() is automatic; an explicit "
             "set_dirty('port_removed') is a guaranteed no-op. Auto-removable "
             "with --fix.",
    "WV801": "Leftover `[cite: N]` / TODO / FIXME authoring artifacts. The "
             "[cite:] form is auto-strippable with --fix; TODO/FIXME are left "
             "for you to triage.",
    "WV802": "Bare print() in library code is synchronous console I/O (slow "
             "on Windows, per-frame in hot paths) and bypasses the logging "
             "config. Use a logger, or a _DEBUG-gated _dbg helper. Exempt: "
             "__main__ self-tests and debug-helper function bodies.",
    "WV803": "_dbg(f\"…\") builds its f-string (and runs any calls inside it) "
             "even when _DEBUG is off. On hot paths wrap the call in "
             "`if _DEBUG:` so the formatting is skipped. Heuristic; INFO-only.",
    "WV901": "A lower layer (engine/node/themes/widgetcore/registry) imports "
             "weave.canvas at module level — that couples the layers into an "
             "import cycle. Relocate the shared piece down to a neutral module, "
             "or use a function-level / TYPE_CHECKING import for a genuine "
             "runtime call-up (those are not flagged).",
    "WV902": "A @register_node class lives under a suite's 'widgets/' or "
             "'functions/' folder. Discovery only scans flat library/plugin "
             "modules and 'nodes/' subpackages, so a node placed elsewhere "
             "never registers and silently disappears from the palette. Move "
             "the class into the suite's 'nodes/' package.",
    "WV207": "A squeezed node elides each port label to the first "
             "label_min_chars characters of its name (6 by default, §4.3). "
             "Two ports on one side whose names share those characters then "
             "read the same, and only the tooltip tells them apart. Make "
             "them differ early ('min_wavelength' / 'max_wavelength', not "
             "'wavelength_min' / 'wavelength_max'). Only co-reachable "
             "declarations are compared.",
    "WV605": "A labelled SyncButton / SyncToolButton collapses to its icon "
             "when its row gets too narrow, so a node can be dragged "
             "narrower than its labels (§13.1). A button with no icon has "
             "nothing to collapse to: it keeps its label's width, and so do "
             "its row and the node or pane around it. Pass initial_icon=, "
             "add the label to the button's SEMANTIC_CATEGORIES, or opt out "
             "with collapsible=False.",
    "WV606": "A plain QSplitter's grip follows no theme (a stylesheet "
             "freezes it at Qt's default grey) and it cannot restack when "
             "its panes get cramped. WeaveSplitter "
             "(weave.widgets.weave_splitter) paints its grip from the live "
             "palette and restacks with restack=True (§14.1). Standalone "
             "tools that deliberately import nothing from Weave can noqa it.",
    "WV607": "A node is born at its content's minimum, so every restacking "
             "splitter in it starts out cramped. A side-by-side one stacks "
             "and the node grows taller, which is the point; a stacked "
             "(vertical) one turns side by side and makes the node wide and "
             "short. bounded_only=True restacks only where the space is set "
             "from outside, inside a scroll area's viewport such as a dock "
             "pane (§14.1).",
}

# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The toolkit-free front end agrees with the Qt one (P3, GPUI groundwork).

``rust/crates/weave-view`` builds node forms from control-schema rows and
new groups' specs without Qt, for a GPUI shell. These tests hold it to
what Weave's Qt side does with the same input:

* every bundled node's control rows: each Qt widget
  ``weave.widgetcore.spec_render`` builds (range, step, decimals, items,
  caption, tooltip, initial value, enabled) is the field ``weave-view``
  makes, and both read the same ``show_when`` rules;
* group specs: ``weave.group.model.build_spec`` and ``weave-view``'s give
  the same dict for the same members -- layout tree, pane sizes, title,
  offsets, exposed ports -- over seeded random arrangements.
"""
from __future__ import annotations

import json
import os
import random
import re

import pytest

weave_rs = pytest.importorskip("weave_rs")
if not hasattr(weave_rs, "view_form"):
    pytest.skip("weave_rs without weave-view", allow_module_level=True)


# ── forms ────────────────────────────────────────────────────────────────

@pytest.fixture(scope="module")
def qapp():
    pytest.importorskip("PySide6.QtWidgets", reason="Qt required")
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


@pytest.fixture(scope="module")
def bundled_rows(qapp):
    """Every bundled declaration's rows, by kind (Weave's own suites)."""
    from weave.spec.declaration import load_bundled, registered_classes, registered_declarations
    load_bundled()
    registry = {name: cls for name, cls in registered_classes().items()
                if cls.__module__.startswith(("weave.library.", "weave.plugins."))}
    decls = [d for d in registered_declarations(registry) if "error" not in d]
    decls += json.loads(weave_rs.native_declarations())
    return {d["kind"]: d.get("controls", []) for d in decls}


def _qt_record(row):
    """What spec_render builds for *row*, as weave-view's render_json writes it."""
    from weave.widgetcore.spec_render import create_row_widget, row_caption
    widget = create_row_widget(row)
    kind = row.get("kind")
    out = {"kind": kind, "name": row.get("name"), "caption": row_caption(row), "tooltip": widget.toolTip()}
    if kind == "float":
        out.update(decimals=widget.decimals(), range=[widget.minimum(), widget.maximum()],
                   step=widget.singleStep(), suffix=widget.suffix(), value=widget.value())
    elif kind == "int":
        out.update(range=[widget.minimum(), widget.maximum()], step=widget.singleStep(),
                   suffix=widget.suffix(), value=widget.value())
    elif kind == "bool":
        out.update(text=widget.text(), value=widget.isChecked())
    elif kind == "choice":
        out.update(items=[[widget.itemText(i), widget.itemData(i)] for i in range(widget.count())],
                   value=widget.currentIndex())
    elif kind == "text" and row.get("multiline"):
        out.update(placeholder=widget.placeholderText(), multiline=True, value=widget.toPlainText())
    elif kind == "text":
        out.update(placeholder=widget.placeholderText(), value=widget.text())
    elif kind == "path":
        out.update(mode=widget._mode, filters=list(widget._filters),
                   placeholder=widget.line_edit.placeholderText(), value=widget.get_path())
        if hasattr(widget, "history"):        # PathHistoryPicker: a dropdown of recent paths
            out.update(history=widget.MAX_HISTORY, recent=widget.history())
    elif kind == "markdown":
        out.update(value=widget.get_source())
    elif kind == "display" and row.get("format") == "markdown":
        out.update(format="markdown", value=widget.get_source(), enabled=widget.isEnabled())
    elif kind == "code":
        out.update(language=widget.language(), value=widget.get_code())
    elif kind == "display" and row.get("format") in ("code", "diff"):
        out.update(format=widget.mode().replace("display", "code"), value=widget.get_code(),
                   enabled=widget.isEnabled())
        if widget.mode() == "display":
            out["language"] = widget.language()
    elif kind == "tree":
        from weave.widgetcore.adapter import generic_get
        out.update(options=widget.options(), checkable=widget.checkable(), value=generic_get(widget, None))
    elif kind == "table":
        from weave.widgetcore.adapter import generic_get
        out.update(columns=widget.columns(), editable=widget.editable(), value=generic_get(widget, None))
    elif kind == "list":
        from weave.widgetcore.adapter import generic_get
        out.update(placeholder=widget.placeholder(), editable=widget.editable(), value=generic_get(widget, None))
        if widget.mode():
            out["mode"] = widget.mode()
    elif kind == "permission_tree":
        from weave.widgetcore.adapter import generic_get
        out.update(scope=widget.scope(), value=generic_get(widget, None))
    elif kind == "display" and row.get("format") == "plot":
        # What the plot draws: each curve's (x, y) points.
        series = [[[float(v) for v in a] for a in c.getData()] if c.getData()[0] is not None else [[], []]
                  for c in widget.getPlotItem().listDataItems()]
        out.update(format="plot", series=series, enabled=widget.isEnabled())
    elif kind == "display" and row.get("format") == "table":
        from weave.widgetcore.adapter import generic_get
        from weave.widgets.table_source import RowsSource
        # The rows the view draws (the widget keeps its value as given, a
        # {"columns", "rows"} dict included), short rows padded as blanks.
        source = widget.source()
        value = ([list(r) + [None] * (source.cols - len(r)) for r in source._rows]
                 if isinstance(source, RowsSource) else generic_get(widget, None))
        out.update(format="table", columns=widget.columns(), value=value, enabled=widget.isEnabled())
    elif kind == "display":
        out.update(value=widget.text(), enabled=widget.isEnabled())
    elif kind == "progress":
        out.update(value=widget.value())
    elif kind == "action":
        out.update(text=widget.label(), enabled=widget.isEnabled())
    elif kind == "heading":
        out.update(text=re.sub(r"</?b>", "", widget.text()))
    widget.deleteLater()
    return out


def _close(a, b):
    if isinstance(a, float) or isinstance(b, float):
        return isinstance(a, (int, float)) and isinstance(b, (int, float)) and abs(a - b) <= 1e-9 * max(1, abs(a))
    if isinstance(a, list) and isinstance(b, list):
        return len(a) == len(b) and all(_close(x, y) for x, y in zip(a, b, strict=True))
    if isinstance(a, dict) and isinstance(b, dict):
        return a.keys() == b.keys() and all(_close(a[k], b[k]) for k in a)
    return a == b


def test_every_bundled_form_row_is_the_widget_qt_builds(bundled_rows):
    checked, mismatches = 0, []
    for kind, rows in sorted(bundled_rows.items()):
        # No Qt renderer for these: a dynamic marker, a probed widget with no kind.
        rows = [r for r in rows if r.get("kind") not in ("dynamic", "widget")]
        rust = json.loads(weave_rs.view_form(json.dumps(rows)))
        for row, made in zip(rows, rust, strict=True):
            qt = _qt_record(row)
            checked += 1
            if not _close(qt, made):
                diff = {k: (qt.get(k), made.get(k)) for k in set(qt) | set(made) if not _close(qt.get(k), made.get(k))}
                mismatches.append(f"{kind}.{row.get('name') or row.get('kind')}: {diff}")
    assert checked > 100, f"only {checked} rows: the bundled suites did not load"
    assert not mismatches, "\n".join(mismatches[:40])


def test_show_when_rules_are_read_the_same(bundled_rows):
    from weave.widgetcore.spec_render import visibility_rules
    ruled = 0
    for kind, rows in sorted(bundled_rows.items()):
        py = visibility_rules(rows)
        rust = {t: {json.dumps(v): n for v, n in m} for t, m in json.loads(weave_rs.view_form_rules(json.dumps(rows)))}
        assert {t: {json.dumps(v): n for v, n in m.items()} for t, m in py.items()} == rust, kind
        ruled += bool(py)
    assert ruled >= 1, "some bundled node hides rows"


def test_edge_rows_render_alike(qapp):
    rows = [
        {"kind": "float", "name": "f", "label": "F", "description": "tip", "default": 3.14159, "decimals": 2,
         "minimum": 0.0, "maximum": 3.0, "step": 0.5, "suffix": " mm"},
        {"kind": "float", "name": "g", "label": "", "default": None},
        {"kind": "int", "name": "i", "label": "I", "default": 99, "minimum": 0, "maximum": 10},
        {"kind": "choice", "name": "c", "label": "C", "default": 2,
         "options": [{"label": "one", "value": 1}, {"label": "two", "value": 2}], "option_pairs": [True, True]},
        {"kind": "choice", "name": "d", "label": "D", "default": "zzz",
         "options": [{"label": "x", "value": "x"}], "option_pairs": [False]},
        {"kind": "bool", "name": "b", "label": "B", "text": "on", "default": 1},
        {"kind": "text", "name": "t", "label": "T", "placeholder": "type", "default": None},
        {"kind": "display", "name": "s", "label": None, "default": 1e-05, "muted": False},
        {"kind": "display", "name": "s2", "label": None, "default": [1, "a", None]},
        {"kind": "progress", "name": "p", "label": "P", "default": 0.4567},
        {"kind": "action", "name": "go", "label": "Run", "enabled": False},
        {"kind": "heading", "text": "Section"},
        {"kind": "separator"},
    ]
    rust = json.loads(weave_rs.view_form(json.dumps(rows)))
    for row, made in zip(rows, rust, strict=True):
        qt = _qt_record(row)
        assert _close(qt, made), (row, qt, made)


def test_path_rows_render_alike(qapp):
    rows = [
        {"kind": "path", "name": "src", "label": "Source", "default": "a.csv", "mode": "save_file",
         "filters": ["CSV (*.csv)", "All files (*)"], "placeholder": "where"},
        {"kind": "path", "name": "dir", "label": "Folder", "mode": "folder", "default": None},
        {"kind": "path", "name": "f", "label": None},
    ]
    rust = json.loads(weave_rs.view_form(json.dumps(rows)))
    if "class" in rust[0]:
        pytest.skip("this weave_rs predates the path kind (rebuild it to compare)")
    for row, made in zip(rows, rust, strict=True):
        qt = _qt_record(row)
        assert _close(qt, made), (row, qt, made)


def test_markdown_rows_render_alike(qapp):
    rows = [
        {"kind": "markdown", "name": "notes", "label": "Notes", "default": "# Title\n\n*text*"},
        {"kind": "markdown", "name": "blank", "label": None, "default": None},
        {"kind": "display", "name": "report", "label": "Report", "role": "DISPLAY",
         "format": "markdown", "default": "**done**"},
        {"kind": "display", "name": "empty", "label": None, "role": "DISPLAY",
         "format": "markdown", "muted": True},
    ]
    rust = json.loads(weave_rs.view_form(json.dumps(rows)))
    if "class" in rust[0]:
        pytest.skip("this weave_rs predates the markdown kind (rebuild it to compare)")
    for row, made in zip(rows, rust, strict=True):
        qt = _qt_record(row)
        assert _close(qt, made), (row, qt, made)


def test_code_rows_render_alike(qapp):
    rows = [
        {"kind": "code", "name": "src", "label": "Source", "default": "x = 1", "language": "rust"},
        {"kind": "code", "name": "blank", "label": None, "default": None},
        {"kind": "display", "name": "listing", "label": "Listing", "role": "DISPLAY",
         "format": "code", "language": "json", "default": "{}"},
        {"kind": "display", "name": "changes", "label": None, "role": "DISPLAY",
         "format": "diff", "muted": True, "default": "-a\n+b"},
        {"kind": "display", "name": "empty", "label": None, "role": "DISPLAY", "format": "code"},
    ]
    rust = json.loads(weave_rs.view_form(json.dumps(rows)))
    if "class" in rust[0]:
        pytest.skip("this weave_rs predates the code kind (rebuild it to compare)")
    for row, made in zip(rows, rust, strict=True):
        qt = _qt_record(row)
        assert _close(qt, made), (row, qt, made)


def test_tree_and_table_rows_render_alike(qapp):
    tree = [{"label": "Files", "value": "files", "children": [
        {"label": "Write", "value": "write"}, {"label": "Edit", "value": "edit"}]},
        {"label": "Shell", "value": "sh"}]
    rows = [
        {"kind": "tree", "name": "pick", "label": "Pick", "options": tree, "default": "edit"},
        {"kind": "tree", "name": "lost", "label": None, "options": tree, "default": "gone"},
        {"kind": "tree", "name": "ticks", "label": "Tools", "options": tree, "checkable": True,
         "default": ["files"]},
        {"kind": "tree", "name": "some", "label": None, "options": tree, "checkable": True,
         "default": ["write", "sh"]},
        {"kind": "table", "name": "grid", "label": "Grid", "columns": ["a", "b"],
         "default": [[1, 2.5], ["x", True, None]]},
        {"kind": "table", "name": "fixed", "label": None, "columns": [], "editable": False, "default": []},
        {"kind": "display", "name": "result", "label": "Result", "role": "DISPLAY", "format": "table",
         "columns": ["a"], "default": [[1, "x"]]},
        {"kind": "display", "name": "own", "label": None, "role": "DISPLAY", "format": "table",
         "muted": True, "default": {"columns": ["p", "q"], "rows": [[1, 2]]}},
    ]
    rust = json.loads(weave_rs.view_form(json.dumps(rows)))
    if "class" in rust[0] or rust[0].get("kind") != "tree":
        pytest.skip("this weave_rs predates the tree and table kinds (rebuild it to compare)")
    for row, made in zip(rows, rust, strict=True):
        qt = _qt_record(row)
        assert _close(qt, made), (row, qt, made)


def test_plot_rows_render_alike(qapp):
    rows = [
        {"kind": "display", "name": "curves", "label": "Curves", "role": "DISPLAY", "format": "plot",
         "default": {"x": [0, 1, 2], "ys": [[1, 4, 9], [2, 3]]}},
        {"kind": "display", "name": "indexed", "label": None, "role": "DISPLAY", "format": "plot",
         "default": {"x": None, "ys": [[0.5, -1.5, 2.0]]}},
        {"kind": "display", "name": "bare", "label": None, "role": "DISPLAY", "format": "plot", "muted": True,
         "default": [5, 6.5]},
        {"kind": "display", "name": "none", "label": None, "role": "DISPLAY", "format": "plot"},
    ]
    rust = json.loads(weave_rs.view_form(json.dumps(rows)))
    if "class" in rust[0] or "series" not in rust[0]:
        pytest.skip("this weave_rs predates the plot format (rebuild it to compare)")
    for row, made in zip(rows, rust, strict=True):
        qt = _qt_record(row)
        assert _close(qt, made), (row, qt, made)


def test_list_rows_render_alike(qapp):
    rows = [
        {"kind": "list", "name": "dirs", "label": "Dirs", "placeholder": "a folder", "default": ["src", "inc"]},
        {"kind": "list", "name": "mixed", "label": None, "editable": False, "default": [1, 2.5, True, None]},
        {"kind": "list", "name": "one", "label": None, "default": "solo"},
        {"kind": "list", "name": "none", "label": None},
    ]
    rust = json.loads(weave_rs.view_form(json.dumps(rows)))
    if "class" in rust[0] or rust[0].get("kind") != "list":
        pytest.skip("this weave_rs predates the list kind (rebuild it to compare)")
    for row, made in zip(rows, rust, strict=True):
        qt = _qt_record(row)
        assert _close(qt, made), (row, qt, made)


def test_permission_tree_rows_render_alike(qapp):
    rules = [{"path": "D:\\w\\b", "mode": "read"}, {"path": "D:/w/a", "mode": "blocked"},
             {"path": "D:/w/c", "mode": "nonsense"}, {"mode": "read"}]
    rows = [
        {"kind": "permission_tree", "name": "modes", "label": "Access", "default": rules},
        {"kind": "permission_tree", "name": "empty", "label": None},
    ]
    rust = json.loads(weave_rs.view_form(json.dumps(rows)))
    if "class" in rust[0]:
        pytest.skip("this weave_rs predates the permission_tree kind (rebuild it to compare)")
    for row, made in zip(rows, rust, strict=True):
        qt = _qt_record(row)
        assert _close(qt, made), (row, qt, made)
    assert rust[0]["value"] == [{"path": "D:/w/a", "mode": "blocked"}, {"path": "D:/w/b", "mode": "read"}]


# ── group specs ──────────────────────────────────────────────────────────

def _arrangement(rng, n):
    """*n* members on a loose grid, some overlapping, with ports and wires."""
    members, uids = [], [f"m{i}" for i in range(n)]
    for i, uid in enumerate(uids):
        col, row = rng.randrange(4), rng.randrange(3)
        x = col * 220 + rng.choice([0, 0, 15.5, -40, 90])
        y = row * 160 + rng.choice([0, 0, 7.25, -30, 70])
        w, h = rng.choice([180, 200, 150.5]), rng.choice([100, 120, 87.5])
        ports = [[f"in{k}", False] for k in range(rng.randrange(3))]
        ports += [[f"out{k}", True] for k in range(rng.randrange(1, 3))]
        members.append({"uid": uid, "rect": [x, y, w, h], "title": rng.choice(["Node", "Wave", "", f"N{i}"]),
                        "ports": ports})
    wires = []
    for _ in range(rng.randrange(2 * n)):
        a, b = rng.choice(members), rng.choice(members + [{"uid": "outside", "ports": [["o", True], ["i", False]]}])
        outs = [p[0] for p in a["ports"] if p[1]]
        ins = [p[0] for p in b["ports"] if not p[1]]
        if a is not b and outs and ins:
            wires.append([a["uid"], rng.choice(outs), b["uid"], rng.choice(ins)])
    return members, wires


def test_group_specs_match_python_build_spec():
    from weave.group.model import PortRef, Wire, build_spec
    rng = random.Random(20261019)
    for case in range(300):
        members, wires = _arrangement(rng, rng.randrange(2, 8))
        py = build_spec({m["uid"]: tuple(m["rect"]) for m in members},
                        {m["uid"]: m["title"] for m in members},
                        {m["uid"]: [PortRef(m["uid"], p, o) for p, o in m["ports"]] for m in members},
                        [Wire(*w) for w in wires], uuid="g", header_color_index=3).to_dict()
        rust = json.loads(weave_rs.view_group_spec("g", json.dumps(members), json.dumps(wires), 3))
        assert _close(py, rust), f"case {case}: {members} {wires}\npython {py}\nrust   {rust}"

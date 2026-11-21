# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Node declarations and the control schema (manifest P1, plan R7).

* Every converted definition exports a declaration whose control schema
  holds kinds, order, separators, defaults, ranges and choices; the
  schema is complete (a row rebuilt from it gives the same row) and the
  Rust core reads it as Python wrote it (same state signature).
* ``spec_render`` builds the Qt form from the schema: the form a
  definition's node gets equals the form built from its exported rows
  alone, after JSON, and after a dynamic node reshapes.
* Every bundled node -- definitions and hand-written classes, probed --
  emits a declaration that lints clean (``weave-lint`` tier 1).
"""
from __future__ import annotations

import json
import os

import pytest

weave_rs = pytest.importorskip("weave_rs")
pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from weave.spec import declaration as D  # noqa: E402


@pytest.fixture(scope="module")
def qapp():
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


@pytest.fixture(scope="module")
def bundled(qapp):
    failed = D.load_bundled()
    assert set(failed) <= {"weave.plugins.polars.nodes.tableview"}, failed  # polars is optional
    # What the bundled suites register (other tests register classes of their own).
    # Silk is a submodule with its own manifest (test_declarations_plugins).
    return {name: cls for name, cls in D.registered_classes().items()
            if cls.__module__.startswith(("weave.library.", "weave.plugins."))
            and not cls.__module__.startswith("weave.plugins.silk.")}


@pytest.fixture(scope="module")
def definitions(bundled):
    defs = {name: cls.node_definition for name, cls in bundled.items()
            if getattr(cls, "node_definition", None) is not None}
    assert len(defs) >= 13
    return defs


# ── the declaration and its control schema ────────────────────────────

def test_a_declaration_holds_the_control_schema(definitions):
    decl = D.declare(definitions["MultiIntOutputNode"])
    assert decl["format"] == D.FORMAT and decl["source"] == "definition"
    assert decl["meta"]["name"] == "Multi Int" and decl["execution"] == "active"
    assert decl["structure"] == {"keys": ["count"], "dynamic": True}
    kinds = [c["kind"] for c in decl["controls"]]
    assert kinds == ["int", "separator", "dynamic"], "order, separators and the dynamic marker"
    count = decl["controls"][0]
    assert (count["role"], count["default"], count["minimum"], count["maximum"]) == \
        ("BIDIRECTIONAL", 2, 1, 32)

    slicer = D.declare(definitions["NumpyArraySlicerNode"])
    assert [c["kind"] for c in slicer["controls"]] == ["dynamic", "display"]
    from weave.spec.headless import instantiate
    import numpy as np
    from weave.engine.headless import HeadlessNode, connect
    node = instantiate(definitions["NumpyArraySlicerNode"])
    src = HeadlessNode(outputs=["o"])
    src.set_output("o", np.zeros((3, 4)))
    connect(src.output("o"), node.input("A"))
    node.evaluate()
    rows = D.form_schema(node.layout)
    mode = next(r for r in rows if r.get("name") == "mode_1")
    assert mode["kind"] == "choice" and [o["value"] for o in mode["options"]][1] == "Index"
    idx = next(r for r in rows if r.get("name") == "idx_1")
    assert idx["show_when"] == {"control": "mode_1", "values": ["Index"]}
    assert (idx["minimum"], idx["maximum"]) == (-4, 3), "ranges sized to the data"


def _all_rows(defn):
    from weave.spec.headless import instantiate
    rows = [(item, defn.static_layout()) for item in defn.controls]
    node = instantiate(defn)
    rows += [(item, node.layout) for item in node.layout.items]
    return rows


def test_the_schema_is_complete_and_json(definitions):
    from weave.spec.fields import Control
    for name, defn in definitions.items():
        for item, layout in _all_rows(defn):
            role = layout.role_of(item) if isinstance(item, Control) else None
            schema = D.control_schema(item, role)
            assert json.loads(json.dumps(schema)) == schema, (name, schema)
            again = D.control_schema(D.item_from_schema(schema), role)
            assert again == schema, f"{name}: a row rebuilt from its schema differs"


def test_a_path_control_round_trips_and_renders_as_a_picker(qapp):
    from weave.spec.fields import Path, Role
    from weave.widgetcore.adapter import generic_get
    from weave.widgetcore.spec_render import create_row_widget, update_widget
    from weave.widgets.path_picker import PathPickerWidget
    item = Path("source", "Source", default="a.csv", mode="save_file",
                filters=["CSV (*.csv)", "All files (*)"], placeholder="where to write")
    schema = D.control_schema(item, Role.INTERNAL)
    assert (schema["kind"], schema["mode"], schema["filters"], schema["placeholder"],
            schema["debounce_ms"]) == ("path", "save_file", ["CSV (*.csv)", "All files (*)"],
                                       "where to write", 300)
    assert json.loads(json.dumps(schema)) == schema
    assert D.control_schema(D.item_from_schema(schema), Role.INTERNAL) == schema
    assert "path" in D.VALUE_KINDS
    with pytest.raises(ValueError):
        Path("p", mode="anywhere")

    w = create_row_widget(schema)
    assert isinstance(w, PathPickerWidget)
    assert (w._mode, w._filters, w.get_path(), w.line_edit.placeholderText()) == \
        ("save_file", ["CSV (*.csv)", "All files (*)"], "a.csv", "where to write")
    assert generic_get(w, None) == "a.csv"
    assert update_widget(w, schema, dict(schema, placeholder="elsewhere"))
    assert w.line_edit.placeholderText() == "elsewhere"
    assert not update_widget(w, schema, dict(schema, mode="folder")), "a new dialog rebuilds"


def test_a_path_with_a_history_round_trips_and_renders_with_its_dropdown(qapp):
    from weave.spec.fields import Path, Role
    from weave.widgetcore.spec_render import create_row_widget, update_widget
    from weave.widgets.path_history_picker import PathHistoryPicker
    item = Path("source", "Source", mode="file", history=3)
    schema = D.control_schema(item, Role.INTERNAL)
    assert schema["history"] == 3
    assert D.control_schema(D.item_from_schema(schema), Role.INTERNAL) == schema
    assert "history" not in D.control_schema(Path("p"), Role.INTERNAL), "none kept: not written"
    for bad in (-1, True, 1.5):
        with pytest.raises(ValueError):
            Path("p", history=bad)

    w = create_row_widget(schema)
    assert isinstance(w, PathHistoryPicker) and w.MAX_HISTORY == 3
    assert not update_widget(w, schema, dict(schema, history=5)), "a new length rebuilds"


def test_path_histories_are_kept_newest_first_and_read_back_in_both_forms():
    from weave.spec.fields import (Path, Text, histories_from_state, history_keeps,
                                   remember_path)
    controls = {"a": Path("a", history=2), "plain": Path("plain"), "t": Text("t"),
                "b": Path("b", history=4)}
    keeps = history_keeps(controls)
    assert keeps == {"a": 2, "b": 4}
    assert remember_path([], "x", 2) == ["x"]
    assert remember_path(["x", "y"], "y", 2) == ["y", "x"], "moved to the front"
    assert remember_path(["x", "y"], "z", 2) == ["z", "x"], "the oldest goes"
    assert remember_path(["x"], "  ", 2) == ["x"], "a blank path is not remembered"
    # The dict form, with junk and an unknown control dropped and cut to length.
    state = {"path_history": {"a": ["1", "", 7, "2", "3"], "gone": ["x"], "b": "nope"}}
    assert histories_from_state(state, keeps) == {"a": ["1", "2"]}
    # The hand-written Excel nodes' plain list goes to the first history control.
    assert histories_from_state({"path_history": ["p", "q"]}, keeps) == {"a": ["p", "q"]}
    assert histories_from_state({"path_history": ["p"]}, {}) == {}
    assert histories_from_state({}, keeps) == {}


def test_a_multiline_text_control_round_trips_and_renders_as_a_text_box(qapp):
    from PySide6.QtWidgets import QLineEdit, QTextEdit
    from weave.spec.fields import Role, Text
    from weave.widgetcore.adapter import generic_get
    from weave.widgetcore.spec_render import create_row_widget, update_widget
    item = Text("notes", default="a\nb", placeholder="one per line", multiline=True)
    schema = D.control_schema(item, Role.INTERNAL)
    assert (schema["kind"], schema["multiline"], schema["placeholder"]) == ("text", True, "one per line")
    assert D.control_schema(D.item_from_schema(schema), Role.INTERNAL) == schema
    one_line = D.control_schema(Text("t"), Role.INTERNAL)
    assert "multiline" not in one_line, "a one-line field says nothing"

    w = create_row_widget(schema)
    assert isinstance(w, QTextEdit) and not w.acceptRichText()
    assert (w.toPlainText(), w.placeholderText()) == ("a\nb", "one per line")
    assert generic_get(w, None) == "a\nb"
    assert isinstance(create_row_widget(one_line), QLineEdit)
    assert update_widget(w, schema, dict(schema, placeholder="other"))
    assert w.placeholderText() == "other"
    assert not update_widget(w, schema, one_line), "a box becomes a line edit by a rebuild"


def test_markdown_controls_round_trip_and_render_as_markdown_widgets(qapp):
    from weave.spec.fields import Display, Markdown, Role
    from weave.widgetcore.adapter import generic_get
    from weave.widgetcore.spec_render import create_row_widget, update_widget
    from weave.widgets.markdown_widget import MarkdownWidget
    item = Markdown("notes", "Notes", default="# Title")
    schema = D.control_schema(item, Role.INTERNAL)
    assert (schema["kind"], schema["default"], schema["debounce_ms"]) == ("markdown", "# Title", 300)
    assert "markdown" in D.VALUE_KINDS
    assert D.control_schema(D.item_from_schema(json.loads(json.dumps(schema))), Role.INTERNAL) == schema
    w = create_row_widget(schema)
    assert isinstance(w, MarkdownWidget) and w._mode == "editor"
    assert generic_get(w, None) == "# Title"

    report = Display("report", "Report", format="markdown", default="**done**")
    schema = D.control_schema(report, Role.DISPLAY)
    assert schema["format"] == "markdown"
    assert D.control_schema(D.item_from_schema(schema), Role.DISPLAY) == schema
    w = create_row_widget(schema)
    assert isinstance(w, MarkdownWidget) and w._mode == "display" and w.isEnabled()
    assert w.get_source() == "**done**"
    plain = D.control_schema(Display("status"), Role.DISPLAY)
    assert "format" not in plain, "a plain display's schema is as before"
    assert not update_widget(w, schema, plain), "a label instead of a Markdown view rebuilds"
    with pytest.raises(ValueError):
        Display("d", format="html")


def test_the_markdown_nodes_declare_a_markdown_display_and_editor(qapp):
    from weave.library.markdown import MarkdownDisplayNode, MarkdownInputNode
    shown = {c["name"]: c for c in D.declare_class(MarkdownDisplayNode)["controls"] if c.get("name")}
    assert (shown["rendered_html"]["kind"], shown["rendered_html"]["format"]) == ("display", "markdown")
    edited = {c["name"]: c for c in D.declare_class(MarkdownInputNode)["controls"] if c.get("name")}
    assert (edited["internal_markdown"]["kind"], edited["internal_markdown"]["role"]) == \
        ("markdown", "INTERNAL")


def test_code_controls_round_trip_and_render_as_code_widgets(qapp):
    from weave.library.code.widgets.code_widget import CodeWidget
    from weave.spec.fields import Code, Display, Role
    from weave.widgetcore.adapter import generic_get
    from weave.widgetcore.spec_render import create_row_widget, update_widget
    item = Code("src", "Source", default="x = 1", language="rust")
    schema = D.control_schema(item, Role.INTERNAL)
    assert (schema["kind"], schema["language"], schema["debounce_ms"]) == ("code", "rust", 300)
    assert "code" in D.VALUE_KINDS
    assert D.control_schema(D.item_from_schema(json.loads(json.dumps(schema))), Role.INTERNAL) == schema
    w = create_row_widget(schema)
    assert isinstance(w, CodeWidget) and (w.mode(), w.language()) == ("editor", "rust")
    assert generic_get(w, None) == "x = 1"
    assert update_widget(w, schema, {**schema, "language": "json"}) and w.language() == "json"

    listing = D.control_schema(Display("listing", format="code", language="json", default="{}"), Role.DISPLAY)
    assert (listing["format"], listing["language"]) == ("code", "json")
    assert D.control_schema(D.item_from_schema(listing), Role.DISPLAY) == listing
    w = create_row_widget(listing)
    assert isinstance(w, CodeWidget) and w.mode() == "display" and w.isEnabled()
    assert w.get_code() == "{}"
    diff = D.control_schema(Display("changes", format="diff", language="rust", default="-a\n+b"),
                            Role.DISPLAY)
    assert (diff["format"], diff["language"]) == ("diff", "rust")
    assert D.control_schema(D.item_from_schema(diff), Role.DISPLAY) == diff
    w = create_row_widget(diff)
    assert isinstance(w, CodeWidget) and w.mode() == "diff" and w.get_diff_text() == "-a\n+b"
    assert w.language() == "rust"
    assert update_widget(w, diff, {**diff, "language": "json"}) and w.language() == "json"
    assert not update_widget(w, diff, listing), "a diff view and a listing are rebuilt"


def test_tree_and_table_controls_round_trip_and_render(qapp):
    from weave.spec.fields import Display, Role, Table, Tree
    from weave.widgets.table_display import TableDisplayWidget
    from weave.widgets.table_value import TableValueWidget
    from weave.widgets.tree_choice import TreeChoiceWidget
    from weave.widgetcore.adapter import generic_get, generic_set
    from weave.widgetcore.spec_render import create_row_widget, update_widget
    tree = Tree("tools", "Tools", options=[("Files", "files", [("Write", "write"), ("Edit", "edit")]),
                                           ("Shell", "sh")], checkable=True)
    schema = D.control_schema(tree, Role.INTERNAL)
    assert schema["kind"] == "tree" and schema["checkable"] is True
    assert schema["options"][0]["children"][1] == {"label": "Edit", "value": "edit"}
    assert "children" not in schema["options"][1]
    assert {"tree", "table"} <= set(D.VALUE_KINDS)
    assert D.control_schema(D.item_from_schema(json.loads(json.dumps(schema))), Role.INTERNAL) == schema
    w = create_row_widget(schema)
    assert isinstance(w, TreeChoiceWidget) and generic_get(w, None) == []
    generic_set(w, ["files"])
    assert generic_get(w, None) == ["files", "write", "edit"], "a ticked parent ticks its children"
    assert not update_widget(w, schema, {**schema, "checkable": False}), "a pick tree is rebuilt"

    table = Table("grid", "Grid", columns=("a", "b"), default=((1, 2.5),))
    schema = D.control_schema(table, Role.INTERNAL)
    assert (schema["kind"], schema["columns"], schema["editable"]) == ("table", ["a", "b"], True)
    assert D.control_schema(D.item_from_schema(json.loads(json.dumps(schema))), Role.INTERNAL) == schema
    w = create_row_widget(schema)
    assert isinstance(w, TableValueWidget) and generic_get(w, None) == [[1, 2.5]]
    assert w.columns() == ["a", "b"]

    shown = D.control_schema(Display("result", format="table", columns=("x",), default=[[1]]), Role.DISPLAY)
    assert (shown["format"], shown["columns"]) == ("table", ["x"])
    assert D.control_schema(D.item_from_schema(shown), Role.DISPLAY) == shown
    w = create_row_widget(shown)
    assert isinstance(w, TableDisplayWidget) and not w.editable() and w.columns() == ["x"]
    assert w.source().window(0, 5, 0, 5) == [["1"]]


def test_plot_displays_round_trip_and_render_as_plots(qapp):
    from weave.spec.fields import DISPLAY_FORMATS, Display, Role
    from weave.widgetcore.spec_render import create_row_widget
    assert "plot" in DISPLAY_FORMATS
    shown = D.control_schema(Display("curve", format="plot", default={"x": [0, 1], "ys": [[2, 3]]}),
                             Role.DISPLAY)
    assert shown["format"] == "plot" and shown["default"] == {"x": [0, 1], "ys": [[2, 3]]}
    assert D.control_schema(D.item_from_schema(json.loads(json.dumps(shown))), Role.DISPLAY) == shown
    w = create_row_widget(shown)
    assert type(w).__name__ == "ThemeAwarePlotWidget" and w.isEnabled()
    curves = w.getPlotItem().listDataItems()
    assert [[list(map(float, a)) for a in c.getData()] for c in curves] == [[[0.0, 1.0], [2.0, 3.0]]]


def test_list_controls_round_trip_and_render_as_text_lists(qapp):
    from weave.spec.fields import Role, TextList
    from weave.widgets.text_list import TextListWidget
    from weave.widgetcore.adapter import generic_get, generic_set
    from weave.widgetcore.spec_render import create_row_widget, update_widget
    item = TextList("dirs", "Dirs", default=("src", "include"), placeholder="a folder")
    schema = D.control_schema(item, Role.INTERNAL)
    assert (schema["kind"], schema["datatype"], schema["default"]) == ("list", "list", ["src", "include"])
    assert (schema["placeholder"], schema["editable"]) == ("a folder", True)
    assert "list" in D.VALUE_KINDS
    assert D.control_schema(D.item_from_schema(json.loads(json.dumps(schema))), Role.INTERNAL) == schema
    w = create_row_widget(schema)
    assert isinstance(w, TextListWidget) and generic_get(w, None) == ["src", "include"]
    w.entry.setText("lib")
    w.add_entry()
    w.list.setCurrentRow(2)
    w.move_current(-1)
    assert generic_get(w, None) == ["src", "lib", "include"]
    w.remove_current()
    assert generic_get(w, None) == ["src", "include"]
    generic_set(w, ["x"])
    assert generic_get(w, None) == ["x"]
    assert update_widget(w, schema, {**schema, "placeholder": "a path"}) and w.placeholder() == "a path"
    assert not update_widget(w, schema, {**schema, "editable": False}), "a read-only list is rebuilt"
    assert "mode" not in schema, "typed only"


def test_a_list_with_a_mode_adds_each_picked_path_once(qapp):
    from weave.spec.fields import Role, TextList
    from weave.widgetcore.adapter import generic_get
    from weave.widgetcore.spec_render import create_row_widget, update_widget
    with pytest.raises(ValueError, match="mode"):
        TextList("dirs", mode="save_file")
    schema = D.control_schema(TextList("dirs", "Dirs", mode="folder"), Role.INTERNAL)
    assert schema["mode"] == "folder"
    assert D.control_schema(D.item_from_schema(json.loads(json.dumps(schema))), Role.INTERNAL) == schema
    w = create_row_widget(schema)
    assert w.mode() == "folder" and [b.text() for b in w._buttons][-1] == "…"
    for picked in ("D:\\data\\a", "D:/data/b", "D:/data/a"):   # what the dialog hands back
        w.add_path(picked)
    assert generic_get(w, None) == ["D:/data/a", "D:/data/b"], "each once, with forward slashes"
    assert not update_widget(w, schema, {**schema, "mode": ""}), "the browse button is built once"


def test_code_nodes_declare_their_editor_and_readouts_in_their_language():
    from weave.engine.headless import HeadlessNode, connect
    from weave.library.code.nodes.code import CodeDiffNode, CodeDisplayNode, CodeInputNode
    from weave.spec.headless import instantiate

    def rows(defn, language=None):
        node = instantiate(defn)
        if language is not None:
            lang = HeadlessNode(outputs=["out"])
            lang.set_output("out", language)
            connect(lang.output("out"), node.input("language"))
            node.evaluate()
        return {r["name"]: r for r in D.form_schema(node.layout) if r.get("name")}

    for defn in (CodeDisplayNode, CodeInputNode, CodeDiffNode):
        decl = D.declare(defn)
        assert decl["controls"] == [] and decl["structure"] == {"keys": ["language"], "dynamic": True}
    code = rows(CodeDisplayNode)["rendered_code"]
    assert (code["kind"], code["format"], code["language"]) == ("display", "code", "python")
    diff = rows(CodeDiffNode, "json")["rendered_diff"]
    assert (diff["kind"], diff["format"], diff["language"]) == ("display", "diff", "json")
    edited = rows(CodeInputNode, "lib.rs")["internal_code"]
    assert (edited["kind"], edited["language"], edited["debounce_ms"]) == ("code", "rust", 100)


def test_the_rust_core_reads_the_declaration_as_python_wrote_it(definitions):
    for name, defn in definitions.items():
        decl = D.declare(defn)
        text = json.dumps(decl)
        assert weave_rs.declaration_signature(text) == decl["state"]["signature"], name
    # The signature is what a node saves: not captions or defaults.
    decl = D.declare(definitions["PythonArithmeticNode"])
    relabelled = json.loads(json.dumps(decl))
    relabelled["controls"][0]["label"] = "Something else"
    relabelled["controls"][0]["default"] = "Divide (A / B)"
    assert D.state_signature(relabelled) == decl["state"]["signature"]
    renamed = json.loads(json.dumps(decl))
    renamed["controls"][0]["name"] = "operation"
    assert D.state_signature(renamed) != decl["state"]["signature"]


# ── spec_render builds the Qt form from the schema ────────────────────

def _describe(form, bindings):
    """Each row of a QFormLayout as plain data: caption, widget class and
    everything its schema sets."""
    from PySide6.QtWidgets import (QCheckBox, QComboBox, QDoubleSpinBox, QFormLayout,
                                   QLabel, QLineEdit, QProgressBar, QSpinBox)
    from weave.widgetcore.adapter import generic_get
    role_of = {id(b.widget): (name, b.role.name, b.datatype, b.default) for name, b in bindings.items()}
    rows = []
    for row in range(form.rowCount()):
        span = form.itemAt(row, QFormLayout.ItemRole.SpanningRole)
        field = span or form.itemAt(row, QFormLayout.ItemRole.FieldRole)
        w = field.widget()
        label = form.itemAt(row, QFormLayout.ItemRole.LabelRole)
        d = {"caption": label.widget().text() if label is not None else None,
             "class": type(w).__name__, "tooltip": w.toolTip(), "enabled": w.isEnabled(),
             "binding": role_of.get(id(w))}
        if isinstance(w, (QDoubleSpinBox, QSpinBox)):
            d.update(range=(w.minimum(), w.maximum()), step=w.singleStep(), suffix=w.suffix(),
                     value=w.value())
            if isinstance(w, QDoubleSpinBox):
                d["decimals"] = w.decimals()
        elif isinstance(w, QComboBox):
            d.update(items=[(w.itemText(i), w.itemData(i)) for i in range(w.count())],
                     current=w.currentIndex(), value=generic_get(w, None))
        elif isinstance(w, QCheckBox):
            d.update(text=w.text(), checked=w.isChecked())
        elif isinstance(w, QLineEdit):
            d.update(text=w.text(), placeholder=w.placeholderText())
        elif isinstance(w, QProgressBar):
            d.update(range=(w.minimum(), w.maximum()), value=w.value())
        elif isinstance(w, QLabel):
            d.update(text=w.text())
        else:
            d["text"] = getattr(w, "text", lambda: None)()
        rows.append(d)
    return rows


def _visibility(wc):
    return {t: {v: sorted(n) for v, n in m.items()} for t, m in wc._visibility_bindings.items()}


def _form_from_schema(layout):
    from weave.widgetcore.spec_render import render_schema
    from weave.engine.headless import HeadlessNode
    rows = json.loads(json.dumps(D.form_schema(layout)))      # what crosses a boundary
    wc, _rows = render_schema(rows, HeadlessNode(), lambda _name: None)
    return wc


def test_the_qt_form_is_built_from_the_exported_schema(definitions):
    from weave.spec.registration import canvas_class
    with_rules = 0
    for name, defn in definitions.items():
        node = canvas_class(defn)()
        try:
            wc = node._widget_core
            from_schema = _form_from_schema(node.layout)
            assert _describe(from_schema.layout(), from_schema.bindings()) == \
                _describe(wc.layout(), wc.bindings()), name
            assert _visibility(from_schema) == _visibility(wc), name
            with_rules += bool(_visibility(wc))
        finally:
            node.cleanup()
    assert with_rules, "some definition has show_when rules to compare"


def test_a_reshaped_form_is_the_form_of_its_new_schema(qapp, definitions):
    """The canvas host's incremental reshape (rows kept, inserted and
    removed in place) ends at the form the new shape's schema builds."""
    from PySide6.QtCore import QCoreApplication
    from weave.spec.registration import canvas_class
    node = canvas_class(definitions["MultiFloatOutputNode"])()
    try:
        for count in (4, 1, 3):
            node._widget_core.apply_port_value("count", count)
            QCoreApplication.processEvents()
            wc = node._widget_core
            from_schema = _form_from_schema(node.layout)
            got, want = _describe(wc.layout(), wc.bindings()), _describe(from_schema.layout(),
                                                                          from_schema.bindings())
            # Values the user set stay in the live form; the schema's are defaults.
            for row in got + want:
                row.pop("value", None)
            assert got == want, count
    finally:
        node.cleanup()


# ── every bundled node lints clean ────────────────────────────────────

def test_every_bundled_node_emits_a_declaration_that_lints_clean(bundled):
    decls = D.registered_declarations(bundled)
    broken = [(d["kind"], d["error"]) for d in decls if "error" in d]
    assert not broken, broken
    assert len(decls) == len(bundled)
    sources = {d["source"] for d in decls}
    assert sources == {"definition", "probe"}
    findings = D.lint(decls, plugin="weave", known_types=D.known_port_types())
    loud = [f for f in findings if f["severity"] != "info"]
    assert not loud, "\n".join(f"{f['severity']} {f['rule']} {f['kind']} {f['location']}: "
                               f"{f['message']}" for f in loud)


def test_the_lint_catches_contradictions_in_a_declaration(definitions):
    decl = json.loads(json.dumps(D.declare(definitions["NumpyRange1DNode"])))
    mode = next(c for c in decl["controls"] if c.get("kind") == "choice")
    mode["default"] = "nonsense"
    decl["inputs"].append(dict(decl["inputs"][0]))
    rules = {f["rule"] for f in D.lint(decl)}
    assert {"WL122", "WL110", "WL170"} <= rules, rules
    sarif = json.loads(weave_rs.lint_sarif(json.dumps(decl), "weave"))
    assert sarif["version"] == "2.1.0" and sarif["runs"][0]["results"]


def test_native_kernels_declare_themselves(qapp):
    natives = json.loads(weave_rs.native_declarations())
    assert {d["kind"] for d in natives} >= {"PythonArithmeticNode", "PythonUnaryMathNode"}
    assert all(d["source"] == "native" and d["provider"] == "native" for d in natives)
    errors = [f for f in D.lint(natives) if f["severity"] == "error"]
    assert not errors, errors


def test_the_module_prints_the_bundled_declarations(qapp):
    import subprocess
    import sys
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    out = subprocess.run([sys.executable, "-m", "weave.spec.declaration"], cwd=root,
                         capture_output=True, encoding="utf-8", errors="replace",
                         timeout=300, env={**os.environ, "QT_QPA_PLATFORM": "offscreen"})
    assert out.returncode == 0, out.stderr[-2000:]
    decls = json.loads(out.stdout)
    assert {d["kind"] for d in decls} >= {"MultiIntOutputNode", "PythonArithmeticNode"}


def test_the_bundled_nodes_match_weaves_state_manifest(bundled):
    """``weave_lint/node_state_manifest.json`` records each class's
    declaration signature beside the source linter's: no bundled node
    changed what it saves without a ``node_state_api`` bump."""
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    with open(os.path.join(root, "weave_lint", "node_state_manifest.json"), encoding="utf-8") as fh:
        manifest = json.load(fh)
    decls = D.registered_declarations(bundled)
    findings = [f for f in D.lint(decls, known_types=D.known_port_types(), manifest=manifest)
                if f["rule"].startswith("WL5")]
    loud = [f for f in findings if f["severity"] != "info"
            and not (f["rule"] == "WL501" and f["kind"] not in bundled)]
    assert not loud, loud
    recorded = [k for k, e in manifest["classes"].items() if "declaration_signature" in e]
    assert set(recorded) >= {d["kind"] for d in decls}, "every bundled node's shape is recorded"

    # A shape change without a bump is caught.
    decl = json.loads(json.dumps(next(d for d in decls if d["kind"] == "PythonArithmeticNode")))
    decl["controls"][0]["name"] = "operation"
    decl["state"]["signature"] = D.state_signature(decl)
    rules = {f["rule"] for f in D.lint(decl, manifest=manifest)}
    assert "WL502" in rules

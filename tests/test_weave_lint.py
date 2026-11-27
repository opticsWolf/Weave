# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Smoke tests for the merged weave_lint package (node + widget domains).

The Phase-3.5 merge was verified once by baseline-diffing the two old
linters' output; this suite locks the behaviour in permanently:

* the node domain (WVxxx) flags a rule-breaking node class,
* the widget domain (WVWxxx) flags a rule-breaking value widget,
* a module without node/widget classes produces no diagnostics,
* ``# noqa: <code>`` suppresses exactly that code,
* the CLI dispatcher routes ``node`` / ``widget`` and exits non-zero
  on findings.

No Qt required — the linter is pure AST analysis.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave_lint.common import MODE_BY_NAME, Severity  # noqa: E402
from weave_lint.engine import (  # noqa: E402
    prune_baseline,
    run_linter,
    split_baseline_key,
    stale_baseline_entries,
)
from weave_lint.node import DOMAIN as NODE_DOMAIN  # noqa: E402
from weave_lint.widget import DOMAIN as WIDGET_DOMAIN  # noqa: E402

STRICT = MODE_BY_NAME["strict"]

BAD_NODE = '''\
from weave.node.base import ActiveNode


class BadNode(ActiveNode):
    def __init__(self):
        self.x = 1
        super().__init__("Bad")
'''

BAD_WIDGET = '''\
from PySide6.QtWidgets import QWidget


class BadValueWidget(QWidget):
    def __init__(self):
        self.thing = 1
        super().__init__()

    def get_value(self):
        return self.thing

    def set_value(self, v):
        self.thing = v
'''

CLEAN_MODULE = '''\
"""A module with no node or widget classes at all."""


def helper(x):
    return x + 1
'''

# WV802 (bare print) fixtures.
PRINT_IN_LIBRARY = '''\
def do_work(x):
    print("hot path", x)
    return x
'''

PRINT_EXEMPT = '''\
import os

_DEBUG = os.environ.get("WEAVE_DEBUG", "0") == "1"


def _dbg(msg):
    if _DEBUG:
        print(f"[X] {msg}")


def helper(x):
    return x + 1


if __name__ == "__main__":
    print("self-test ok")
'''

# WV803 (unguarded _dbg f-string) fixtures.
DBG_UNGUARDED = '''\
import os

_DEBUG = os.environ.get("WEAVE_DEBUG", "0") == "1"


def _dbg(msg):
    if _DEBUG:
        print(msg)


def hot(x):
    _dbg(f"value={x}")
    return x
'''

DBG_GUARDED = '''\
import os

_DEBUG = os.environ.get("WEAVE_DEBUG", "0") == "1"


def _dbg(msg):
    if _DEBUG:
        print(msg)


def hot(x):
    if _DEBUG:
        _dbg(f"value={x}")
    return x
'''


# WV902 (node registered in a non-discovered role folder) fixtures.
WV902_NODE = '''\
from weave.registry import register_node
from weave.node.base import ActiveNode


@register_node
class Thing(ActiveNode):
    NODE_TYPE = "thing"
    CATEGORY = "x"
    DESCRIPTION = "d"

    def __init__(self):
        super().__init__("Thing")
'''


# WV901 (upward layer import) fixtures.
WV901_TOPLEVEL = "from weave.canvas.core import Canvas\n"
WV901_LAZY = '''\
def build():
    from weave.canvas.core import Canvas
    return Canvas
'''
WV901_TYPING = '''\
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from weave.canvas.core import Canvas
'''


def _lint(domain, source: str, filename: str) -> list:
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, filename)
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(source)
        diags, files_analyzed, _models = run_linter(
            domain, [path], STRICT, None, set())
        assert files_analyzed == 1, f"expected 1 file analyzed, got {files_analyzed}"
        return diags


def _lint_at(domain, source: str, relpath: str) -> list:
    """Lint *source* written at a controlled repo-relative path (WV901 keys
    off the file's layer, so the path — not just the content — matters)."""
    with tempfile.TemporaryDirectory() as tmp:
        full = os.path.join(tmp, *relpath.split("/"))
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "w", encoding="utf-8") as fh:
            fh.write(source)
        diags, _, _ = run_linter(domain, [full], STRICT, None, set())
        return diags


def test_node_domain_flags_bad_node():
    diags = _lint(NODE_DOMAIN, BAD_NODE, "bad_node.py")
    codes = {d.code for d in diags}
    # The stable core findings for this fixture; further rules may fire
    # too, but these must never silently disappear.
    for expected in ("WV101", "WV103", "WV111"):
        assert expected in codes, f"{expected} missing from {sorted(codes)}"
    assert all(c.startswith("WV") and not c.startswith("WVW") for c in codes), codes


def test_widget_domain_flags_bad_widget():
    diags = _lint(WIDGET_DOMAIN, BAD_WIDGET, "bad_widget.py")
    codes = {d.code for d in diags}
    for expected in ("WVW101", "WVW103"):
        assert expected in codes, f"{expected} missing from {sorted(codes)}"
    assert all(c.startswith("WVW") for c in codes), codes


def test_clean_module_produces_no_diagnostics():
    assert _lint(NODE_DOMAIN, CLEAN_MODULE, "clean.py") == []
    assert _lint(WIDGET_DOMAIN, CLEAN_MODULE, "clean.py") == []


def test_wv802_flags_bare_print():
    codes = {d.code for d in _lint(NODE_DOMAIN, PRINT_IN_LIBRARY, "lib.py")}
    assert "WV802" in codes, f"bare print must flag WV802; got {sorted(codes)}"


def test_wv802_exempts_debug_helper_and_main():
    codes = {d.code for d in _lint(NODE_DOMAIN, PRINT_EXEMPT, "lib.py")}
    assert "WV802" not in codes, (
        f"prints in _dbg helper / __main__ must be exempt; got {sorted(codes)}")


def test_wv803_flags_unguarded_dbg_fstring():
    codes = {d.code for d in _lint(NODE_DOMAIN, DBG_UNGUARDED, "lib.py")}
    assert "WV803" in codes, (
        f"unguarded _dbg(f'') must flag WV803; got {sorted(codes)}")


def test_wv803_exempts_guarded_dbg():
    codes = {d.code for d in _lint(NODE_DOMAIN, DBG_GUARDED, "lib.py")}
    assert "WV803" not in codes, (
        f"_dbg(f'') under `if _DEBUG:` must be exempt; got {sorted(codes)}")


def test_wv901_flags_lower_layer_toplevel_canvas_import():
    codes = {d.code for d in _lint_at(NODE_DOMAIN, WV901_TOPLEVEL, "weave/widgetcore/menus.py")}
    assert "WV901" in codes, (
        f"a top-level weave.canvas import from widgetcore must flag WV901; got {sorted(codes)}")


def test_wv901_allows_lazy_and_typing_imports():
    for src in (WV901_LAZY, WV901_TYPING):
        codes = {d.code for d in _lint_at(NODE_DOMAIN, src, "weave/widgetcore/menus.py")}
        assert "WV901" not in codes, (
            f"lazy / TYPE_CHECKING canvas imports must be allowed; got {sorted(codes)}")


def test_wv901_ignores_non_lower_layers():
    # The canvas layer importing weave.canvas is fine — it's not a lower layer.
    codes = {d.code for d in _lint_at(NODE_DOMAIN, WV901_TOPLEVEL, "weave/canvas/menu.py")}
    assert "WV901" not in codes, f"canvas→canvas must not flag WV901; got {sorted(codes)}"


def test_wv901_real_tree_has_no_upward_imports():
    """The actual layering tripwire: no lower-layer module in the shipped
    tree may import weave.canvas at module level."""
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    diags, _, _ = run_linter(
        NODE_DOMAIN, [os.path.join(root, "weave")], STRICT, {"WV901"}, set())
    assert not diags, (
        "WV901 layering violations in weave/: "
        + ", ".join(f"{d.path}:{d.lineno}" for d in diags))


def test_wv902_flags_node_under_widgets_folder():
    codes = {d.code for d in _lint_at(
        NODE_DOMAIN, WV902_NODE, "weave/plugins/foo/widgets/thing.py")}
    assert "WV902" in codes, (
        f"@register_node under widgets/ must flag WV902; got {sorted(codes)}")


def test_wv902_flags_node_under_functions_folder():
    codes = {d.code for d in _lint_at(
        NODE_DOMAIN, WV902_NODE, "weave/plugins/foo/functions/thing.py")}
    assert "WV902" in codes, (
        f"@register_node under functions/ must flag WV902; got {sorted(codes)}")


def test_wv902_allows_node_under_nodes_folder():
    for rel in ("weave/plugins/foo/nodes/thing.py",
                "weave/library/thing.py"):
        codes = {d.code for d in _lint_at(NODE_DOMAIN, WV902_NODE, rel)}
        assert "WV902" not in codes, (
            f"a node under nodes/ or a flat library module must not flag "
            f"WV902 ({rel}); got {sorted(codes)}")


def test_wv902_real_tree_has_no_misplaced_nodes():
    """No shipped module under a widgets/ or functions/ package may register
    a node (it would silently never appear in the palette)."""
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    diags, _, _ = run_linter(
        NODE_DOMAIN, [os.path.join(root, "weave")], STRICT, {"WV902"}, set())
    assert not diags, (
        "WV902 misplaced-node violations in weave/: "
        + ", ".join(f"{d.path}:{d.lineno}" for d in diags))


def test_noqa_suppresses_single_code():
    suppressed = BAD_NODE.replace(
        "class BadNode(ActiveNode):",
        "class BadNode(ActiveNode):  # noqa: WV101",
    )
    codes = {d.code for d in _lint(NODE_DOMAIN, suppressed, "bad_node.py")}
    assert "WV101" not in codes, "noqa: WV101 must suppress WV101"
    assert "WV103" in codes, "noqa: WV101 must not suppress other codes"


def test_select_and_ignore_filters():
    diags = _lint(NODE_DOMAIN, BAD_NODE, "bad_node.py")
    assert "WV101" in {d.code for d in diags}

    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "bad_node.py")
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(BAD_NODE)
        only, _, _ = run_linter(NODE_DOMAIN, [path], STRICT, {"WV101"}, set())
        assert {d.code for d in only} == {"WV101"}
        without, _, _ = run_linter(NODE_DOMAIN, [path], STRICT, None, {"WV101"})
        assert "WV101" not in {d.code for d in without}


def test_cli_dispatcher_routes_domains():
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    with tempfile.TemporaryDirectory() as tmp:
        node_path = os.path.join(tmp, "bad_node.py")
        with open(node_path, "w", encoding="utf-8") as fh:
            fh.write(BAD_NODE)
        widget_path = os.path.join(tmp, "bad_widget.py")
        with open(widget_path, "w", encoding="utf-8") as fh:
            fh.write(BAD_WIDGET)

        env = dict(os.environ, PYTHONPATH=root)
        node_run = subprocess.run(
            [sys.executable, "-m", "weave_lint", "node", node_path],
            capture_output=True, text=True, env=env, cwd=root)
        assert node_run.returncode != 0, "findings must exit non-zero"
        assert "WV101" in node_run.stdout

        widget_run = subprocess.run(
            [sys.executable, "-m", "weave_lint", "widget", widget_path],
            capture_output=True, text=True, env=env, cwd=root)
        assert widget_run.returncode != 0
        assert "WVW101" in widget_run.stdout


if __name__ == "__main__":
    try:
        test_node_domain_flags_bad_node()
        test_widget_domain_flags_bad_widget()
        test_clean_module_produces_no_diagnostics()
        test_wv802_flags_bare_print()
        test_wv802_exempts_debug_helper_and_main()
        test_wv803_flags_unguarded_dbg_fstring()
        test_wv803_exempts_guarded_dbg()
        test_wv901_flags_lower_layer_toplevel_canvas_import()
        test_wv901_allows_lazy_and_typing_imports()
        test_wv901_ignores_non_lower_layers()
        test_wv901_real_tree_has_no_upward_imports()
        test_wv902_flags_node_under_widgets_folder()
        test_wv902_flags_node_under_functions_folder()
        test_wv902_allows_node_under_nodes_folder()
        test_wv902_real_tree_has_no_misplaced_nodes()
        test_noqa_suppresses_single_code()
        test_select_and_ignore_filters()
        test_cli_dispatcher_routes_domains()
    except AssertionError as e:
        print(f"FAIL: {e}", file=sys.stderr)
        sys.exit(1)
    print("OK: weave_lint smoke tests passed")


# ── WV204 / WV206: plugin-registered port types ───────────────────────────
# A plugin registers its own datatypes at import. WV204 used to know only
# §4.2's builtin list, so every plugin port read as "not a known registry
# identifier" — a finding no edit could ever satisfy, while WV206 (which
# does consult the project index) stayed correctly silent about the same
# ports. These pin that the two rules now agree on what is registered.

PORTS_MODULE = '''\
from weave.node.port_registry import PortRegistry

PortRegistry.register(
    name="plugin_thing",
    python_type=dict,
    color_index=42,
)
'''

NODE_USING_CUSTOM_TYPE = '''\
from weave.node.base import ActiveNode


class ThingNode(ActiveNode):
    node_class = "Plugin"
    node_subclass = "Things"
    node_name = "Thing"
    node_description = "Uses a plugin-registered port type."
    node_tags = ["thing"]
    node_icon = ""
    vertical_size_policy = "fixed"

    def __init__(self):
        super().__init__("Thing")
        self.add_input("thing_in", datatype="plugin_thing")
        self.add_output("thing_out", datatype="plugin_thing")
'''


def _lint_dir(domain, sources: dict[str, str]) -> list:
    """Lint several files as one project, so the ProjectIndex is built."""
    with tempfile.TemporaryDirectory() as tmp:
        for name, src in sources.items():
            with open(os.path.join(tmp, name), "w", encoding="utf-8") as fh:
                fh.write(src)
        diags, _, _ = run_linter(domain, [tmp], STRICT, None, set())
        return diags


def _datatype_diags(diags, code: str) -> list:
    return [d for d in diags if d.code == code and "plugin_thing" in d.message]


def test_wv204_accepts_a_port_type_the_project_registers():
    diags = _lint_dir(NODE_DOMAIN, {
        "plugin_ports.py": PORTS_MODULE,
        "thing_node.py": NODE_USING_CUSTOM_TYPE,
    })
    assert not _datatype_diags(diags, "WV204"), (
        "a datatype registered via PortRegistry.register() in the project is "
        "a known registry identifier; WV204 must not flag it")
    assert not _datatype_diags(diags, "WV206")


def test_wv204_still_flags_a_datatype_nobody_registers():
    typo = NODE_USING_CUSTOM_TYPE.replace("plugin_thing", "plugin_thngs")
    diags = _lint_dir(NODE_DOMAIN, {
        "plugin_ports.py": PORTS_MODULE,
        "thing_node.py": typo,
    })
    flagged = [d for d in diags if "plugin_thngs" in d.message]
    assert {d.code for d in flagged} >= {"WV204", "WV206"}, (
        "an unregistered datatype must still be caught by both rules")


def test_wv204_without_a_project_index_keeps_the_builtin_set():
    # Single-file lint: the index sees only this file, so the registration
    # in plugin_ports.py is invisible and the finding stands. Honest -- the
    # run has no evidence the type exists.
    diags = _lint(NODE_DOMAIN, NODE_USING_CUSTOM_TYPE, "thing_node.py")
    assert _datatype_diags(diags, "WV204")


# ── --check-baseline: entries that stopped suppressing anything ───────────
# A baseline keys on the exact (path, code, message) triple and is silent by
# design, so a rename, a reworded diagnostic or a rule fix hollows it out
# without anyone noticing. These pin what counts as obsolete — and, just as
# importantly, what does not.

def _baseline_file(tmp: str, entries: list[tuple[str, str, str]]) -> str:
    path = os.path.join(tmp, "baseline.json")
    sep = chr(0)
    with open(path, "w", encoding="utf-8") as fh:
        json.dump({"version": 1,
                   "entries": [sep.join(e) for e in entries]}, fh)
    return path


def _stale_for(source: str, entries, mode=STRICT, ignore=frozenset()):
    """Lint *source* in a temp dir, then ask which baseline entries died."""
    with tempfile.TemporaryDirectory() as tmp:
        src = os.path.join(tmp, "bad_node.py")
        with open(src, "w", encoding="utf-8") as fh:
            fh.write(source)
        rel = src.replace("\\", "/")
        concrete = [(rel if p == "@" else p, c, m) for p, c, m in entries]
        base = set()
        with open(_baseline_file(tmp, concrete), encoding="utf-8") as fh:
            base = set(json.load(fh)["entries"])
        diags, _, models = run_linter(
            NODE_DOMAIN, [src], mode, None, set(ignore))
        active = {
            code for code, meta in NODE_DOMAIN.rules.items()
            if code not in ignore and meta.severities[mode] != Severity.OFF
        }
        stale = stale_baseline_entries(base, diags, models, active)
        return [split_baseline_key(e) for e in stale]


def test_check_baseline_flags_an_entry_whose_finding_is_gone():
    stale = _stale_for(BAD_NODE, [("@", "WV101", "a message nobody emits")])
    assert [s[2] for s in stale] == ["a message nobody emits"]


def test_check_baseline_leaves_a_live_entry_alone():
    with tempfile.TemporaryDirectory() as tmp:
        src = os.path.join(tmp, "bad_node.py")
        with open(src, "w", encoding="utf-8") as fh:
            fh.write(BAD_NODE)
        diags, _, models = run_linter(NODE_DOMAIN, [src], STRICT, None, set())
        real = [d for d in diags if d.code == "WV101"]
        assert real, "fixture must still produce a WV101 to record"
        base = {f"{str(d.path)}" + chr(0) + f"{d.code}" + chr(0) + d.message
                for d in real}
        active = {c for c, m in NODE_DOMAIN.rules.items()
                  if m.severities[STRICT] != Severity.OFF}
        assert stale_baseline_entries(base, diags, models, active) == []


def test_check_baseline_ignores_a_file_the_run_never_linted():
    # Linting a subdirectory must not condemn entries for everything else.
    stale = _stale_for(BAD_NODE,
                       [("some/other/module.py", "WV101", "elsewhere")])
    assert stale == []


def test_check_baseline_ignores_a_rule_that_is_switched_off():
    # An --ignore'd (or mode-OFF) rule misses every time; calling its entries
    # obsolete would delete the record and flood the next strict run.
    stale = _stale_for(BAD_NODE, [("@", "WV101", "would be gone")],
                       ignore={"WV101"})
    assert stale == []


def test_prune_baseline_drops_exactly_the_stale_entries():
    sep = chr(0)
    live = "weave/a.py" + sep + "WV101" + sep + "keep me"
    dead = "weave/a.py" + sep + "WV101" + sep + "drop me"
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "baseline.json")
        with open(path, "w", encoding="utf-8") as fh:
            json.dump({"version": 1, "entries": [live, dead]}, fh)
        assert prune_baseline(path, {dead}) == 1
        with open(path, encoding="utf-8") as fh:
            assert json.load(fh)["entries"] == [live]


@pytest.mark.parametrize("newline", ["\n", "\r\n"])
def test_prune_rewrites_only_the_dropped_lines(newline):
    """A prune used to escape every non-ASCII character (— became
    \\u2014), drop the closing newline and ignore the file's line
    endings: a two-entry prune diffed the whole baseline."""
    sep = chr(0)
    keep = ["weave/a.py" + sep + "WV303" + sep + "slow — add cancellation",
            "weave/b.py" + sep + "WV101" + sep + "ok"]
    dead = "weave/a.py" + sep + "WV103" + sep + "drop me"
    data = {"version": 1, "entries": [keep[0], dead, keep[1]]}
    as_repo = json.dumps(data, indent=2, ensure_ascii=False) + "\n"
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "baseline.json")
        with open(path, "wb") as fh:
            fh.write(as_repo.replace("\n", newline).encode("utf-8"))
        before = open(path, "rb").read().split(newline.encode())
        assert prune_baseline(path, {dead}) == 1
        after = open(path, "rb").read().split(newline.encode())
    dropped = [line for line in before if line not in after]
    assert len(dropped) == 1 and b"drop me" in dropped[0]
    assert [line for line in before if line in after] == after
    assert "—".encode() in after[3]                # the first entry
    assert b"\\u0000" in after[3]                  # separators stay escaped
    if newline == "\n":
        assert b"\r" not in b"".join(after)


def test_check_baseline_without_a_baseline_is_a_usage_error():
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    with tempfile.TemporaryDirectory() as tmp:
        src = os.path.join(tmp, "bad_node.py")
        with open(src, "w", encoding="utf-8") as fh:
            fh.write(BAD_NODE)
        run = subprocess.run(
            [sys.executable, "-m", "weave_lint", "node", src,
             "--check-baseline", "--no-ruff"],
            capture_output=True, text=True,
            env=dict(os.environ, PYTHONPATH=root), cwd=root)
        assert run.returncode == 2, run.stdout + run.stderr
        assert "--check-baseline needs --baseline" in run.stderr


def test_check_baseline_exits_non_zero_on_a_stale_entry():
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    with tempfile.TemporaryDirectory() as tmp:
        src = os.path.join(tmp, "bad_node.py")
        with open(src, "w", encoding="utf-8") as fh:
            fh.write(BAD_NODE)
        base = _baseline_file(
            tmp, [(src.replace("\\", "/"), "WV101", "no longer emitted")])
        run = subprocess.run(
            [sys.executable, "-m", "weave_lint", "node", src,
             "--baseline", base, "--check-baseline", "--no-ruff"],
            capture_output=True, text=True,
            env=dict(os.environ, PYTHONPATH=root), cwd=root)
        assert run.returncode == 1, run.stdout + run.stderr
        assert "obsolete baseline entries" in run.stdout


# ── WVW604 / WV508: deferred widget work vs. node teardown ────────────
#
# A node torn down in the turn it was built still has its widgets'
# deferred work queued; WidgetCore never forwards cleanup to widgets.
# WVW604 makes the widget own a cancelling cleanup(); WV508 makes the
# node call it.

WIDGET_DEFERRED = '''\
from PySide6.QtCore import QTimer
from PySide6.QtWidgets import QWidget


class DeferredWidget(QWidget):
    def __init__(self, parent=None):
        super().__init__(parent)
        QTimer.singleShot(0, self, self._bootstrap)

    def _bootstrap(self):
        pass
'''

WIDGET_DEFERRED_WITH_CLEANUP = WIDGET_DEFERRED + '''
    def cleanup(self):
        self._closed = True
'''

WIDGET_PLAIN_SINGLESHOT = WIDGET_DEFERRED.replace(
    "QTimer.singleShot(0, self, self._bootstrap)",
    "QTimer.singleShot(0, self._bootstrap)")

WIDGET_OWNED_TIMER = '''\
from PySide6.QtCore import QTimer
from PySide6.QtWidgets import QWidget


class DebouncedWidget(QWidget):
    def __init__(self, parent=None):
        super().__init__(parent)
        self._debounce = QTimer(self)
        self._debounce.timeout.connect(self._fire)

    def _fire(self):
        pass

    def cleanup(self):
        pass
'''

WIDGET_OWNED_TIMER_STOPPED = WIDGET_OWNED_TIMER.replace(
    "    def cleanup(self):\n        pass",
    "    def cleanup(self):\n        self._debounce.stop()")


def _wvw604(source: str) -> list:
    return [d for d in _lint(WIDGET_DOMAIN, source, "w.py")
            if d.code == "WVW604"]


def test_wvw604_flags_context_singleshot_without_cleanup():
    assert _wvw604(WIDGET_DEFERRED)


def test_wvw604_accepts_context_singleshot_with_cleanup():
    assert not _wvw604(WIDGET_DEFERRED_WITH_CLEANUP)


def test_wvw604_ignores_plain_singleshot():
    # The plain form is the label-pinning idiom: small, self-guarding.
    assert not _wvw604(WIDGET_PLAIN_SINGLESHOT)


def test_wvw604_flags_owned_timer_cleanup_never_stops():
    diags = _wvw604(WIDGET_OWNED_TIMER)
    assert diags and "_debounce" in diags[0].message


def test_wvw604_accepts_owned_timer_stopped_in_cleanup():
    assert not _wvw604(WIDGET_OWNED_TIMER_STOPPED)


NODE_OWNING_WIDGET = '''\
from weave.node.base import ActiveNode
from deferred_widget import DeferredWidget


class OwnerNode(ActiveNode):
    def __init__(self, **kwargs):
        super().__init__("Owner", **kwargs)
        self._panel = DeferredWidget()

    def cleanup(self):
        super().cleanup()
'''

NODE_CALLING_WIDGET_CLEANUP = NODE_OWNING_WIDGET.replace(
    "    def cleanup(self):\n        super().cleanup()",
    "    def cleanup(self):\n        self._panel.cleanup()\n"
    "        super().cleanup()")


def _wv508(widget_src: str, node_src: str) -> list:
    return [d for d in _lint_dir(NODE_DOMAIN, {
        "deferred_widget.py": widget_src,
        "owner_node.py": node_src,
    }) if d.code == "WV508"]


def test_wv508_flags_node_that_skips_widget_cleanup():
    diags = _wv508(WIDGET_DEFERRED_WITH_CLEANUP, NODE_OWNING_WIDGET)
    assert diags and "self._panel.cleanup()" in diags[0].message


def test_wv508_accepts_node_that_calls_widget_cleanup():
    assert not _wv508(WIDGET_DEFERRED_WITH_CLEANUP,
                      NODE_CALLING_WIDGET_CLEANUP)


def test_wv508_ignores_widget_without_cleanup():
    # Nothing to call — WVW604 speaks for the widget instead.
    assert not _wv508(WIDGET_DEFERRED, NODE_OWNING_WIDGET)


def test_wv508_needs_the_widget_in_the_project():
    # Single-file lint: the widget class is invisible, so no evidence.
    diags = _lint(NODE_DOMAIN, NODE_OWNING_WIDGET, "owner_node.py")
    assert not [d for d in diags if d.code == "WV508"]


# ── sizing & layout (WV207, WV605-WV607; WVW801-WVW803) ────────────────

def _codes(domain, source: str, code: str) -> list:
    return [d for d in _lint(domain, source, "layout_case.py") if d.code == code]


PORTS_NODE = '''\
from weave.node.base import ActiveNode


class PortsNode(ActiveNode):
    def __init__(self, dynamic=False, **kwargs):
        super().__init__("Ports", **kwargs)
        self.add_input("wavelength_min", datatype="float")
        self.add_input("wavelength_max", datatype="float")
        self.add_output("wavelength_min", datatype="float")
        self.add_input("min_angle", datatype="float")
        self.add_input("max_angle", datatype="float")
        if dynamic:
            self.add_input("thickness_top", datatype="float")
        else:
            self.add_input("thickness_bottom", datatype="float")
'''


def test_wv207_flags_ports_that_elide_alike_on_one_side():
    diags = _codes(NODE_DOMAIN, PORTS_NODE, "WV207")
    assert len(diags) == 1, [d.message for d in diags]
    assert "'wavelength_min' and 'wavelength_max'" in diags[0].message
    assert "'wavele…'" in diags[0].message


def test_wv207_ignores_the_other_side_distinct_names_and_exclusive_branches():
    # wavelength_min as an output, min_/max_angle, and the two thickness_*
    # ports in exclusive branches: none of these is a finding.
    only = PORTS_NODE.replace('        self.add_input("wavelength_max", '
                              'datatype="float")\n', "")
    assert not _codes(NODE_DOMAIN, only, "WV207")


BUTTONS = '''\
from weave.widgets.sync_button import SyncButton
from weave.library.sync_tool_button.widgets.sync_tool_button import SyncToolButton


def build():
    bare = SyncButton(initial_text="Frobnicate")
    known = SyncButton(initial_text="Save")
    iconed = SyncButton(initial_text="Frobnicate", initial_icon="bolt")
    chosen = SyncButton(initial_text="Frobnicate", collapsible=False)
    hidden = SyncButton(initial_text="Frobnicate", show_icon=False)
    later = SyncButton(initial_text="Frobnicate")
    later.set_icon_name("bolt")
    tool = SyncToolButton(initial_text="Frobnicate")
    return bare, known, iconed, chosen, hidden, later, tool
'''


def test_wv605_flags_labelled_buttons_with_no_icon():
    diags = _codes(NODE_DOMAIN, BUTTONS, "WV605")
    assert sorted(d.lineno for d in diags) == [6, 13], [
        (d.lineno, d.message) for d in diags]
    assert "SyncToolButton('Frobnicate')" in diags[1].message


def test_wv605_reads_the_label_maps_from_the_widget_modules():
    from weave_lint.layout import iconed_labels
    assert {"Save", "Add", "Rescan"} <= iconed_labels("SyncButton")
    assert {"Edit", "Duplicate", "Rescan"} <= iconed_labels("SyncToolButton")


SPLITTERS = '''\
from PySide6.QtCore import Qt
from PySide6.QtWidgets import QSplitter
from weave.widgets.weave_splitter import WeaveSplitter


class MySplitter(QSplitter):
    pass


def build():
    plain = QSplitter(Qt.Orientation.Vertical)
    upright = WeaveSplitter(Qt.Orientation.Vertical, restack=True)
    bounded = WeaveSplitter(Qt.Orientation.Vertical, restack=True,
                            bounded_only=True)
    beside = WeaveSplitter(Qt.Orientation.Horizontal, restack=True)
    still = WeaveSplitter(Qt.Vertical, restack=False)
    return plain, upright, bounded, beside, still
'''


def test_wv606_flags_a_plain_qsplitter_not_a_subclass():
    assert [d.lineno for d in _codes(NODE_DOMAIN, SPLITTERS, "WV606")] == [11]


def test_wv607_flags_only_the_unbounded_upright_restack():
    assert [d.lineno for d in _codes(NODE_DOMAIN, SPLITTERS, "WV607")] == [12]


def test_the_widget_domain_carries_the_layout_rules():
    assert [d.lineno for d in _codes(WIDGET_DOMAIN, BUTTONS, "WVW801")] == [6, 13]
    assert [d.lineno for d in _codes(WIDGET_DOMAIN, SPLITTERS, "WVW802")] == [11]
    assert [d.lineno for d in _codes(WIDGET_DOMAIN, SPLITTERS, "WVW803")] == [12]


def test_the_real_tree_is_clean_of_the_layout_rules():
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    diags, _, _ = run_linter(
        NODE_DOMAIN, [os.path.join(root, "weave")], STRICT,
        {"WV207", "WV605", "WV606", "WV607"}, set(),
        # weave/plugins/silk is an external frozen submodule pending Phase 3-5 Rust replacement.
        exclude=[".claude", "plugins/silk/", "plugins\\silk\\"])
    assert not diags, ", ".join(
        f"{d.path}:{d.lineno} {d.code}" for d in diags)


# ── mirror wiring (WVW310-WVW312) ─────────────────────────────────────


MIRROR_PROPS = '''\
from PySide6.QtCore import Property, Signal
from PySide6.QtWidgets import QTreeWidget
from weave.panel.mirror_contracts import MirrorContract
from weave.widgets.composite_value import CompositeValueWidget


class PathWidget(CompositeValueWidget):
    __mirror__ = MirrorContract(
        clone=lambda src, _b: PathWidget(),
        display_properties=[("library_path", "library_changed"),
                            ("tableLayout", "layout_changed"),
                            ("rootPaths", "roots_changed"),
                            ("toolTip", "tip_changed"),
                            ("shownTool", "tool_changed"),
                            ("catalog", "catalog_changed"),
                            ("scale", "scale_changed")],
    )
    library_changed = Signal(str)
    layout_changed = Signal(dict)
    roots_changed = Signal(list)
    tip_changed = Signal(str)
    tool_changed = Signal(object)
    catalog_changed = Signal(list)
    scale_changed = Signal(float)

    def _get_scale(self):
        return 1.0

    def _set_scale(self, v):
        pass

    scale = Property(float, _get_scale, _set_scale)

    def __init__(self, parent=None):
        super().__init__(parent)

    def library_path(self):
        return ""

    def set_library_path(self, path):
        pass

    def tableLayout(self):
        return {}

    def setTableLayout(self, layout):
        pass

    def rootPaths(self):
        return []

    def setRootPath(self, paths):
        pass

    def isShownTool(self):
        return True

    def setShownTool(self, tool):
        pass

    def catalog(self):
        return []


class TreeWrapper(QTreeWidget):
    __mirror__ = MirrorContract(
        clone=lambda src, _b: TreeWrapper(),
        display_properties=[("headerHidden", "header_changed")],
    )
    header_changed = Signal(bool)

    def __init__(self, parent=None):
        super().__init__(parent)
'''


def test_wvw310_flags_the_names_the_resolver_cannot_find():
    diags = _codes(WIDGET_DOMAIN, MIRROR_PROPS, "WVW310")
    # library_path: snake_case, no setLibrary_path.  rootPaths: the
    # writer is misspelled.  catalog: reader only.  tableLayout, toolTip
    # (a QWidget property), shownTool (is-reader), scale (a Property)
    # and the QTreeWidget's headerHidden resolve.
    assert [d.lineno for d in diags] == [10, 12, 15]
    assert "'libraryPath' with libraryPath() / setLibraryPath()" in diags[0].message
    assert "forwarding to set_library_path()" in diags[0].message
    assert "setRootPaths()" in diags[1].message
    assert "setCatalog()" in diags[2].message


def test_wvw310_trusts_bases_it_cannot_see():
    src = MIRROR_PROPS.replace("(CompositeValueWidget)", "(SomeWeaveBase)")
    names = [d.message.split("'")[3]
             for d in _codes(WIDGET_DOMAIN, src, "WVW310")]
    # an unseen base may carry anything camelCase; snake_case never resolves
    assert names == ["library_path"]


VIEW_SYNC = '''\
from PySide6.QtCore import Signal
from PySide6.QtWidgets import QTreeWidget, QTableView
from weave.panel.mirror_contracts import MirrorContract
from weave.widgets.composite_value import CompositeValueWidget


class Wrapped(CompositeValueWidget):
    __mirror__ = MirrorContract(
        clone=lambda src, _b: Wrapped(),
        sync_selection=True,
        view_state_sync=("expanded", "collapsed", "verticalScrollBar",
                         "scrollBars"),
    )

    def __init__(self, parent=None):
        super().__init__(parent)
        self._tree = QTreeWidget()


class Delegating(CompositeValueWidget):
    __mirror__ = MirrorContract(
        clone=lambda src, _b: Delegating(),
        sync_selection=True,
        view_state_sync=("expanded", "collapsed", "verticalScrollBar"),
    )
    expanded = Signal(object)
    collapsed = Signal(object)

    def __init__(self, parent=None):
        super().__init__(parent)
        self._tree = QTreeWidget()

    def selectionModel(self):
        return self._tree.selectionModel()

    def expand(self, index):
        self._tree.expand(index)

    def collapse(self, index):
        self._tree.collapse(index)

    def model(self):
        return self._tree.model()

    def verticalScrollBar(self):
        return self._tree.verticalScrollBar()


class Table(QTableView):
    __mirror__ = MirrorContract(
        clone=lambda src, _b: Table(),
        sync_selection=True,
        view_state_sync=("headerDataChanged", "expanded"),
    )

    def __init__(self, parent=None):
        super().__init__(parent)
'''


def test_wvw311_flags_a_wrapper_that_delegates_nothing():
    diags = _codes(WIDGET_DOMAIN, VIEW_SYNC, "WVW311")
    by_line = {d.lineno: d.message for d in diags}
    assert "'scrollBars'" in by_line.pop(12)            # unknown state name
    wrapped = by_line.pop(8)
    for need in ("selectionModel()", "expand()/collapse()/model()",
                 "verticalScrollBar()"):
        assert need in wrapped
    # Delegating forwards all of it; a QTableView brings its header and
    # selection model but is no tree, so 'expanded' finds no signal.
    table = by_line.pop(50)
    assert "'expanded'/'collapsed'" in table
    assert "headerDataChanged" not in table and "selectionModel" not in table
    assert not by_line


def test_wvw311_trusts_bases_it_cannot_see():
    src = VIEW_SYNC.replace("class Wrapped(CompositeValueWidget)",
                            "class Wrapped(SpringTreeView)")
    lines = [d.lineno for d in _codes(WIDGET_DOMAIN, src, "WVW311")]
    assert 8 not in lines and 12 in lines


MODEL_SWAP = '''\
from PySide6.QtWidgets import QTableView
from weave.panel.mirror_contracts import MirrorContract


class Swapper(QTableView):
    __mirror__ = MirrorContract(
        clone=lambda src, _b: Swapper(),
        sync_selection=True,
    )

    def __init__(self, parent=None):
        super().__init__(parent)
        self.setModel(None)

    def reload(self, model):
        self.setModel(model)
'''


def test_wvw312_flags_a_model_swapped_after_construction():
    diags = _codes(WIDGET_DOMAIN, MODEL_SWAP, "WVW312")
    assert [d.lineno for d in diags] == [16]
    assert "Swapper.reload" in diags[0].message


def test_wvw312_needs_selection_sync():
    src = MODEL_SWAP.replace("        sync_selection=True,\n", "")
    assert not _codes(WIDGET_DOMAIN, src, "WVW312")


def test_the_real_tree_is_clean_of_the_mirror_wiring_rules():
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    diags, _, _ = run_linter(
        WIDGET_DOMAIN, [os.path.join(root, "weave")], STRICT,
        {"WVW310", "WVW311", "WVW312"}, set(), exclude=[".claude"])
    assert not diags, ", ".join(
        f"{d.path}:{d.lineno} {d.code}" for d in diags)

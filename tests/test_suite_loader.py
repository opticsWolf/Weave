# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Hot load of node suites (HOT_RELOAD_PLAN §3.6, Phase 2).

Headless: the loader is Qt-free so the same code serves the Plugin
Manager, these tests, and the Phase 6 subprocess validator.  The three
properties worth pinning are all failure properties — a good load is
easy, and it is the bad one that decides whether hot load is safe to
offer at all:

* a suite whose third module raises registers *nothing*;
* a failed load leaves no half-imported modules behind, so the retry
  after the fix is a real import;
* a user suite never becomes importable by bare name.
"""

from __future__ import annotations

import os
import sys
import textwrap

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.engine import suite_loader  # noqa: E402
from weave.registry.core import NodeRegistry  # noqa: E402

NODE_SOURCE = textwrap.dedent('''
    from weave.registry import register_node


    @register_node
    class {name}:
        node_class = "Test"
        node_subclass = "Loaded"
        node_name = "{name}"
        node_description = ""
        node_tags = ()
''')


def write_suite(root, name, *, nodes=("AlphaNode",), broken=False,
                package_body=""):
    """Materialise a minimal user suite on disk."""
    suite = root / name
    (suite / "nodes").mkdir(parents=True)
    (suite / "__init__.py").write_text(package_body, encoding="utf-8")
    (suite / "nodes" / "__init__.py").write_text("", encoding="utf-8")
    for index, node in enumerate(nodes):
        (suite / "nodes" / f"n{index}.py").write_text(
            NODE_SOURCE.format(name=node), encoding="utf-8")
    if broken:
        (suite / "nodes" / "zz_broken.py").write_text(
            "raise RuntimeError('plugin author had a bad day')\n",
            encoding="utf-8")
    return suite


@pytest.fixture
def user_root(tmp_path, monkeypatch):
    """A user plugin directory that is not the developer's real one."""
    root = tmp_path / "plugins"
    root.mkdir()
    monkeypatch.setenv(suite_loader.USER_DIR_ENV, str(root))
    yield root
    # Leave sys.modules as we found it, whatever the test did.
    for name in [m for m in sys.modules
                 if m == suite_loader.USER_PACKAGE_PREFIX
                 or m.startswith(suite_loader.USER_PACKAGE_PREFIX + ".")]:
        del sys.modules[name]


# ── discovery ─────────────────────────────────────────────────────────────

def test_discovery_finds_shipped_suites():
    names = {s.name for s in suite_loader.discover_suites()}
    assert {"numpy", "silk"} <= names


def test_discovery_finds_a_user_suite(user_root):
    write_suite(user_root, "mysuite")
    info = suite_loader.find_suite("mysuite")
    assert info is not None
    assert info.origin == "user"
    assert info.module == "weave_user_plugins.mysuite"
    assert not info.loaded


def test_discovery_imports_nothing(user_root):
    """A suite that raises on import must still be listed — being listed
    is how the user finds out it is broken."""
    write_suite(user_root, "mysuite", broken=True)
    assert suite_loader.find_suite("mysuite") is not None
    assert "weave_user_plugins.mysuite" not in sys.modules


def test_a_user_suite_may_not_shadow_a_shipped_one(user_root):
    write_suite(user_root, "numpy")
    info = suite_loader.find_suite("numpy")
    assert info.origin == "builtin"


def test_directories_without_an_init_are_not_suites(user_root):
    (user_root / "notasuite").mkdir()
    assert suite_loader.find_suite("notasuite") is None


# ── loading ───────────────────────────────────────────────────────────────

def test_loading_registers_the_suites_nodes(user_root):
    write_suite(user_root, "mysuite", nodes=("AlphaNode", "BetaNode"))
    registry = NodeRegistry()

    report = suite_loader.load_suite("mysuite", registry)

    assert report.ok and report.committed
    assert report.classes == ("AlphaNode", "BetaNode")
    assert registry.get_node_class("AlphaNode") is not None
    assert "Loaded" in registry.get_all_subcategories("Test")


def test_the_registry_delegate_is_the_same_verb(user_root):
    write_suite(user_root, "mysuite")
    registry = NodeRegistry()
    assert registry.load_suite("mysuite").committed
    assert registry.get_node_class("AlphaNode") is not None


def test_loading_notifies_listeners(user_root):
    """This is what lets a menu rebuild without polling."""
    write_suite(user_root, "mysuite")
    registry = NodeRegistry()
    seen = []
    registry.add_listener(lambda event, cls: seen.append(event))

    registry.load_suite("mysuite")

    assert seen == ["registered"]
    assert registry.generation > 0


def test_an_unknown_suite_reports_rather_than_raises():
    report = suite_loader.load_suite("no_such_suite", NodeRegistry())
    assert not report.ok
    assert "no suite by that name" in report.note


def test_loading_twice_says_so(user_root):
    write_suite(user_root, "mysuite")
    registry = NodeRegistry()
    suite_loader.load_suite("mysuite", registry)

    second = suite_loader.load_suite("mysuite", registry)

    assert second.ok and not second.committed
    assert "already loaded" in second.note


# ── the failure properties ────────────────────────────────────────────────

def test_a_broken_module_registers_nothing(user_root):
    """All-or-nothing: two node types registered and one missing is the
    state a dry run exists to prevent."""
    write_suite(user_root, "mysuite", nodes=("AlphaNode", "BetaNode"),
                broken=True)
    registry = NodeRegistry()

    report = suite_loader.load_suite("mysuite", registry)

    assert not report.ok
    assert not report.committed
    assert registry.get_all_nodes() == []
    assert any("bad day" in error for error in report.failures.values())


def test_a_failed_load_leaves_no_modules_behind(user_root):
    """Otherwise the retry after the fix hits a cached corpse."""
    write_suite(user_root, "mysuite", broken=True)
    suite_loader.load_suite("mysuite", NodeRegistry())

    assert not [m for m in sys.modules
                if m.startswith("weave_user_plugins.mysuite")]


def test_a_fixed_suite_loads_on_the_retry(user_root):
    suite = write_suite(user_root, "mysuite", broken=True)
    registry = NodeRegistry()
    assert not suite_loader.load_suite("mysuite", registry).ok

    (suite / "nodes" / "zz_broken.py").write_text(
        NODE_SOURCE.format(name="FixedNode"), encoding="utf-8")

    report = suite_loader.load_suite("mysuite", registry)
    assert report.ok
    assert "FixedNode" in report.classes


def test_a_failing_package_init_is_reported_not_raised(user_root):
    write_suite(user_root, "mysuite",
                package_body="raise ImportError('needs llama_cpp')\n")
    report = suite_loader.load_suite("mysuite", NodeRegistry())
    assert not report.ok
    assert any("llama_cpp" in error for error in report.failures.values())


def test_the_global_registry_is_untouched_by_a_dry_run(user_root):
    """@register_node is redirected, not disabled — and the redirection
    has to come back."""
    from weave.registry import NODE_REGISTRY, active_registry

    write_suite(user_root, "mysuite", broken=True)
    suite_loader.load_suite("mysuite", NodeRegistry())

    assert active_registry() is NODE_REGISTRY
    assert NODE_REGISTRY.get_node_class("AlphaNode") is None


# ── the sys.path rule ─────────────────────────────────────────────────────

def test_a_user_suite_is_not_importable_by_bare_name(user_root):
    """The whole reason for spec_from_file_location: a sys.path entry
    would make every file in a user-writable directory ambiently
    importable, and able to shadow a stdlib name by accident."""
    write_suite(user_root, "mysuite")
    suite_loader.load_suite("mysuite", NodeRegistry())

    assert "weave_user_plugins.mysuite" in sys.modules
    assert "mysuite" not in sys.modules
    assert str(user_root) not in sys.path
    with pytest.raises(ImportError):
        __import__("mysuite")


def test_the_reserved_namespace_cannot_import_arbitrary_files(user_root):
    """Its __path__ stays empty; suites are attached one by one."""
    write_suite(user_root, "mysuite")
    (user_root / "elsewhere.py").write_text("BOOM = 1\n", encoding="utf-8")
    suite_loader.load_suite("mysuite", NodeRegistry())

    namespace = sys.modules[suite_loader.USER_PACKAGE_PREFIX]
    assert list(namespace.__path__) == []
    with pytest.raises(ImportError):
        __import__("weave_user_plugins.elsewhere")


# ── package_definitions headless Qt & dotted traversal ────────────────────

def _make_sdk_pkg(root, pkg_root_name, pkg_name):
    pkg = root / pkg_root_name / "plugins" / pkg_name
    pkg.mkdir(parents=True)
    (root / pkg_root_name / "__init__.py").write_text("", encoding="utf-8")
    (root / pkg_root_name / "plugins" / "__init__.py").write_text("", encoding="utf-8")
    (pkg / "__init__.py").write_text(
        textwrap.dedent('''\
            from weave.sdk import node

            @node
            def RootNode(x: float = 1.0) -> float:
                return x
        '''),
        encoding="utf-8",
    )
    (pkg / "extra.py").write_text(
        textwrap.dedent('''\
            from weave.sdk import node

            @node
            def ExtraNode(x: float = 2.0) -> float:
                return x
        '''),
        encoding="utf-8",
    )
    return pkg


def _cleanup_pkg(pkg_root_name, root):
    for mod in [m for m in sys.modules if m == pkg_root_name or m.startswith(pkg_root_name + ".")]:
        del sys.modules[mod]
    root_str = str(root.resolve())
    sys.path[:] = [p for p in sys.path if p != root_str]


def test_package_definitions_skips_widgets_init_without_importing_and_preserves_dotted_name(
    tmp_path, monkeypatch
):
    from weave.sdk import package_definitions

    monkeypatch.setenv("WEAVE_SDK_WORKER", "1")
    pkg_root = "test_pkg_widgets_skip"
    pkg = _make_sdk_pkg(tmp_path, pkg_root, "json")
    (pkg / "widgets").mkdir()
    marker = tmp_path / "widgets_imported.marker"
    (pkg / "widgets" / "__init__.py").write_text(
        f"from pathlib import Path\n"
        f"Path({str(marker)!r}).write_text('imported', encoding='utf-8')\n"
        f"raise ImportError(\"No module named 'PySide6'\", name='PySide6')\n",
        encoding="utf-8",
    )
    (pkg / "widgets" / "panel.py").write_text(
        "raise AssertionError('widgets/panel.py must never be imported')\n",
        encoding="utf-8",
    )
    (pkg / "qt_sub").mkdir()
    (pkg / "qt_sub" / "__init__.py").write_text(
        "raise ImportError(\"No module named 'shiboken6'\", name='shiboken6')\n",
        encoding="utf-8",
    )
    (pkg / "qt_sub" / "child.py").write_text(
        "raise AssertionError('qt_sub/child.py must not be imported')\n",
        encoding="utf-8",
    )
    (pkg / "qt_leaf.py").write_text(
        "raise ImportError(\"No module named 'PySide6.QtCore'\", name='PySide6.QtCore')\n",
        encoding="utf-8",
    )

    try:
        defs = package_definitions(pkg)
        assert [d.__name__ for d in defs] == ["RootNode", "ExtraNode"]
        assert [d.__module__ for d in defs] == [
            f"{pkg_root}.plugins.json",
            f"{pkg_root}.plugins.json.extra",
        ]
        assert not marker.exists()
        assert f"{pkg_root}.plugins.json.widgets" not in sys.modules
        assert f"{pkg_root}.plugins.json.widgets.panel" not in sys.modules
    finally:
        _cleanup_pkg(pkg_root, tmp_path)


@pytest.mark.parametrize("location", ["subpkg_init", "leaf_module"])
def test_package_definitions_propagates_non_qt_import_errors(tmp_path, monkeypatch, location):
    from weave.sdk import package_definitions

    monkeypatch.setenv("WEAVE_SDK_WORKER", "1")
    pkg_root = f"test_pkg_nonqt_{location}"
    pkg = _make_sdk_pkg(tmp_path, pkg_root, "plug")
    if location == "subpkg_init":
        (pkg / "broken_sub").mkdir()
        (pkg / "broken_sub" / "__init__.py").write_text(
            "raise ImportError(\"No module named 'nonexistent_dep_xyz'\", "
            "name='nonexistent_dep_xyz')\n",
            encoding="utf-8",
        )
    else:
        (pkg / "broken_leaf.py").write_text(
            "raise ImportError(\"No module named 'nonexistent_dep_xyz'\", "
            "name='nonexistent_dep_xyz')\n",
            encoding="utf-8",
        )

    try:
        with pytest.raises(ImportError, match="nonexistent_dep_xyz") as exc_info:
            package_definitions(pkg)
        assert exc_info.value.name == "nonexistent_dep_xyz"
    finally:
        _cleanup_pkg(pkg_root, tmp_path)


if __name__ == "__main__":
    raise SystemExit(pytest.main([__file__, "-v"]))

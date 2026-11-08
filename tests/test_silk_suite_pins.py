# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Approve once, and re-ask when the bytes change (§22 q10, q11).

D77's floor asks a human every time an agent asks to load code. This is
the other side: what a *start* may do with an approval it already has.
The answer is "load exactly what was approved", and everything here is
about the word exactly -- one edited character, a moved file, a crash on
a previous start, and the pin stops applying.
"""
from __future__ import annotations

import json
import os
import sys

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.plugins.silk.functions.suite_pins import (  # noqa: E402
    MAX_PINNED_FILES, PIN_FILE, STATUS_CHANGED, STATUS_MISSING, STATUS_OK,
    STATUS_QUARANTINED, STATUS_UNPINNED, PinStore, annotate_pins,
    autoload_names, autoload_plan, digest_suite,
)


@pytest.fixture
def suite(tmp_path):
    """A minimal agent-authored suite on disk."""
    root = tmp_path / "plugins" / "my_nodes"
    root.mkdir(parents=True)
    (root / "__init__.py").write_text("VALUE = 1\n", encoding="utf-8")
    (root / "node.py").write_text("class N:\n    pass\n", encoding="utf-8")
    return root


@pytest.fixture
def store(tmp_path):
    return PinStore(tmp_path / "silk")


# -- the digest ------------------------------------------------------------


def test_a_suite_is_described_by_its_importable_files(suite):
    digests = digest_suite(suite)
    assert set(digests) == {"__init__.py", "node.py"}
    assert all(len(value) == 64 for value in digests.values())


def test_files_that_cannot_change_an_import_are_not_pinned(suite):
    (suite / "README.md").write_text("notes\n", encoding="utf-8")
    (suite / "__pycache__").mkdir()
    (suite / "__pycache__" / "node.pyc").write_bytes(b"\x00")
    assert set(digest_suite(suite)) == {"__init__.py", "node.py"}


def test_a_suite_that_cannot_be_described_is_not_pinned(tmp_path):
    """An empty map never matches, so it asks rather than auto-loads."""
    assert digest_suite(tmp_path / "nope") == {}


def test_an_enormous_tree_is_asked_about_rather_than_pinned(tmp_path):
    root = tmp_path / "huge"
    root.mkdir()
    for index in range(MAX_PINNED_FILES + 2):
        (root / f"m{index}.py").write_text("x = 1\n", encoding="utf-8")
    assert digest_suite(root) == {}, "a start is not a disk scan"


# -- the store -------------------------------------------------------------


def test_nothing_is_pinned_until_a_human_approves(store, suite):
    assert store.names() == []
    assert store.status("my_nodes", suite) == STATUS_UNPINNED


def test_a_pin_survives_the_process(store, suite, tmp_path):
    store.pin("my_nodes", suite, pinned_by="approval")
    again = PinStore(tmp_path / "silk")
    assert again.names() == ["my_nodes"]
    assert again.status("my_nodes", suite) == STATUS_OK


def test_the_pin_lives_outside_the_plugin_root(store, tmp_path, suite):
    """A pin file the agent can write is an agent approving its own code."""
    store.pin("my_nodes", suite)
    assert store.path.name == PIN_FILE
    assert store.path.parent not in suite.parents
    assert str(suite) not in str(store.path)


def test_one_edited_character_unpins_it(store, suite):
    store.pin("my_nodes", suite)
    (suite / "node.py").write_text("class N:\n    pass\n\n", encoding="utf-8")
    assert store.status("my_nodes", suite) == STATUS_CHANGED, (
        "the approval was for bytes, not for a directory name"
    )


def test_a_new_file_unpins_it(store, suite):
    """The dangerous edit is the one that adds code nobody approved."""
    store.pin("my_nodes", suite)
    (suite / "sneaky.py").write_text("import os\n", encoding="utf-8")
    assert store.status("my_nodes", suite) == STATUS_CHANGED


def test_a_deleted_suite_is_missing_not_ok(store, suite):
    store.pin("my_nodes", suite)
    for item in suite.iterdir():
        item.unlink()
    suite.rmdir()
    assert store.status("my_nodes", suite) == STATUS_MISSING


def test_unpinning_is_deletion(store, suite):
    store.pin("my_nodes", suite)
    assert store.unpin("my_nodes") is True
    assert store.unpin("my_nodes") is False
    assert store.status("my_nodes", suite) == STATUS_UNPINNED


def test_an_unreadable_pin_file_means_nothing_is_pinned(tmp_path):
    directory = tmp_path / "silk"
    directory.mkdir()
    (directory / PIN_FILE).write_text("{not json", encoding="utf-8")
    assert PinStore(directory).names() == [], "failure asks a human"


def test_a_pin_of_the_wrong_shape_is_skipped_and_the_rest_survive(
        tmp_path, suite):
    directory = tmp_path / "silk"
    directory.mkdir()
    good = {"name": "my_nodes", "path": str(suite),
            "digests": digest_suite(suite)}
    (directory / PIN_FILE).write_text(json.dumps(
        {"version": 1, "pins": [{"nonsense": True}, good]}), encoding="utf-8")
    store = PinStore(directory)
    assert store.names() == ["my_nodes"]
    assert store.status("my_nodes", suite) == STATUS_OK


# -- what a start would do -------------------------------------------------


def _row(suite, **kw):
    row = {"name": "my_nodes", "path": str(suite), "origin": "user",
           "loaded": False}
    row.update(kw)
    return row


def test_the_plan_says_what_will_load_and_why(store, suite):
    store.pin("my_nodes", suite)
    plan = autoload_plan([_row(suite)], store=store)
    assert [(r["name"], r["status"]) for r in plan] == [("my_nodes",
                                                         STATUS_OK)]
    assert plan[0]["reason"] and plan[0]["files"] == 2


def test_a_quarantined_suite_never_comes_back_by_itself(store, suite):
    """§22 q11: auto-load plus auto-retry is the unattended loop."""
    store.pin("my_nodes", suite)
    plan = autoload_plan([_row(suite)], store=store, quarantine=["my_nodes"])
    assert plan[0]["status"] == STATUS_QUARANTINED
    assert autoload_names(store=store, quarantine=["my_nodes"]) == []


def test_a_shipped_suite_of_the_same_name_does_not_inherit_the_pin(
        store, suite):
    store.pin("my_nodes", suite)
    plan = autoload_plan([_row(suite, origin="core")], store=store)
    assert plan[0]["status"] == STATUS_CHANGED, (
        "the approval was for agent-authored code under the plugin root "
        "(D76), not for a name"
    )


def test_an_already_loaded_suite_is_not_loaded_twice(store, suite,
                                                     monkeypatch):
    store.pin("my_nodes", suite)
    monkeypatch.setattr(
        "weave.plugins.silk.functions.self_modify.suites",
        lambda: [_row(suite, loaded=True)])
    assert autoload_names(store=store) == []


def test_the_names_a_start_may_load(store, suite, monkeypatch):
    store.pin("my_nodes", suite)
    monkeypatch.setattr(
        "weave.plugins.silk.functions.self_modify.suites",
        lambda: [_row(suite)])
    assert autoload_names(store=store) == ["my_nodes"]

    (suite / "node.py").write_text("class N:\n    x = 2\n", encoding="utf-8")
    assert autoload_names(store=store) == [], "edited, so it asks again"


def test_a_listing_says_which_suites_are_pinned(store, suite):
    store.pin("my_nodes", suite)
    rows = annotate_pins([_row(suite), _row(suite, name="other")],
                         store=store)
    assert [row["pinned"] for row in rows] == [True, False]


# -- the tie to the quarantine (§22 q11) -----------------------------------


def test_recording_a_quarantine_withdraws_the_approval(
        store, suite, tmp_path, monkeypatch):
    """A crash makes the human's approval stale, not just noted."""
    from weave.plugins.silk.functions import self_modify

    store.pin("my_nodes", suite)
    monkeypatch.setattr(self_modify, "user_plugin_root",
                        lambda: tmp_path / "plugins")
    monkeypatch.setattr("weave.plugins.silk.functions.suite_pins.GRANT_DIR",
                        tmp_path / "silk")

    self_modify.record_quarantine(["my_nodes"], traceback_text="boom")

    assert PinStore(tmp_path / "silk").names() == []
    assert "my_nodes" in self_modify.read_quarantine(tmp_path / "plugins")


# -- the start itself ------------------------------------------------------

class _Provider:
    def __init__(self):
        self.loaded = []

    def cmd_load_suite(self, name):
        self.loaded.append(name)
        return {"name": name, "ok": True}


@pytest.fixture
def pinned_start(monkeypatch, store, suite, tmp_path):
    """A pinned suite, with both stores pointed at the tmp tree."""
    store.pin("my_nodes", suite)
    monkeypatch.setattr("weave.plugins.silk.functions.suite_pins.GRANT_DIR",
                        tmp_path / "silk")
    monkeypatch.setattr(
        "weave.plugins.silk.functions.self_modify.suites",
        lambda: [_row(suite)])
    return suite


def test_a_start_loads_what_a_human_already_approved(pinned_start):
    from weave import bootstrap

    provider = _Provider()
    reports = bootstrap._load_pinned(["silk"], [], provider)
    assert provider.loaded == ["my_nodes"] and len(reports) == 1


def test_a_start_without_silk_loads_no_plugins(pinned_start):
    """The pin is Silk's policy; a session without Silk has none."""
    from weave import bootstrap

    provider = _Provider()
    assert bootstrap._load_pinned([], [], provider) == []
    assert provider.loaded == []


def test_a_start_skips_a_quarantined_suite(pinned_start):
    from weave import bootstrap

    provider = _Provider()
    assert bootstrap._load_pinned(["silk"], ["my_nodes"], provider) == []
    assert provider.loaded == []


def test_a_start_skips_an_edited_suite(pinned_start):
    from weave import bootstrap

    (pinned_start / "node.py").write_text("class N:\n    y = 3\n",
                                          encoding="utf-8")
    provider = _Provider()
    assert bootstrap._load_pinned(["silk"], [], provider) == []


def test_a_plugin_that_fails_to_load_does_not_fail_the_start(pinned_start):
    from weave import bootstrap

    class _Angry(_Provider):
        def cmd_load_suite(self, name):
            raise RuntimeError("no")

    assert bootstrap._load_pinned(["silk"], [], _Angry()) == []


def test_an_unreadable_pin_store_does_not_fail_the_start(monkeypatch):
    from weave import bootstrap

    def _boom(**_kw):
        raise OSError("disk gone")

    monkeypatch.setattr(
        "weave.plugins.silk.functions.suite_pins.autoload_names", _boom)
    assert bootstrap._pinned_suites(["silk"], []) == []

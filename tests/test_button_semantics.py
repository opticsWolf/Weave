# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The semantic buttons resolve every icon they promise.

``SyncButton`` and ``SyncToolButton`` map a label to a Tabler stem and
a tone.  Nothing checks that mapping at import time: a stem that does
not exist in ``weave/resources/widget_icons`` yields ``None`` from
``get_or_none`` and the button simply comes up without an icon.  On a
labelled button that is a cosmetic loss; on an icon-only tool button
there is nothing left to read.

Eight entries in ``SyncButton`` had been naming Material Symbols
("check_circle", "person_add", "restart_alt", ...) rather than Tabler
outline stems, which is exactly the failure this file makes loud.
"""

from __future__ import annotations

import pathlib

import pytest

ICON_DIR = pathlib.Path(__file__).resolve().parents[1] / "weave" / "resources" / "widget_icons"


def _widgets():
    from weave.widgets.sync_button import SyncButton
    from weave.library.sync_tool_button.widgets.sync_tool_button import SyncToolButton
    return [SyncButton, SyncToolButton]


def _ids(cls):
    return cls.__name__


@pytest.fixture(scope="module")
def stems():
    return {p.stem for p in ICON_DIR.glob("*.svg")}


@pytest.mark.parametrize("cls", _widgets(), ids=_ids)
def test_every_mapped_icon_exists_on_disk(cls, stems):
    missing = sorted({icon for icon, _ in cls.SEMANTIC_MAP.values()} - stems)
    assert not missing, (
        f"{cls.__name__} maps labels to stems with no SVG in {ICON_DIR.name}: "
        f"{missing}")


@pytest.mark.parametrize("cls", _widgets(), ids=_ids)
def test_the_flat_map_is_exactly_the_categories(cls):
    """A label that only exists in one of the two is a label that lies.

    The gallery nodes iterate the categories and the widget looks up the
    flat map, so the two disagreeing means a button renders with a label
    the widget will not recognise.
    """
    flat = {label: spec
            for group in cls.SEMANTIC_CATEGORIES.values()
            for label, spec in group.items()}
    assert flat == cls.SEMANTIC_MAP


@pytest.mark.parametrize("cls", _widgets(), ids=_ids)
def test_no_label_sits_in_two_categories(cls):
    """Flattening keeps the last one silently; better to not have two."""
    seen, dupes = set(), []
    for name, group in cls.SEMANTIC_CATEGORIES.items():
        for label in group:
            if label in seen:
                dupes.append((label, name))
            seen.add(label)
    assert not dupes, f"{cls.__name__}: duplicated labels {dupes}"


@pytest.mark.parametrize("cls", _widgets(), ids=_ids)
def test_tones_are_hex_or_the_theme_default(cls):
    bad = {label: colour
           for label, (_, colour) in cls.SEMANTIC_MAP.items()
           if colour is not None
           and not (colour.startswith("#") and len(colour) == 7)}
    assert not bad, f"{cls.__name__}: not a 6-digit hex colour: {bad}"


@pytest.mark.parametrize("cls", _widgets(), ids=_ids)
def test_every_button_actually_renders_its_icon(qapp_or_skip, cls):
    """The end of the chain: label in, QIcon out, for every entry.

    ``test_every_mapped_icon_exists_on_disk`` proves the file is there;
    this proves the widget finds it, which is a different claim -- it
    goes through the provider, the loader's lazy read and the tint.
    """
    blank = []
    for label in cls.SEMANTIC_MAP:
        btn = cls(initial_text=label)
        try:
            if btn.icon().isNull():
                blank.append(label)
        finally:
            btn.deleteLater()
    assert not blank, f"{cls.__name__}: no icon rendered for {blank}"


@pytest.fixture(scope="module")
def qapp_or_skip():
    from PySide6.QtWidgets import QApplication
    app = QApplication.instance() or QApplication([])
    yield app

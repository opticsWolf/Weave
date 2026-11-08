# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Shared widget toolkit — the reusable building blocks imported by nodes
across more than one feature/suite (e.g. ``separator_line``,
``sync_button``, ``composite_value``, ``path_picker``, the markdown pair).
Import the concrete modules directly (e.g. ``weave.widgets.sync_button``).

A widget used by only one feature does *not* belong here — it lives next
to that feature's nodes (a suite's private ``widgets/`` package).
"""

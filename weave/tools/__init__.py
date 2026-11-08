# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Command-line entry points that run *outside* a Weave session.

Everything here is meant to be invoked as ``python -m weave.tools.<x>``
in its own interpreter.  That is the point: a tool that has to run in
the session it is checking cannot report on a crash of that session.
"""

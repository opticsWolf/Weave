# -*- coding: utf-8 -*-
"""Deprecated location — weave.serializer moved to weave.canvas.serializer.

This shim aliases the module in sys.modules so the old and new
import paths resolve to the *same* module object.  Update imports to
weave.canvas.serializer; this file will be removed in a future release.
"""
import importlib
import sys

sys.modules[__name__] = importlib.import_module("weave.canvas.serializer")

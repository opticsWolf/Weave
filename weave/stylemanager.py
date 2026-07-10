# -*- coding: utf-8 -*-
"""Deprecated location — weave.stylemanager moved to weave.themes.stylemanager.

This shim aliases the module in sys.modules so the old and new
import paths resolve to the *same* module object.  Update imports to
weave.themes.stylemanager; this file will be removed in a future release.
"""
import importlib
import sys

sys.modules[__name__] = importlib.import_module("weave.themes.stylemanager")

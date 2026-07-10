# -*- coding: utf-8 -*-
"""Deprecated location — weave.multiprocessingnodes moved to weave.node.multiprocessingnodes.

This shim aliases the module in sys.modules so the old and new
import paths resolve to the *same* module object.  Update imports to
weave.node.multiprocessingnodes; this file will be removed in a future release.
"""
import importlib
import sys

sys.modules[__name__] = importlib.import_module("weave.node.multiprocessingnodes")

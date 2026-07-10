# -*- coding: utf-8 -*-
"""Deprecated location — weave.threadednodes moved to weave.node.threadednodes.

This shim aliases the module in sys.modules so the old and new
import paths resolve to the *same* module object.  Update imports to
weave.node.threadednodes; this file will be removed in a future release.
"""
import importlib
import sys

sys.modules[__name__] = importlib.import_module("weave.node.threadednodes")

# -*- coding: utf-8 -*-
"""Deprecated location — weave.portutils moved to weave.node.portutils.

This shim aliases the module in sys.modules so the old and new
import paths resolve to the *same* module object.  Update imports to
weave.node.portutils; this file will be removed in a future release.
"""
import importlib
import sys

sys.modules[__name__] = importlib.import_module("weave.node.portutils")

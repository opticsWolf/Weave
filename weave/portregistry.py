# -*- coding: utf-8 -*-
"""Deprecated location — weave.portregistry moved to weave.node.portregistry.

This shim aliases the module in sys.modules so the old and new
import paths resolve to the *same* module object.  Update imports to
weave.node.portregistry; this file will be removed in a future release.
"""
import importlib
import sys

sys.modules[__name__] = importlib.import_module("weave.node.portregistry")

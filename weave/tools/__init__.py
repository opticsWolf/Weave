# -*- coding: utf-8 -*-
"""Command-line entry points that run *outside* a Weave session.

Everything here is meant to be invoked as ``python -m weave.tools.<x>``
in its own interpreter.  That is the point: a tool that has to run in
the session it is checking cannot report on a crash of that session.
"""

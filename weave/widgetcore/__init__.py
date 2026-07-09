# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

WidgetCore layer: contract-first binding of Qt widgets to node ports.
"""

from weave.widgetcore.widgetcore import WidgetCore
from weave.widgetcore.widgetcore_port_models import PortRole

__all__ = ["WidgetCore", "PortRole"]

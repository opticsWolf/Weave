# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_correlation_nodes.py
--------------------------
Correlation & Covariance nodes for NumPy arrays.
Leverages `scipy.stats` and `scipy.signal` for rigorous statistical testing.
Adheres to Weave Framework Custom Node V6 Rules.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

try:
    import scipy.stats as stats
    import scipy.signal as signal
    HAS_SCIPY = True
except ImportError:
    HAS_SCIPY = False

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import QComboBox, QFormLayout, QLabel

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.default_widgets.seperator_line import SeparatorLine


# ══════════════════════════════════════════════════════════════════════════════
# NumpyCorrelationNode
# ══════════════════════════════════════════════════════════════════════════════

_CORR_OPS = [
    "Pearson (1D Pairwise)",
    "Spearman (1D Pairwise)",
    "Kendall Tau (1D Pairwise)",
    "Pearson Matrix (2D)",
    "Spearman Matrix (2D)",
]

@register_node
class NumpyCorrelationNode(ThreadedNode):
    """
    Computes correlation coefficients and p-values using Scipy.
    Threaded execution per V6 §1.
    """
    
    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Correlation"
    node_description:  ClassVar[Optional[str]]       = "Pearson, Spearman, and Kendall Tau correlation with p-values"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "scipy", "statistics", "correlation", "pearson", "spearman"]
    node_icon:         ClassVar[Optional[str]]       = "chart-covariate"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Correlation", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Add ports per V6 §2
        self.add_input("A", datatype="ndarray")
        self.add_input("B", datatype="ndarray")
        self.inputs[-1]._auto_disable = True # B remains optional for matrices

        self.add_output("statistic", datatype="ndarray")
        self.add_output("p_value", datatype="ndarray")

        # 2. Layout + WidgetCore per V6 §3
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Widgets & Registration per V6 §3 & §5
        self._combo_op = QComboBox()
        self._combo_op.addItems(_CORR_OPS)
        form.addRow("Method:", self._combo_op)
        self._widget_core.register_widget(
            "op", self._combo_op,
            role=PortRole.INTERNAL, datatype="string", default=_CORR_OPS[0],
            add_to_layout=False,
        )

        # Footer Section
        form.addRow(SeparatorLine())
        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        self._label_status.setMinimumWidth(160)
        form.addRow(self._label_status)
        
        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, datatype="str", default="Idle",
            add_to_layout=False,
        )

        # 4. Mount per V6 §3
        self.set_content_widget(self._widget_core)

        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        # Cross-thread wiring for V6 status updates
        self.status_updated.connect(self._on_status_updated)
        
        if not HAS_SCIPY:
            self.status_updated.emit("Error: scipy missing")
        
        self.on_ui_change()

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        """V6 §7: Cosmetic UI update via push_display bypass."""
        try:
            self._widget_core.push_display("status", text)
        except RuntimeError:
            pass

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Strict I/O contract evaluation per V6 §6."""
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled() or not HAS_SCIPY:
            return {"statistic": _EMPTY, "p_value": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self.status_updated.emit("Waiting for A")
                return {"statistic": _EMPTY, "p_value": _EMPTY}
            
            A = np.asarray(A_raw)
            B_raw = inputs.get("B")
            B = np.asarray(B_raw) if B_raw is not None else None

            op = str(inputs.get("op", _CORR_OPS[0]))
            stat, pval = _EMPTY, _EMPTY

            if "Pairwise" in op:
                if B is None:
                    self.status_updated.emit("Pairwise requires A & B")
                    return {"statistic": _EMPTY, "p_value": _EMPTY}
                
                A_flat, B_flat = A.ravel(), B.ravel()
                if A_flat.size != B_flat.size:
                    self.status_updated.emit(f"Mismatch: {A_flat.size} vs {B_flat.size}")
                    return {"statistic": _EMPTY, "p_value": _EMPTY}

                if "Pearson" in op:
                    res = stats.pearsonr(A_flat, B_flat)
                    stat, pval = np.array(res.statistic), np.array(res.pvalue)
                elif "Spearman" in op:
                    res = stats.spearmanr(A_flat, B_flat)
                    stat, pval = np.array(res.statistic), np.array(res.pvalue)
                elif "Kendall" in op:
                    res = stats.kendalltau(A_flat, B_flat)
                    stat, pval = np.array(res.statistic), np.array(res.pvalue)

            else:  # Matrix Modes
                if "Pearson" in op:
                    stat = np.corrcoef(A, y=B)
                    pval = np.full_like(stat, np.nan) 
                elif "Spearman" in op:
                    res = stats.spearmanr(A, b=B, axis=1)
                    stat, pval = np.asarray(res.statistic), np.asarray(res.pvalue)

            if self.is_compute_cancelled():
                return {"statistic": _EMPTY, "p_value": _EMPTY}

            shape_str = "×".join(str(d) for d in stat.shape) or "scalar"
            self.status_updated.emit(f"Shape: ({shape_str})\nTest Complete")
            
            return {"statistic": stat, "p_value": pval}

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"statistic": _EMPTY, "p_value": _EMPTY}

    def on_evaluate_finished(self) -> None:
        """Main thread completion hook per V6 §8."""
        super().on_evaluate_finished()
        stat = self._get_cached_value("statistic")
        pval = self._get_cached_value("p_value")
        if stat is not None:
            self.result_changed.emit({"statistic": stat, "p_value": pval})

    def cleanup(self) -> None:
        """Teardown hooks per V6 §8."""
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# NumpyCovarianceNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyCovarianceNode(ThreadedNode):
    """Estimates the covariance matrix. Adheres to V6 rules."""
    
    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Covariance Matrix"
    node_description:  ClassVar[Optional[str]]       = "Computes the covariance matrix with bias and rowvar controls"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "statistics", "covariance", "matrix", "variance"]
    node_icon:         ClassVar[Optional[str]]       = "chart-covariate"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Covariance Matrix", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("A", datatype="ndarray")
        self.add_input("B", datatype="ndarray")
        self.inputs[-1]._auto_disable = True

        self.add_output("covariance", datatype="ndarray")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._combo_rowvar = QComboBox()
        self._combo_rowvar.addItems(["True (Rows are variables)", "False (Columns are variables)"])
        form.addRow("Rowvar:", self._combo_rowvar)
        self._widget_core.register_widget(
            "rowvar", self._combo_rowvar,
            role=PortRole.INTERNAL, datatype="string", default="True (Rows are variables)",
            add_to_layout=False,
        )

        self._combo_bias = QComboBox()
        self._combo_bias.addItems(["Sample (N-1)", "Population (N)"])
        form.addRow("Normalization:", self._combo_bias)
        self._widget_core.register_widget(
            "bias", self._combo_bias,
            role=PortRole.INTERNAL, datatype="string", default="Sample (N-1)",
            add_to_layout=False,
        )

        # Footer
        form.addRow(SeparatorLine())
        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        form.addRow(self._label_status)
        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, datatype="str", default="Idle",
            add_to_layout=False,
        )

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        self.status_updated.connect(self._on_status_updated)
        self.on_ui_change()

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        try:
            self._widget_core.push_display("status", text)
        except RuntimeError:
            pass

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled():
            return {"covariance": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self.status_updated.emit("Waiting for A")
                return {"covariance": _EMPTY}
            
            A = np.asarray(A_raw)
            B_raw = inputs.get("B")
            B = np.asarray(B_raw) if B_raw is not None else None

            rowvar = "True" in str(inputs.get("rowvar", "True"))
            bias = "Population" in str(inputs.get("bias", "Sample"))

            cov_matrix = np.cov(A, y=B, rowvar=rowvar, bias=bias)

            if self.is_compute_cancelled():
                return {"covariance": _EMPTY}

            shape_str = "×".join(str(d) for d in cov_matrix.shape) or "scalar"
            self.status_updated.emit(f"Shape: ({shape_str})")
            return {"covariance": cov_matrix}

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"covariance": _EMPTY}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        cov = self._get_cached_value("covariance")
        if cov is not None:
            self.result_changed.emit(cov)

    def cleanup(self) -> None:
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# NumpyCrossCorrelationNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyCrossCorrelationNode(ThreadedNode):
    """Computes cross-correlation of two sequences. Adheres to V6 rules."""
    
    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Cross-Correlation"
    node_description:  ClassVar[Optional[str]]       = "Signal cross-correlation of two sequences with computed lags"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "scipy", "signal", "cross-correlation", "lags", "time-series"]
    node_icon:         ClassVar[Optional[str]]       = "chart-covariate"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Cross-Correlation", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("A", datatype="ndarray")
        self.add_input("B", datatype="ndarray")

        self.add_output("correlation", datatype="ndarray")
        self.add_output("lags", datatype="ndarray")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._combo_mode = QComboBox()
        self._combo_mode.addItems(["full", "valid", "same"])
        form.addRow("Mode:", self._combo_mode)
        self._widget_core.register_widget(
            "mode", self._combo_mode,
            role=PortRole.INTERNAL, datatype="string", default="full",
            add_to_layout=False,
        )

        self._combo_method = QComboBox()
        self._combo_method.addItems(["auto", "fft", "direct"])
        form.addRow("Method:", self._combo_method)
        self._widget_core.register_widget(
            "method", self._combo_method,
            role=PortRole.INTERNAL, datatype="string", default="auto",
            add_to_layout=False,
        )

        # Footer
        form.addRow(SeparatorLine())
        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        form.addRow(self._label_status)
        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, datatype="str", default="Idle",
            add_to_layout=False,
        )

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        self.status_updated.connect(self._on_status_updated)
        
        if not HAS_SCIPY:
            self.status_updated.emit("Error: scipy missing")
            
        self.on_ui_change()

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        try:
            self._widget_core.push_display("status", text)
        except RuntimeError:
            pass

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled() or not HAS_SCIPY:
            return {"correlation": _EMPTY, "lags": _EMPTY}

        try:
            A_raw = inputs.get("A")
            B_raw = inputs.get("B")

            if A_raw is None or B_raw is None:
                self.status_updated.emit("Waiting for A and B")
                return {"correlation": _EMPTY, "lags": _EMPTY}
            
            A = np.asarray(A_raw).ravel()
            B = np.asarray(B_raw).ravel()

            mode = str(inputs.get("mode", "full"))
            method = str(inputs.get("method", "auto"))

            corr = signal.correlate(A, B, mode=mode, method=method)
            lags = signal.correlation_lags(A.size, B.size, mode=mode)

            if self.is_compute_cancelled():
                return {"correlation": _EMPTY, "lags": _EMPTY}

            self.status_updated.emit(f"Len: {corr.size}\nLags evaluated")
            return {"correlation": corr, "lags": lags}

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"correlation": _EMPTY, "lags": _EMPTY}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        corr = self._get_cached_value("correlation")
        lags = self._get_cached_value("lags")
        if corr is not None:
            self.result_changed.emit({"correlation": corr, "lags": lags})

    def cleanup(self) -> None:
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()
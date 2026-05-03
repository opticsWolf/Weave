# -*- coding: utf-8 -*-
"""GGUF Simple Loader Module.

Provides a thread-safe node for loading GGUF Large Language Models via 
llama.cpp. Integrates the universal PathPickerWidget for robust file selection
and automatic widget state synchronization.
"""

import gc
from pathlib import Path
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Slot
from PySide6.QtWidgets import (
    QSpinBox, QFormLayout, QPushButton, 
    QFrame, QLabel, QComboBox, QCheckBox
)

from weave.basenode import BaseControlNode
from weave.widgetcore import WidgetCore, PortRole
from weave.threadednodes import ThreadedManualNode
from weave.noderegistry import register_node
from weave.logger import get_logger
from weave.node import VerticalSizePolicy
from weave.custome_widgets.pathpicker_widget import PathPickerWidget

log = get_logger("GGUFLoader")

# ==============================================================================
# Custom Port Type Registration
# ==============================================================================

GGUF_MODEL_TYPE = BaseControlNode.register_port_type(
    name="gguf_model",
    python_type=dict,
    color_index=232,           
    type_id=None,               
    default=lambda: {},         
    validator=lambda v: bool(v) and isinstance(v, dict) 
                        and v.get("backend") == "gguf" 
                        and "model" in v,
    formatter=lambda v: f"<GGUF {v['model'].__class__.__name__}>" if isinstance(v, dict) else str(v),
    casts_to={},                
)

# --- Dependency Guards ---
try:
    from llama_cpp import Llama
    LLAMA_CPP_AVAILABLE = True
except ImportError:
    LLAMA_CPP_AVAILABLE = False

# --- Helpers ---
def _make_separator() -> QFrame:
    """Creates a horizontal line separator for the UI."""
    sep = QFrame()
    sep.setFrameShape(QFrame.Shape.HLine)
    sep.setFrameShadow(QFrame.Shadow.Sunken)
    return sep


# ==============================================================================
# GGUF Loader Node
# ==============================================================================

@register_node
class GGUFSimpleLoaderNode(ThreadedManualNode):
    """Loads LLM models via GGUF format using llama.cpp on a worker thread."""

    node_class:        ClassVar[str]                 = "AI"
    node_subclass:     ClassVar[str]                 = "Loaders"
    node_name:         ClassVar[Optional[str]]       = "GGUF Simple Loader"
    node_description:  ClassVar[Optional[str]]       = "Loads GGUF models via llama.cpp."
    node_tags:         ClassVar[Optional[List[str]]] = ["llama", "llm", "gguf", "inference"]
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "GGUF Loader", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        
        # Define Input/Output Ports
        self.add_input("model_path", datatype="str")
        self.add_output("model_obj", datatype="gguf_model")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        
        # 1. Base Options: Model Path (Using PathPickerWidget)
        self.path_picker = PathPickerWidget(mode="file", filters=["*.gguf", "*.bin", "All Files (*)"])
        form.addRow("Model Path:", self.path_picker)
        
        # Safely register the custom widget mapping its explicit getters, setters, and signals
        self._widget_core.register_widget(
            "model_path", 
            self.path_picker, 
            role=PortRole.BIDIRECTIONAL, 
            datatype="str", 
            default="", 
            getter=self.path_picker.get_path,
            setter=self.path_picker.set_path,
            change_signal_name="path_changed",
            add_to_layout=False
        )

        self._combo_mode = QComboBox()
        self._combo_mode.addItem("Simple", userData="simple")
        self._combo_mode.addItem("Advanced", userData="advanced")
        form.addRow("Settings Mode:", self._combo_mode)
        self._widget_core.register_widget(
            "mode", self._combo_mode,
            role=PortRole.INTERNAL, datatype="str", default="simple", add_to_layout=False
        )

        self.spin_gpu = QSpinBox()
        self.spin_gpu.setRange(-1, 256)
        self.spin_gpu.setValue(-1)
        form.addRow("GPU Layers:", self.spin_gpu)
        self._widget_core.register_widget(
            "gpu_layers", self.spin_gpu, 
            role=PortRole.INTERNAL, datatype="int", default=-1, add_to_layout=False
        )

        self.spin_ctx = QSpinBox()
        self.spin_ctx.setRange(512, 1048576)
        self.spin_ctx.setValue(4096)
        self.spin_ctx.setSingleStep(512)
        form.addRow("Context:", self.spin_ctx)
        self._widget_core.register_widget(
            "n_ctx", self.spin_ctx, 
            role=PortRole.INTERNAL, datatype="int", default=4096, add_to_layout=False
        )

        # 2. Advanced Options (Hidden by default)
        
        # Chat Format Override (Bypasses Jinja parsing bugs)
        self._lbl_chat_fmt = QLabel("Chat Format:")
        self.combo_chat_fmt = QComboBox()
        self.combo_chat_fmt.addItems(["auto", "chatml", "llama-3", "llama-2", "mistral-instruct", "zephyr", "alpaca"])
        self.combo_chat_fmt.setToolTip("Overrides the embedded chat template. Helps fix Jinja parsing errors.")
        form.addRow(self._lbl_chat_fmt, self.combo_chat_fmt)
        self._widget_core.register_widget(
            "chat_format", self.combo_chat_fmt,
            role=PortRole.INTERNAL, datatype="str", default="auto", add_to_layout=False
        )

        self._lbl_threads = QLabel("CPU Threads:")
        self.spin_threads = QSpinBox()
        self.spin_threads.setRange(-1, 128)
        self.spin_threads.setValue(-1)
        form.addRow(self._lbl_threads, self.spin_threads)
        self._widget_core.register_widget(
            "n_threads", self.spin_threads,
            role=PortRole.INTERNAL, datatype="int", default=-1, add_to_layout=False
        )

        self._lbl_batch = QLabel("Batch Size:")
        self.spin_batch = QSpinBox()
        self.spin_batch.setRange(1, 8192)
        self.spin_batch.setValue(512)
        self.spin_batch.setSingleStep(128)
        form.addRow(self._lbl_batch, self.spin_batch)
        self._widget_core.register_widget(
            "n_batch", self.spin_batch,
            role=PortRole.INTERNAL, datatype="int", default=512, add_to_layout=False
        )

        self._lbl_flash = QLabel("Flash Attention:")
        self.chk_flash = QCheckBox()
        self.chk_flash.setChecked(False)
        form.addRow(self._lbl_flash, self.chk_flash)
        self._widget_core.register_widget(
            "flash_attn", self.chk_flash,
            role=PortRole.INTERNAL, datatype="bool", default=False, add_to_layout=False
        )

        self._lbl_mmap = QLabel("Use mmap():")
        self.chk_mmap = QCheckBox()
        self.chk_mmap.setChecked(True)
        form.addRow(self._lbl_mmap, self.chk_mmap)
        self._widget_core.register_widget(
            "use_mmap", self.chk_mmap,
            role=PortRole.INTERNAL, datatype="bool", default=True, add_to_layout=False
        )

        # 3. Status Label for VRAM Feedback
        form.addRow(_make_separator())
        self._label_status = QLabel("Select a model to estimate VRAM.")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        self._label_status.setMinimumWidth(160)
        form.addRow("Info:", self._label_status)

        self.btn_load = QPushButton("Load GGUF")
        self.btn_load.clicked.connect(self.execute)
        form.addRow("", self.btn_load)

        # Wire signals (including port_value_written for undo safety)
        self._widget_core.value_changed.connect(self._on_value_changed)
        self._widget_core.port_value_written.connect(self._on_port_value_written)

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
            
        # Initial UI sync
        self._sync_mode_visibility()

    def _sync_mode_visibility(self) -> None:
        """Shows or hides advanced options based on the combo box state."""
        is_adv = self._combo_mode.currentData() == "advanced"
        self._lbl_chat_fmt.setVisible(is_adv)
        self.combo_chat_fmt.setVisible(is_adv)
        self._lbl_threads.setVisible(is_adv)
        self.spin_threads.setVisible(is_adv)
        self._lbl_batch.setVisible(is_adv)
        self.spin_batch.setVisible(is_adv)
        self._lbl_flash.setVisible(is_adv)
        self.chk_flash.setVisible(is_adv)
        self._lbl_mmap.setVisible(is_adv)
        self.chk_mmap.setVisible(is_adv)
        
        # Tell the layout system that the content extent has changed
        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

    def _update_estimation(self) -> None:
        """Update the VRAM estimation label dynamically."""
        path_str = self.path_picker.get_path()
        n_ctx = self.spin_ctx.value()
        
        if not path_str:
            self._label_status.setText("No model selected.")
            return
            
        path = Path(path_str)
        if not path.exists():
            self._label_status.setText("File not found.")
            return
            
        try:
            size_gb = path.stat().st_size / (1024**3)
            # Heuristic: ~125MB per 1024 tokens for KV cache (typical for 7B)
            kv_cache_gb = (n_ctx / 1024) * 0.125
            total_est = size_gb + kv_cache_gb
            
            self._label_status.setText(
                f"Base Model: ~{size_gb:.2f} GB\n"
                f"KV Cache: ~{kv_cache_gb:.2f} GB\n"
                f"Est. VRAM/RAM: ~{total_est:.2f} GB"
            )
        except Exception:
            self._label_status.setText("Could not estimate size.")

    @Slot(str)
    def _on_value_changed(self, port_name: str) -> None:
        """Handle UI changes and mark the node dirty."""
        if port_name == "mode":
            self._sync_mode_visibility()
        self._update_estimation()
        self.on_ui_change()

    @Slot(str, object)
    def _on_port_value_written(self, port_name: str, value: Any) -> None:
        """Handle programmatic writes (like Undo/Redo) without triggering re-evals."""
        if port_name == "mode":
            self._sync_mode_visibility()
        self._update_estimation()

    def execute(self) -> None:
        if self._is_computing:
            log.info("Requesting load cancellation...")
            self.cancel_compute()
        else:
            self.btn_load.setText("Loading (Click to Cancel)...")
            super().execute()

    def _update_button_idle(self) -> None:
        self.btn_load.setText("Load GGUF")

    def on_evaluate_finished(self) -> None:
        self._update_button_idle()
        super().on_evaluate_finished()

    def _cleanup_after_worker(self) -> None:
        self._update_button_idle()
        super()._cleanup_after_worker()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if not LLAMA_CPP_AVAILABLE:
            self.compute_error.emit("llama-cpp-python is not installed.")
            return {"model_obj": None}

        model_path = inputs.get("model_path", "")
        gpu_layers = inputs.get("gpu_layers", -1)
        n_ctx = inputs.get("n_ctx", 4096)
        n_threads = inputs.get("n_threads", -1)
        n_batch = inputs.get("n_batch", 512)
        flash_attn = inputs.get("flash_attn", False)
        use_mmap = inputs.get("use_mmap", True)
        
        chat_format = inputs.get("chat_format", "auto")
        chat_format_arg = None if chat_format == "auto" else chat_format

        # Re-map -1 for threads to None (llama.cpp default behavior)
        threads_arg = None if n_threads == -1 else n_threads

        if not model_path or not Path(model_path).exists():
            self.compute_error.emit(f"Invalid path: {model_path}")
            return {"model_obj": None}

        if self.is_compute_cancelled():
            return {"model_obj": None}

        log.info(f"Loading GGUF model from {model_path}...")
        
        try:
            model = Llama(
                model_path=model_path,
                n_ctx=n_ctx,
                n_gpu_layers=gpu_layers,
                n_threads=threads_arg,
                n_batch=n_batch,
                flash_attn=flash_attn,
                use_mmap=use_mmap,
                chat_format=chat_format_arg,
                verbose=False
            )
            return {"model_obj": {"backend": "gguf", "model": model}}
        except Exception as e:
            error_msg = str(e)
            # Handle Jinja loopcontrols 'continue' tag error internally
            if "unknown tag 'continue'" in error_msg and chat_format_arg is None:
                log.warning("Jinja parsing failed on 'continue' tag. Retrying with chat_format='chatml' bypass...")
                try:
                    model = Llama(
                        model_path=model_path,
                        n_ctx=n_ctx,
                        n_gpu_layers=gpu_layers,
                        n_threads=threads_arg,
                        n_batch=n_batch,
                        flash_attn=flash_attn,
                        use_mmap=use_mmap,
                        chat_format="chatml", # Bypass template parser with explicit fallback
                        verbose=False
                    )
                    log.info("Fallback load successful.")
                    return {"model_obj": {"backend": "gguf", "model": model}}
                except Exception as fallback_e:
                    self.compute_error.emit(str(fallback_e))
                    log.error(f"Failed to load GGUF model on fallback: {fallback_e}")
                    return {"model_obj": None}
            else:
                self.compute_error.emit(error_msg)
                log.error(f"Failed to load GGUF model: {error_msg}")
                return {"model_obj": None}

    def cleanup(self) -> None:
        self.cancel_compute()
        cached_val = self._get_cached_value("model_obj")
        if cached_val is not None:
            if "model" in cached_val:
                del cached_val["model"]
        gc.collect()
        super().cleanup()
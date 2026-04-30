# -*- coding: utf-8 -*-
"""GGUF LLM Loader Module.

Provides a specialized, thread-safe node for loading Large Language Models 
via the GGUF format using llama.cpp. Registers a distinct custom port type 
to enforce strict backend compatibility in the dataflow graph.
"""

import gc
import threading
from pathlib import Path
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Slot
from PySide6.QtWidgets import (
    QCheckBox,
    QComboBox,
    QFormLayout,
    QLabel,
    QPushButton,
    QSpinBox,
    QWidget,
)

from weave.basenode import BaseControlNode
from weave.widgetcore import WidgetCore, PortRole
from weave.threadednodes import ThreadedManualNode
from weave.noderegistry import register_node
from weave.logger import get_logger
from weave.node import VerticalSizePolicy
from weave.custome_widgets.pathpickerwidget import PathPickerWidget

log = get_logger("GGUFLNode")

# ==============================================================================
# Custom Port Type Registration (Strict Backend Separation)
# ==============================================================================

GGUF_MODEL_TYPE = BaseControlNode.register_port_type(
    name="gguf_model",
    python_type=dict,
    color_index=232,           
    type_id=None,               
    default=lambda: {},         
    validator=lambda v: bool(v) and isinstance(v, dict) 
                        and v.get("backend") == "gguf" 
                        and ("model" in v or "pool" in v),
    formatter=lambda v: f"<GGUF Pool/Model>" if isinstance(v, dict) else str(v),
    casts_to={},                
)

# --- Dependency Guards ---
try:
    from llama_cpp import Llama
    LLAMA_CPP_AVAILABLE = True
except ImportError:
    LLAMA_CPP_AVAILABLE = False
    Llama = Any # Type hinting fallback

# --- Helpers ---
def _make_separator() -> QWidget:
    """Creates a horizontal line separator for the UI."""
    from PySide6.QtWidgets import QFrame
    sep = QFrame()
    sep.setFrameShape(QFrame.Shape.HLine)
    sep.setFrameShadow(QFrame.Shadow.Sunken)
    return sep

# ==============================================================================
# Model Pool (Lazy Init, Thread-safe Weight Sharing & KV Isolation)
# ==============================================================================

class GGUFModelPool:
    """Thread-safe pool of isolated Llama instances with lazy initialization."""
    
    def __init__(self, model_path: str, n_instances: int = 4, clear_on_return: bool = True, **llama_kwargs: Any) -> None:
        self._lock = threading.Lock()
        self._max_instances = n_instances
        self._clear_on_return = clear_on_return
        self._model_path = model_path
        self._llama_kwargs = llama_kwargs
        
        # Lazy tracking
        self._idle_instances: List[Llama] = []
        self._active_count = 0

    def checkout(self) -> Optional[Llama]:
        """Acquire an isolated model instance, lazily allocating if necessary."""
        with self._lock:
            # 1. Reuse an idle instance if available
            if self._idle_instances:
                return self._idle_instances.pop()
            
            # 2. Allocate a new instance if under the limit
            if self._active_count < self._max_instances:
                try:
                    log.info(f"Lazily allocating new pool instance ({self._active_count + 1}/{self._max_instances})")
                    new_instance = Llama(model_path=self._model_path, **self._llama_kwargs)
                    self._active_count += 1
                    return new_instance
                except Exception as e:
                    log.error(f"Failed to allocate pool instance: {e}")
                    return None
                    
            # 3. Pool is maxed out and all instances are busy
            return None

    def checkin(self, instance: Llama) -> None:
        """Return an instance to the pool for reuse, optionally wiping its KV cache."""
        if self._clear_on_return:
            try:
                # Wipe the internal KV cache to free context space
                instance.reset()
            except Exception as e:
                log.warning(f"Failed to reset model instance cache: {e}")
            
        with self._lock:
            self._idle_instances.append(instance)

    def cleanup(self) -> None:
        """Release all instances."""
        with self._lock:
            for inst in self._idle_instances:
                del inst
            self._idle_instances.clear()
            self._active_count = 0

# ==============================================================================
# GGUF Loader Node
# ==============================================================================

@register_node
class GGUFLNode(ThreadedManualNode):
    """Loads GGUF models into a thread-safe pool via llama.cpp on a worker thread."""

    node_class:        ClassVar[str]                 = "AI"
    node_subclass:     ClassVar[str]                 = "Loaders"
    node_name:         ClassVar[Optional[str]]       = "GGUF Loader"
    node_description:  ClassVar[Optional[str]]       = "Loads GGUF models via llama.cpp into an isolated KV pool."
    node_tags:         ClassVar[Optional[List[str]]] = ["llama", "llm", "gguf", "inference", "pool"]
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "GGUF Loader", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        
        self.add_input("model_path", datatype="str")
        self.add_output("model_obj", datatype="gguf_model")

        self.model_pool: Optional[GGUFModelPool] = None
        self._pool_size = 4  # Default concurrency pool size
        
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        
        # 1. Base Options
        self.path_picker = PathPickerWidget(mode="file", filters=["GGUF Models (*.gguf)", "All Files (*)"])
        self.path_picker.setToolTip("Select the .gguf model file from your file system. Weights will be shared across all pool instances.")
        form.addRow("Model Path:", self.path_picker)
        self._widget_core.register_widget(
            "model_path", 
            self.path_picker, 
            role=PortRole.BIDIRECTIONAL, 
            datatype="str", 
            default="", 
            add_to_layout=False,
            getter=self.path_picker.get_path,
            setter=self.path_picker.set_path,
            change_signal_name="path_changed"
        )

        self._combo_mode = QComboBox()
        self._combo_mode.addItem("Simple", userData="simple")
        self._combo_mode.addItem("Advanced", userData="advanced")
        self._combo_mode.setToolTip("Switch between Simple (essential settings) and Advanced configuration options.")
        form.addRow("Settings Mode:", self._combo_mode)
        self._widget_core.register_widget(
            "mode", self._combo_mode,
            role=PortRole.INTERNAL, datatype="str", default="simple", add_to_layout=False
        )

        self.spin_gpu = QSpinBox()
        self.spin_gpu.setRange(-1, 256)
        self.spin_gpu.setValue(-1)
        self.spin_gpu.setToolTip("Number of layers to offload to the GPU. Set to -1 to offload all possible layers for maximum speed.")
        form.addRow("GPU Layers:", self.spin_gpu)
        self._widget_core.register_widget(
            "gpu_layers", self.spin_gpu, 
            role=PortRole.INTERNAL, datatype="int", default=-1, add_to_layout=False
        )

        self.spin_ctx = QSpinBox()
        self.spin_ctx.setRange(512, 1048576)
        self.spin_ctx.setValue(4096)
        self.spin_ctx.setSingleStep(512)
        self.spin_ctx.setToolTip("Maximum context window size (in tokens). Larger contexts linearly increase VRAM/RAM usage per active chat.")
        form.addRow("Context:", self.spin_ctx)
        self._widget_core.register_widget(
            "n_ctx", self.spin_ctx, 
            role=PortRole.INTERNAL, datatype="int", default=4096, add_to_layout=False
        )

        # 2. Advanced Options (Hidden by default)
        
        self._lbl_threads = QLabel("CPU Threads:")
        self.spin_threads = QSpinBox()
        self.spin_threads.setRange(-1, 128)
        self.spin_threads.setValue(-1)
        self.spin_threads.setToolTip("Number of CPU threads to use during generation. Set to -1 to let llama.cpp decide automatically.")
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
        self.spin_batch.setToolTip("Logical maximum batch size for prompt processing. Higher values process large prompts faster but use more VRAM.")
        form.addRow(self._lbl_batch, self.spin_batch)
        self._widget_core.register_widget(
            "n_batch", self.spin_batch,
            role=PortRole.INTERNAL, datatype="int", default=512, add_to_layout=False
        )

        self._lbl_flash = QLabel("Flash Attention:")
        self.chk_flash = QCheckBox()
        self.chk_flash.setChecked(False)
        self.chk_flash.setToolTip("Enable Flash Attention. Greatly reduces KV cache VRAM usage for compatible models.")
        form.addRow(self._lbl_flash, self.chk_flash)
        self._widget_core.register_widget(
            "flash_attn", self.chk_flash,
            role=PortRole.INTERNAL, datatype="bool", default=False, add_to_layout=False
        )

        self._lbl_mmap = QLabel("Use mmap():")
        self.chk_mmap = QCheckBox()
        self.chk_mmap.setChecked(True)
        self.chk_mmap.setToolTip("Use memory-mapped files (mmap). Shares model weights in RAM across instances, highly recommended for pooling.")
        form.addRow(self._lbl_mmap, self.chk_mmap)
        self._widget_core.register_widget(
            "use_mmap", self.chk_mmap,
            role=PortRole.INTERNAL, datatype="bool", default=True, add_to_layout=False
        )
        
        self._lbl_type_k = QLabel("KV Cache Type K:")
        self._combo_type_k = QComboBox()
        self._combo_type_k.addItems(["f16", "bf16", "q8_0", "q4_0"])
        self._combo_type_k.setToolTip("Quantization type for the KV cache's Key-tensor. 'q8_0' or 'q4_0' significantly reduces VRAM usage.")
        form.addRow(self._lbl_type_k, self._combo_type_k)
        self._widget_core.register_widget(
            "type_k", self._combo_type_k,
            role=PortRole.INTERNAL, datatype="str", default="f16", add_to_layout=False
        )

        self._lbl_type_v = QLabel("KV Cache Type V:")
        self._combo_type_v = QComboBox()
        self._combo_type_v.addItems(["f16", "bf16", "q8_0", "q4_0"])
        self._combo_type_v.setToolTip("Quantization type for the KV cache's Value-tensor. 'q8_0' or 'q4_0' significantly reduces VRAM usage.")
        form.addRow(self._lbl_type_v, self._combo_type_v)
        self._widget_core.register_widget(
            "type_v", self._combo_type_v,
            role=PortRole.INTERNAL, datatype="str", default="f16", add_to_layout=False
        )

        self._lbl_prompt_cache = QLabel("Prompt Cache File:")
        self.path_picker_prompt_cache = PathPickerWidget(
            mode="save_file", 
            filters=["Cache Files (*.cache)", "All Files (*)"]
        )
        self.path_picker_prompt_cache.line_edit.setPlaceholderText("Leave blank to disable")
        self.path_picker_prompt_cache.setToolTip("Path to save/load the evaluated prompt cache. Speeds up initialization for repeated large system prompts.")
        form.addRow(self._lbl_prompt_cache, self.path_picker_prompt_cache)
        self._widget_core.register_widget(
            "prompt_cache", self.path_picker_prompt_cache,
            role=PortRole.INTERNAL, datatype="str", default="", add_to_layout=False,
            getter=self.path_picker_prompt_cache.get_path,
            setter=self.path_picker_prompt_cache.set_path,
            change_signal_name="path_changed"
        )

        self._lbl_prompt_cache_all = QLabel("Prompt Cache All:")
        self.chk_prompt_cache_all = QCheckBox()
        self.chk_prompt_cache_all.setChecked(False)
        self.chk_prompt_cache_all.setToolTip("Cache all evaluated tokens, including those generated by the model during the chat.")
        form.addRow(self._lbl_prompt_cache_all, self.chk_prompt_cache_all)
        self._widget_core.register_widget(
            "prompt_cache_all", self.chk_prompt_cache_all,
            role=PortRole.INTERNAL, datatype="bool", default=False, add_to_layout=False
        )

        self._lbl_prompt_cache_ro = QLabel("Prompt Cache RO:")
        self.chk_prompt_cache_ro = QCheckBox()
        self.chk_prompt_cache_ro.setChecked(False)
        self.chk_prompt_cache_ro.setToolTip("Open the prompt cache in read-only mode to prevent overwriting existing cached states.")
        form.addRow(self._lbl_prompt_cache_ro, self.chk_prompt_cache_ro)
        self._widget_core.register_widget(
            "prompt_cache_ro", self.chk_prompt_cache_ro,
            role=PortRole.INTERNAL, datatype="bool", default=False, add_to_layout=False
        )
        
        self._lbl_clear_cache = QLabel("Clear Cache on Return:")
        self.chk_clear_cache = QCheckBox()
        self.chk_clear_cache.setChecked(True)
        self.chk_clear_cache.setToolTip("Wipe the model instance's memory context when returning it to the pool. Highly recommended for multi-chat isolation.")
        form.addRow(self._lbl_clear_cache, self.chk_clear_cache)
        self._widget_core.register_widget(
            "clear_on_return", self.chk_clear_cache,
            role=PortRole.INTERNAL, datatype="bool", default=True, add_to_layout=False
        )

        self._lbl_cram = QLabel("Cache RAM (MB):")
        self.spin_cram = QSpinBox()
        self.spin_cram.setRange(0, 131072)
        self.spin_cram.setValue(0)
        self.spin_cram.setSingleStep(256)
        self.spin_cram.setToolTip("Maximum RAM (in MB) to use for KV cache host-memory spill. Keep at 0 unless explicitly needed.")
        form.addRow(self._lbl_cram, self.spin_cram)
        self._widget_core.register_widget(
            "cram", self.spin_cram,
            role=PortRole.INTERNAL, datatype="int", default=0, add_to_layout=False
        )

        # 3. Status Label for VRAM Feedback
        form.addRow(_make_separator())
        self._label_status = QLabel("Select a model to estimate VRAM.")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        self._label_status.setMinimumWidth(160)
        form.addRow("Info:", self._label_status)

        self.btn_load = QPushButton("Load GGUF Pool")
        self.btn_load.clicked.connect(self.execute)
        form.addRow("", self.btn_load)

        self._widget_core.value_changed.connect(self._on_value_changed)
        self._widget_core.port_value_written.connect(self._on_port_value_written)

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
            
        self._sync_mode_visibility()

    def _sync_mode_visibility(self) -> None:
        """Shows or hides advanced options based on the combo box state."""
        is_adv = self._combo_mode.currentData() == "advanced"
        
        self._lbl_threads.setVisible(is_adv)
        self.spin_threads.setVisible(is_adv)
        self._lbl_batch.setVisible(is_adv)
        self.spin_batch.setVisible(is_adv)
        self._lbl_flash.setVisible(is_adv)
        self.chk_flash.setVisible(is_adv)
        self._lbl_mmap.setVisible(is_adv)
        self.chk_mmap.setVisible(is_adv)
        
        self._lbl_type_k.setVisible(is_adv)
        self._combo_type_k.setVisible(is_adv)
        self._lbl_type_v.setVisible(is_adv)
        self._combo_type_v.setVisible(is_adv)
        
        self._lbl_prompt_cache.setVisible(is_adv)
        self.path_picker_prompt_cache.setVisible(is_adv)
        self._lbl_prompt_cache_all.setVisible(is_adv)
        self.chk_prompt_cache_all.setVisible(is_adv)
        self._lbl_prompt_cache_ro.setVisible(is_adv)
        self.chk_prompt_cache_ro.setVisible(is_adv)
        
        self._lbl_clear_cache.setVisible(is_adv)
        self.chk_clear_cache.setVisible(is_adv)
        
        self._lbl_cram.setVisible(is_adv)
        self.spin_cram.setVisible(is_adv)
        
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
            kv_cache_gb = (n_ctx / 1024) * 0.125
            total_est = size_gb + (kv_cache_gb * self._pool_size) 
            
            self._label_status.setText(
                f"Base Model: ~{size_gb:.2f} GB\n"
                f"Max KV Cache (x{self._pool_size}): ~{kv_cache_gb * self._pool_size:.2f} GB\n"
                f"Est. Peak VRAM/RAM: ~{total_est:.2f} GB"
            )
        except Exception as exc:
            log.warning(f"Failed to estimate VRAM for {path_str}: {exc}")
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
        """Override execute to handle button state and cancellation logic."""
        if self._is_computing:
            log.info("Requesting load cancellation...")
            self.cancel_compute()
        else:
            self.btn_load.setText("Loading (Click to Cancel)...")
            super().execute()

    def _update_button_idle(self) -> None:
        """Reset the load button text to its default state."""
        self.btn_load.setText("Load GGUF Pool")

    def on_evaluate_finished(self) -> None:
        """Called when the worker thread finishes execution."""
        self._update_button_idle()
        super().on_evaluate_finished()

    def _cleanup_after_worker(self) -> None:
        """Post-worker cleanup hook."""
        self._update_button_idle()
        super()._cleanup_after_worker()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Execute the model loading logic on a background thread."""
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
        
        type_k = inputs.get("type_k", "f16")
        type_v = inputs.get("type_v", "f16")
        prompt_cache = inputs.get("prompt_cache", "")
        prompt_cache_all = inputs.get("prompt_cache_all", False)
        prompt_cache_ro = inputs.get("prompt_cache_ro", False)
        clear_on_return = inputs.get("clear_on_return", True)
        cram = inputs.get("cram", 0)

        threads_arg = None if n_threads == -1 else n_threads

        if not model_path or not Path(model_path).exists():
            self.compute_error.emit(f"Invalid path: {model_path}")
            return {"model_obj": None}

        if self.is_compute_cancelled():
            return {"model_obj": None}

        log.info(f"Preparing GGUF pool from {model_path}...")
        
        try:
            llama_kwargs = {
                "n_ctx": n_ctx,
                "n_gpu_layers": gpu_layers,
                "n_threads": threads_arg,
                "n_batch": n_batch,
                "flash_attn": flash_attn,
                "use_mmap": use_mmap,
                "type_k": type_k,
                "type_v": type_v,
                "verbose": False
            }

            if prompt_cache:
                llama_kwargs["prompt_cache"] = prompt_cache
                llama_kwargs["prompt_cache_all"] = prompt_cache_all
                llama_kwargs["prompt_cache_ro"] = prompt_cache_ro
                
            if cram > 0:
                llama_kwargs["cram"] = cram

            # Create the threaded pool (instances will be loaded lazily on demand)
            self.model_pool = GGUFModelPool(
                model_path=model_path, 
                n_instances=self._pool_size,
                clear_on_return=clear_on_return,
                **llama_kwargs
            )
            return {"model_obj": {"backend": "gguf", "pool": self.model_pool}}
            
        except Exception as e:
            log.warning(f"Pool creation failed, falling back to single instance: {e}")
            try:
                model = Llama(model_path=model_path, **llama_kwargs)
                return {"model_obj": {"backend": "gguf", "model": model}}
            except Exception as single_e:
                self.compute_error.emit(str(single_e))
                log.error(f"Failed to load single GGUF model fallback: {single_e}")
                return {"model_obj": None}

    def cleanup(self) -> None:
        """Clean up resources and release the loaded model."""
        self.cancel_compute()
        
        if hasattr(self, 'model_pool') and self.model_pool is not None:
            self.model_pool.cleanup()
            self.model_pool = None
            
        cached_val = self._get_cached_value("model_obj")
        if cached_val is not None:
            if "model" in cached_val:
                del cached_val["model"]
            if "pool" in cached_val:
                del cached_val["pool"]
                
        gc.collect()
        super().cleanup()
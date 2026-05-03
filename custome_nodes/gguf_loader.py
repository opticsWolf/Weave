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
    QPushButton,  # Kept for fallback/other uses if needed
    QSpinBox,
    QWidget,
)

# from weave.basenode import BaseControlNode
from weave.widgetcore import WidgetCore, PortRole
from weave.threadednodes import ThreadedManualNode
from weave.noderegistry import register_node
from weave.logger import get_logger
from weave.node import VerticalSizePolicy

from weave.custome_widgets.sync_button import SyncButton
from weave.custome_widgets.pathpicker_widget import PathPickerWidget

log = get_logger("GGUFLNode")

# ==============================================================================
# Custom Port Type Registration (Strict Backend Separation)
# ==============================================================================

GGUF_MODEL_TYPE = ThreadedManualNode.register_port_type(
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
    log.info("llama-cpp-python dependency loaded successfully.")
except ImportError:
    LLAMA_CPP_AVAILABLE = False
    Llama = Any  # Type hinting fallback
    log.error("llama-cpp-python NOT found. GGUF Loader will be non-functional.")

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
        """Initialize the GGUF Model Pool.

        Args:
            model_path: Absolute path to the GGUF model file.
            n_instances: Maximum number of concurrent Llama instances to maintain.
            clear_on_return: Whether to reset KV cache when an instance is returned to the pool.
            **llama_kwargs: Additional keyword arguments passed to ``llama_cpp.Llama``.
        """
        self._lock = threading.RLock()  # RLock to prevent deadlocks in nested calls
        self._max_instances = n_instances
        self._clear_on_return = clear_on_return
        self._model_path = model_path
        self._llama_kwargs = llama_kwargs
        
        # Tracking
        self._idle_instances: List[Llama] = []
        self._all_instances: List[Llama] = []  # Track all instances for safe teardown
        self._active_count = 0
        log.info(f"GGUF pool initialized for {Path(model_path).name} with capacity {n_instances}.")

    def register_instance(self, instance: Llama) -> None:
        """Register an externally created instance (e.g., from eager validation)."""
        with self._lock:
            if instance not in self._all_instances:
                self._all_instances.append(instance)

    def checkout(self) -> Optional[Llama]:
        """Acquire an isolated model instance, lazily allocating if necessary."""
        with self._lock:
            if self._idle_instances:
                log.debug("Checkout: Reusing existing idle instance from pool.")
                return self._idle_instances.pop()
            
            if self._active_count < self._max_instances:
                try:
                    current_idx = self._active_count + 1
                    log.info(f"Checkout: Lazily allocating new instance ({current_idx}/{self._max_instances})")
                    new_instance = Llama(model_path=self._model_path, **self._llama_kwargs)
                    
                    self._all_instances.append(new_instance)  # Track the created instance
                    self._active_count += 1
                    return new_instance
                except Exception as e:
                    log.error(f"Checkout: Failure during allocation: {e}", exc_info=True)
                    # Decrement count on failure to prevent pool exhaustion logic errors
                    if self._active_count > 0:
                        self._active_count -= 1
                    return None
                    
            log.warning("Checkout: Pool exhausted.")
            return None

    def checkin(self, instance: Llama) -> None:
        """Return an instance to the pool for reuse."""
        if self._clear_on_return:
            try:
                instance.reset()
            except Exception as e:
                log.warning(f"Checkin: Failed to reset model instance cache: {e}")
            
        with self._lock:
            # Decrement active count when returning an instance
            if self._active_count > 0:
                self._active_count -= 1
            self._idle_instances.append(instance)

    def cleanup(self) -> None:
        """Forcefully close all instances to free C++ VRAM instantly."""
        log.info("GGUF Pool: Cleaning up all instances and freeing VRAM.")
        with self._lock:
            for inst in self._all_instances:
                try:
                    if hasattr(inst, 'close'):
                        inst.close()  # Explicitly tells llama.cpp to free the C pointers
                except Exception as e:
                    log.warning(f"GGUF Pool: Error closing instance during cleanup: {e}")
            
            self._all_instances.clear()
            self._idle_instances.clear()
            self._active_count = 0
        
        # Force Python GC to drop wrapper references immediately
        gc.collect()
        log.debug("GGUF Pool: Cleanup complete.")

# ==============================================================================
# GGUF Loader Node
# ==============================================================================

@register_node
class GGUFLNode(ThreadedManualNode):
    """Loads GGUF models into a thread-safe pool via llama.cpp on a worker thread."""

    node_class:           ClassVar[str]                 = "AI"
    node_subclass:        ClassVar[str]                 = "Loaders"
    node_name:            ClassVar[Optional[str]]       = "GGUF Loader"
    node_description:     ClassVar[Optional[str]]       = "Loads GGUF models via llama.cpp into an isolated KV pool."
    node_tags:            ClassVar[Optional[List[str]]] = ["llama", "llm", "gguf", "inference", "pool"]
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(self, title: str = "GGUF Loader", **kwargs: Any) -> None:
        """Initialize the GGUF Loader node with UI controls and dataflow ports.
        
        Args:
            title: The display name for the node in the graph editor.
            **kwargs: Additional keyword arguments passed to ThreadedManualNode.
        """
        super().__init__(title=title, **kwargs)
        
        self.add_input("model_path", datatype="filepath")
        self.add_input("prompt_cache", datatype="filepath")  # Added cache input port
        self.add_output("model_obj", datatype="gguf_model")

        self.model_pool: Optional[GGUFModelPool] = None
        self._pool_size = 4  # Default concurrency pool size
        
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        
        # Model Path Picker
        self.path_picker = PathPickerWidget(mode="file", filters=["GGUF Models (*.gguf)", "All Files (*)"])
        self.path_picker.setToolTip("Select the .gguf model file from your file system. Weights will be shared across all pool instances.")
        form.addRow("Model Path:", self.path_picker)
        
        # Updated model_path registration (datatype="filepath", BIDIRECTIONAL)
        self._widget_core.register_widget(
            "model_path", 
            self.path_picker, 
            role=PortRole.BIDIRECTIONAL, 
            datatype="filepath", 
            default="", 
            add_to_layout=False, 
            getter=self.path_picker.get_path, 
            setter=self.path_picker.set_path, 
            change_signal_name="path_changed"
        )

        # --- [UI Setup Logic] ... ---
        self._combo_mode = QComboBox()
        self._combo_mode.addItem("Simple", userData="simple")
        self._combo_mode.addItem("Advanced", userData="advanced")
        form.addRow("Settings Mode:", self._combo_mode)
        self._widget_core.register_widget("mode", self._combo_mode, role=PortRole.INTERNAL, datatype="str", default="simple", add_to_layout=False)

        self.spin_gpu = QSpinBox()
        self.spin_gpu.setRange(-1, 256)
        self.spin_gpu.setValue(-1)
        form.addRow("GPU Layers:", self.spin_gpu)
        self._widget_core.register_widget("gpu_layers", self.spin_gpu, role=PortRole.INTERNAL, datatype="int", default=-1, add_to_layout=False)

        self.spin_ctx = QSpinBox()
        self.spin_ctx.setRange(512, 1048576)
        self.spin_ctx.setValue(4096)
        form.addRow("Context:", self.spin_ctx)
        self._widget_core.register_widget("n_ctx", self.spin_ctx, role=PortRole.INTERNAL, datatype="int", default=4096, add_to_layout=False)

        # Advanced Widgets
        self._lbl_threads = QLabel("CPU Threads:")
        self.spin_threads = QSpinBox()
        self.spin_threads.setRange(-1, 128)
        self.spin_threads.setValue(-1)
        form.addRow(self._lbl_threads, self.spin_threads)
        self._widget_core.register_widget("n_threads", self.spin_threads, role=PortRole.INTERNAL, datatype="int", default=-1, add_to_layout=False)

        self._lbl_batch = QLabel("Batch Size:")
        self.spin_batch = QSpinBox()
        self.spin_batch.setRange(1, 8192)
        self.spin_batch.setValue(512)
        form.addRow(self._lbl_batch, self.spin_batch)
        self._widget_core.register_widget("n_batch", self.spin_batch, role=PortRole.INTERNAL, datatype="int", default=512, add_to_layout=False)

        self._lbl_flash = QLabel("Flash Attention:")
        self.chk_flash = QCheckBox()
        form.addRow(self._lbl_flash, self.chk_flash)
        self._widget_core.register_widget("flash_attn", self.chk_flash, role=PortRole.INTERNAL, datatype="bool", default=False, add_to_layout=False)

        self._lbl_mmap = QLabel("Use mmap():")
        self.chk_mmap = QCheckBox()
        self.chk_mmap.setChecked(True)
        form.addRow(self._lbl_mmap, self.chk_mmap)
        self._widget_core.register_widget("use_mmap", self.chk_mmap, role=PortRole.INTERNAL, datatype="bool", default=True, add_to_layout=False)
        
        self._lbl_type_k = QLabel("KV Cache Type K:")
        self._combo_type_k = QComboBox()
        self._combo_type_k.addItems(["f16", "bf16", "q8_0", "q4_0"])
        form.addRow(self._lbl_type_k, self._combo_type_k)
        self._widget_core.register_widget("type_k", self._combo_type_k, role=PortRole.INTERNAL, datatype="str", default="f16", add_to_layout=False)

        self._lbl_type_v = QLabel("KV Cache Type V:")
        self._combo_type_v = QComboBox()
        self._combo_type_v.addItems(["f16", "bf16", "q8_0", "q4_0"])
        form.addRow(self._lbl_type_v, self._combo_type_v)
        self._widget_core.register_widget("type_v", self._combo_type_v, role=PortRole.INTERNAL, datatype="str", default="f16", add_to_layout=False)

        # Prompt Cache Picker
        self._lbl_prompt_cache = QLabel("Prompt Cache File:")
        self.path_picker_prompt_cache = PathPickerWidget(mode="save_file", filters=["Cache Files (*.cache)", "All Files (*)"])
        form.addRow(self._lbl_prompt_cache, self.path_picker_prompt_cache)
        
        # Updated prompt_cache registration (BIDIRECTIONAL and datatype="filepath")
        self._widget_core.register_widget(
            "prompt_cache", 
            self.path_picker_prompt_cache, 
            role=PortRole.BIDIRECTIONAL, 
            datatype="filepath", 
            default="", 
            add_to_layout=False, 
            getter=self.path_picker_prompt_cache.get_path, 
            setter=self.path_picker_prompt_cache.set_path, 
            change_signal_name="path_changed"
        )

        self._lbl_prompt_cache_all = QLabel("Prompt Cache All:")
        self.chk_prompt_cache_all = QCheckBox()
        form.addRow(self._lbl_prompt_cache_all, self.chk_prompt_cache_all)
        self._widget_core.register_widget("prompt_cache_all", self.chk_prompt_cache_all, role=PortRole.INTERNAL, datatype="bool", default=False, add_to_layout=False)

        self._lbl_prompt_cache_ro = QLabel("Prompt Cache RO:")
        self.chk_prompt_cache_ro = QCheckBox()
        form.addRow(self._lbl_prompt_cache_ro, self.chk_prompt_cache_ro)
        self._widget_core.register_widget("prompt_cache_ro", self.chk_prompt_cache_ro, role=PortRole.INTERNAL, datatype="bool", default=False, add_to_layout=False)
        
        self._lbl_clear_cache = QLabel("Clear Cache on Return:")
        self.chk_clear_cache = QCheckBox()
        self.chk_clear_cache.setChecked(True)
        form.addRow(self._lbl_clear_cache, self.chk_clear_cache)
        self._widget_core.register_widget("clear_on_return", self.chk_clear_cache, role=PortRole.INTERNAL, datatype="bool", default=True, add_to_layout=False)

        self._lbl_cram = QLabel("Cache RAM (MB):")
        self.spin_cram = QSpinBox()
        self.spin_cram.setRange(0, 131072)
        form.addRow(self._lbl_cram, self.spin_cram)
        self._widget_core.register_widget("cram", self.spin_cram, role=PortRole.INTERNAL, datatype="int", default=0, add_to_layout=False)

        form.addRow(_make_separator())
        self._label_status = QLabel("Select a model to estimate VRAM.")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        form.addRow("Info:", self._label_status)

        # --- REPLACED: Standard QPushButton with Framework-Aware SyncButton ---
        self.btn_load = SyncButton(initial_text="Load GGUF Pool")
        self.btn_load.clicked.connect(self.execute)
        form.addRow("", self.btn_load)
        
        # Register with WidgetCore for automatic UI sync & event filtering
        # FIX: Use a lambda getter to ensure runtime evaluation of the button's dynamic text state.
        self._widget_core.register_widget(
            "btn_load", 
            self.btn_load, 
            role=PortRole.INTERNAL, 
            datatype="str", 
            default="", 
            add_to_layout=False, 
            getter=lambda: self.btn_load.sync_text,  # ✅ Returns a callable that evaluates at runtime
            setter=self.btn_load.set_sync_text, 
            change_signal_name="text_changed"
        )

        self._widget_core.value_changed.connect(self._on_value_changed)
        self._widget_core.port_value_written.connect(self._on_port_value_written)

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
            
        self._sync_mode_visibility()

    def _sync_mode_visibility(self) -> None:
        """Shows or hides advanced options based on the combo box state."""
        is_adv = self._combo_mode.currentData() == "advanced"
        
        # Grouped widgets for cleaner visibility toggling
        adv_widgets = [
            (self._lbl_threads, self.spin_threads),
            (self._lbl_batch, self.spin_batch),
            (self._lbl_flash, self.chk_flash),
            (self._lbl_mmap, self.chk_mmap),
            (self._lbl_type_k, self._combo_type_k),
            (self._lbl_type_v, self._combo_type_v),
            (self._lbl_prompt_cache, self.path_picker_prompt_cache),
            (self._lbl_prompt_cache_all, self.chk_prompt_cache_all),
            (self._lbl_prompt_cache_ro, self.chk_prompt_cache_ro),
            (self._lbl_clear_cache, self.chk_clear_cache),
            (self._lbl_cram, self.spin_cram),
        ]
        
        for label, widget in adv_widgets:
            label.setVisible(is_adv)
            widget.setVisible(is_adv)
            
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
        """Handle UI-driven value changes."""
        if port_name == "mode":
            self._sync_mode_visibility()
        self._update_estimation()
        self.on_ui_change()

    @Slot(str, object)
    def _on_port_value_written(self, port_name: str, value: Any) -> None:
        """Handle programmatic writes and update the UI accordingly."""
        if port_name == "mode":
            self._sync_mode_visibility()
        elif port_name == "model_path":
            self.path_picker.set_path(value)
        elif port_name == "prompt_cache":
            self.path_picker_prompt_cache.set_path(value)
            
        self._update_estimation()

    def _is_model_loaded(self) -> bool:
        """Check if a model or pool is currently loaded and active in memory."""
        if self.model_pool is not None:
            return True
        
        # Check fallback single-instance models
        cached_val = self._get_cached_value("model_obj")
        if cached_val and isinstance(cached_val, dict):
            return "model" in cached_val or "pool" in cached_val
            
        return False

    def _unload_model(self) -> None:
        """Forcefully ejects the currently loaded model and frees VRAM."""
        log.info(f"Ejecting model for {self.node_name}...")
        
        # 1. Clean up the pool
        if self.model_pool is not None:
            self.model_pool.cleanup()
            self.model_pool = None
            
        # 2. Clean up cached dicts and fallback models
        cached_val = self._get_cached_value("model_obj")
        if cached_val is not None:
            if "model" in cached_val:
                log.debug("Eject: Closing single fallback model instance.")
                model = cached_val["model"]
                if hasattr(model, 'close'):
                    try:
                        model.close()  # Force free C memory
                    except Exception:
                        pass
                del cached_val["model"]
                
            if "pool" in cached_val:
                del cached_val["pool"]
                
        gc.collect()
        log.info("Model ejected and VRAM cleared.")
        
        # Mark node as dirty so downstream nodes recognize the unloaded state
        self.on_ui_change() 
        self._update_button_idle()

    def execute(self) -> None:
        """Handles the 3-state button logic: Cancel, Eject, or Load."""
        if self._is_computing:
            # STATE 1: Currently loading -> Cancel it
            log.info("Execute: Cancellation requested by user.")
            self.cancel_compute()
            
        elif self._is_model_loaded():
            # STATE 2: Model is loaded -> Eject it
            log.info("Execute: User clicked Eject. Unloading model...")
            self._unload_model()
            
        else:
            # STATE 3: Idle -> Start the loading process
            log.debug("Execute: Initiating GGUF load process.")
            # Use set_sync_text for framework mirroring compliance
            self.btn_load.set_sync_text("Loading (Click to Cancel)...")
            super().execute()

    def _update_button_idle(self) -> None:
        """Updates the button label based on whether a model is currently in memory."""
        if self._is_model_loaded():
            self.btn_load.set_sync_text("Eject Model")
        else:
            self.btn_load.set_sync_text("Load GGUF Pool")

    def on_evaluate_finished(self) -> None:
        """Callback executed after background compute finishes."""
        log.debug("Evaluate Finished: Resetting button state.")
        # Guaranteed main-thread execution, so set_sync_text is safe here
        self._update_button_idle() 
        super().on_evaluate_finished()

    def _cleanup_after_worker(self) -> None:
        """Post-worker cleanup hook."""
        self._update_button_idle()
        super()._cleanup_after_worker()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Execute the model loading logic on a background thread with eager validation.
        
        Args:
            inputs: Dictionary of incoming port values from upstream nodes.
            
        Returns:
            Dictionary containing the loaded model pool object under 'model_obj'.
        """
        if not LLAMA_CPP_AVAILABLE:
            err_msg = "llama-cpp-python is not installed. Loading aborted."
            log.error(err_msg)
            self.compute_error.emit(err_msg)
            return {"model_obj": None}

        # --- 1. Resolve Path ---
        model_path = inputs.get("model_path") or self.path_picker.get_path()
        
        if not model_path:
            self.compute_error.emit("No model path provided.")
            return {"model_obj": None}
            
        try:
            model_path = str(Path(model_path).resolve())
        except Exception as e:
            self.compute_error.emit(f"Path resolution error: {e}")
            return {"model_obj": None}

        if not Path(model_path).exists():
            self.compute_error.emit(f"Invalid path: {model_path}")
            return {"model_obj": None}

        # --- 2. Gather Parameters & Fallbacks ---
        llama_kwargs = {
            "n_ctx": inputs.get("n_ctx", 4096),
            "n_gpu_layers": inputs.get("gpu_layers", -1),
            "n_threads": None if inputs.get("n_threads", -1) == -1 else inputs.get("n_threads"),
            "n_batch": inputs.get("n_batch", 512),
            "flash_attn": inputs.get("flash_attn", False),
            "use_mmap": inputs.get("use_mmap", True),
            "verbose": False,
        }

        # Dynamic injection for newer llama.cpp params with safe fallback
        type_k = inputs.get("type_k", "f16")
        type_v = inputs.get("type_v", "f16")
        
        if prompt_cache := inputs.get("prompt_cache") or self.path_picker_prompt_cache.get_path():
            llama_kwargs.update({
                "prompt_cache": prompt_cache,
                "prompt_cache_all": inputs.get("prompt_cache_all", False),
                "prompt_cache_ro": inputs.get("prompt_cache_ro", False)
            })
            
        if (cram := inputs.get("cram", 0)) > 0:
            llama_kwargs["cram"] = cram

        # --- 3. Eager Validation with Compatibility Retry ---
        try:
            log.debug("Compute: Running eager validation load...")
            test_instance = Llama(model_path=model_path, **llama_kwargs)
        except TypeError as te:
            log.warning(f"Llama() TypeError (unsupported param?): {te}")
            # Fallback: Remove type_k/type_v if they caused the error
            llama_kwargs.pop("type_k", None)
            llama_kwargs.pop("type_v", None)
            try:
                test_instance = Llama(model_path=model_path, **llama_kwargs)
            except Exception as e2:
                log.error(f"Compute: Eager validation failed on retry: {e2}")
                self.compute_error.emit(str(e2))
                return {"model_obj": None}
        except Exception as e:
            log.error(f"Compute: Eager validation failed: {e}")
            self.compute_error.emit(str(e))
            return {"model_obj": None}

        # --- 4. Seed Pool Safely ---
        log.debug("Compute: Initializing GGUFModelPool and seeding eager instance.")
        self.model_pool = GGUFModelPool(
            model_path=model_path,
            n_instances=self._pool_size,
            clear_on_return=inputs.get("clear_on_return", True),
            **llama_kwargs
        )
        
        # Properly register and return to pool without manual count manipulation
        self.model_pool.register_instance(test_instance) 
        self.model_pool.checkin(test_instance)

        log.info("Compute: Pool object created and seeded successfully.")
        return {"model_obj": {"backend": "gguf", "pool": self.model_pool}}

    def cleanup(self) -> None:
        """Clean up resources and forcefully release VRAM on node destruction."""
        log.info(f"Node Cleanup: Releasing resources for {self.node_name}")
        self.cancel_compute()
        self._unload_model()  # Reuse the new eject method
        super().cleanup()

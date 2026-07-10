# -*- coding: utf-8 -*-
"""GGUF LLM Loader Module.

Provides a specialized, thread-safe node for loading Large Language Models 
via the GGUF format using llama.cpp. Compliant with Weave V6 specifications.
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
    QSpinBox,
    QFrame,
)

from weave.widgetcore import WidgetCore, PortRole
from weave.node.threadednodes import ThreadedManualNode
from weave.noderegistry import register_node
from weave.logger import get_logger
from weave.node import VerticalSizePolicy
from weave.panel.mirror_contracts import MirrorContract

from weave.default_widgets.sync_button import SyncButton
from weave.default_widgets.pathpicker_widget import PathPickerWidget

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
    formatter=lambda v: "<GGUF Pool/Model>" if isinstance(v, dict) else str(v),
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

# --- V6 Structural Mirror Widget ---
class SeparatorLine(QFrame):
    """A mirror-compliant horizontal line separator for the UI."""
    def __init__(self, parent=None):
        super().__init__(parent)
        self.setFrameShape(QFrame.Shape.HLine)
        self.setFrameShadow(QFrame.Shadow.Sunken)
        self.setProperty("opaque_bg", True)

    __mirror__ = MirrorContract(
        clone=lambda src, _b: SeparatorLine(),
    )

# ==============================================================================
# Model Pool (Lazy Init, Thread-safe Weight Sharing & KV Isolation)
# ==============================================================================

class GGUFModelPool:
    """Thread-safe pool of isolated Llama instances with lazy initialization."""
    
    def __init__(self, model_path: str, n_instances: int = 4, clear_on_return: bool = True, **llama_kwargs: Any) -> None:
        self._lock = threading.RLock()
        self._max_instances = n_instances
        self._clear_on_return = clear_on_return
        self._model_path = model_path
        self._llama_kwargs = llama_kwargs
        
        self._idle_instances: List[Llama] = []
        self._all_instances: List[Llama] = []
        self._active_count = 0
        log.info(f"GGUF pool initialized for {Path(model_path).name} with capacity {n_instances}.")

    def register_instance(self, instance: Llama) -> None:
        with self._lock:
            if instance not in self._all_instances:
                self._all_instances.append(instance)

    def checkout(self) -> Optional[Llama]:
        with self._lock:
            if self._idle_instances:
                return self._idle_instances.pop()
            
            if self._active_count < self._max_instances:
                try:
                    new_instance = Llama(model_path=self._model_path, **self._llama_kwargs)
                    self._all_instances.append(new_instance)
                    self._active_count += 1
                    return new_instance
                except Exception as e:
                    log.error(f"Checkout: Failure during allocation: {e}", exc_info=True)
                    if self._active_count > 0:
                        self._active_count -= 1
                    return None
                    
            log.warning("Checkout: Pool exhausted.")
            return None

    def checkin(self, instance: Llama) -> None:
        if self._clear_on_return:
            try:
                instance.reset()
            except Exception as e:
                log.warning(f"Checkin: Failed to reset model instance cache: {e}")
            
        with self._lock:
            if self._active_count > 0:
                self._active_count -= 1
            self._idle_instances.append(instance)

    def cleanup(self) -> None:
        log.info("GGUF Pool: Cleaning up all instances and freeing VRAM.")
        with self._lock:
            for inst in self._all_instances:
                try:
                    if hasattr(inst, 'close'):
                        inst.close()
                except Exception as e:
                    log.warning(f"GGUF Pool: Error closing instance during cleanup: {e}")
            
            self._all_instances.clear()
            self._idle_instances.clear()
            self._active_count = 0
        
        gc.collect()

# ==============================================================================
# GGUF Loader Node (V6)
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
        super().__init__(title=title, **kwargs)
        
        # 1. Add Graph Ports
        self.add_input("model_path", datatype="filepath")
        self.add_input("prompt_cache", datatype="filepath")
        self.add_output("model_obj", datatype="gguf_model")

        self.model_pool: Optional[GGUFModelPool] = None
        self._pool_size = 4
        self._last_parsed_path: str = ""  # Cache to prevent redundant metadata reads
        
        # 2. Build Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        
        # 3. Create Widgets, Add to Layout, Register
        self.path_picker = PathPickerWidget(mode="file", filters=["GGUF Models (*.gguf)", "All Files (*)"])
        self.path_picker.setToolTip("Select the .gguf model file from your file system. Weights will be shared across all pool instances.")
        form.addRow("Model Path:", self.path_picker)
        self._widget_core.register_widget(
            "model_path", self.path_picker, role=PortRole.BIDIRECTIONAL, 
            datatype="filepath", default="", add_to_layout=False
        )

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
        self.spin_threads = QSpinBox()
        self.spin_threads.setRange(-1, 128)
        self.spin_threads.setValue(-1)
        form.addRow("CPU Threads:", self.spin_threads)
        self._widget_core.register_widget("n_threads", self.spin_threads, role=PortRole.INTERNAL, datatype="int", default=-1, add_to_layout=False)

        self.spin_batch = QSpinBox()
        self.spin_batch.setRange(1, 8192)
        self.spin_batch.setValue(512)
        form.addRow("Batch Size:", self.spin_batch)
        self._widget_core.register_widget("n_batch", self.spin_batch, role=PortRole.INTERNAL, datatype="int", default=512, add_to_layout=False)

        self.chk_flash = QCheckBox()
        form.addRow("Flash Attention:", self.chk_flash)
        self._widget_core.register_widget("flash_attn", self.chk_flash, role=PortRole.INTERNAL, datatype="bool", default=False, add_to_layout=False)

        self.chk_mmap = QCheckBox()
        self.chk_mmap.setChecked(True)
        form.addRow("Use mmap():", self.chk_mmap)
        self._widget_core.register_widget("use_mmap", self.chk_mmap, role=PortRole.INTERNAL, datatype="bool", default=True, add_to_layout=False)
        
        self._combo_type_k = QComboBox()
        self._combo_type_k.addItems(["f16", "bf16", "q8_0", "q4_0"])
        form.addRow("KV Cache Type K:", self._combo_type_k)
        self._widget_core.register_widget("type_k", self._combo_type_k, role=PortRole.INTERNAL, datatype="str", default="f16", add_to_layout=False)

        self._combo_type_v = QComboBox()
        self._combo_type_v.addItems(["f16", "bf16", "q8_0", "q4_0"])
        form.addRow("KV Cache Type V:", self._combo_type_v)
        self._widget_core.register_widget("type_v", self._combo_type_v, role=PortRole.INTERNAL, datatype="str", default="f16", add_to_layout=False)

        self.path_picker_prompt_cache = PathPickerWidget(mode="save_file", filters=["Cache Files (*.cache)", "All Files (*)"])
        form.addRow("Prompt Cache File:", self.path_picker_prompt_cache)
        self._widget_core.register_widget(
            "prompt_cache", self.path_picker_prompt_cache, role=PortRole.BIDIRECTIONAL, 
            datatype="filepath", default="", add_to_layout=False
        )

        self.chk_prompt_cache_all = QCheckBox()
        form.addRow("Prompt Cache All:", self.chk_prompt_cache_all)
        self._widget_core.register_widget("prompt_cache_all", self.chk_prompt_cache_all, role=PortRole.INTERNAL, datatype="bool", default=False, add_to_layout=False)

        self.chk_prompt_cache_ro = QCheckBox()
        form.addRow("Prompt Cache RO:", self.chk_prompt_cache_ro)
        self._widget_core.register_widget("prompt_cache_ro", self.chk_prompt_cache_ro, role=PortRole.INTERNAL, datatype="bool", default=False, add_to_layout=False)
        
        self.chk_clear_cache = QCheckBox()
        self.chk_clear_cache.setChecked(True)
        form.addRow("Clear Cache on Return:", self.chk_clear_cache)
        self._widget_core.register_widget("clear_on_return", self.chk_clear_cache, role=PortRole.INTERNAL, datatype="bool", default=True, add_to_layout=False)

        self.spin_cram = QSpinBox()
        self.spin_cram.setRange(0, 131072)
        form.addRow("Cache RAM (MB):", self.spin_cram)
        self._widget_core.register_widget("cram", self.spin_cram, role=PortRole.INTERNAL, datatype="int", default=0, add_to_layout=False)

        form.addRow(SeparatorLine())
        
        # V6: Display readout for status estimation
        self._label_status = QLabel("Select a model to estimate VRAM.")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        form.addRow("Info:", self._label_status)
        self._widget_core.register_widget("status", self._label_status, role=PortRole.DISPLAY, datatype="str", add_to_layout=False)

        # V6: Action Button Routing
        self.btn_load = SyncButton(initial_text="Load GGUF Pool")
        self.btn_load.clicked.connect(self.execute)
        form.addRow("", self.btn_load)
        self._widget_core.register_widget("btn_load", self.btn_load, role=PortRole.INTERNAL, add_to_layout=False)

        # V6: Declarative UI Visibility
        self._widget_core.bind_visibility(
            trigger_port="mode",
            mapping={
                "advanced": [
                    "n_threads", "n_batch", "flash_attn", "use_mmap", 
                    "type_k", "type_v", "prompt_cache", "prompt_cache_all", 
                    "prompt_cache_ro", "clear_on_return", "cram"
                ]
            }
        )

        self._widget_core.value_changed.connect(self._on_value_changed)
        self._widget_core.port_value_written.connect(self._on_port_value_written)

        # 4. Mount & Patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()
            
        self.on_ui_change()

    def _update_spinbox_limits(self, path: Path) -> None:
        """Parses the GGUF header to dynamically clamp the context and layer SpinBoxes."""
        path_str = str(path)
        # Avoid re-parsing the header if the path hasn't actually changed
        if path_str == self._last_parsed_path:
            return
            
        self._last_parsed_path = path_str
        
        try:
            import gguf
            reader = gguf.GGUFReader(path_str)
            
            max_ctx = None
            layers = None
            
            # Helper to extract ints reliably from varying gguf array structures
            def _extract_int(field_data: Any) -> Optional[int]:
                try:
                    val = field_data.parts[-1]
                    if hasattr(val, "__iter__") and not isinstance(val, (str, bytes)):
                        return int(val[0])
                    return int(val)
                except Exception:
                    return None

            for key, field in reader.fields.items():
                if key.endswith('.context_length'):
                    max_ctx = _extract_int(field)
                elif key.endswith('.block_count'):
                    layers = _extract_int(field)

            # Block signals temporarily to prevent updating logic from triggering infinite evaluation loops
            was_blocked_ctx = self.spin_ctx.blockSignals(True)
            was_blocked_gpu = self.spin_gpu.blockSignals(True)
            
            if max_ctx is not None and max_ctx > 0:
                self.spin_ctx.setMaximum(max_ctx)
                log.debug(f"Dynamic Limit: Max Context Window updated to {max_ctx}")
            
            if layers is not None and layers > 0:
                # Layers + 1 accommodates the output/LM head layer for full offloading
                self.spin_gpu.setMaximum(layers + 1)
                log.debug(f"Dynamic Limit: Max GPU Layers updated to {layers + 1}")
                
            self.spin_ctx.blockSignals(was_blocked_ctx)
            self.spin_gpu.blockSignals(was_blocked_gpu)

        except ImportError:
            log.debug("The 'gguf' python package is missing. Skipping dynamic limit adjustments.")
        except Exception as e:
            log.debug(f"Failed to read GGUF header metadata for limit clamping: {e}")

    def _update_estimation(self) -> None:
        """Update the VRAM estimation label dynamically via push_display (V6)."""
        path_str = self.path_picker.get_path()
        n_ctx = self.spin_ctx.value()
        
        if not path_str:
            self._widget_core.push_display("status", "No model selected.")
            self._last_parsed_path = ""
            return
            
        path = Path(path_str)
        if not path.exists():
            self._widget_core.push_display("status", "File not found.")
            return
            
        # Parse header for dynamic UI adjustments before calculating sizes
        self._update_spinbox_limits(path)
            
        try:
            size_gb = path.stat().st_size / (1024**3)
            kv_cache_gb = (n_ctx / 1024) * 0.125
            total_est = size_gb + (kv_cache_gb * self._pool_size) 
            
            msg = (
                f"Base Model: ~{size_gb:.2f} GB\n"
                f"Max KV Cache (x{self._pool_size}): ~{kv_cache_gb * self._pool_size:.2f} GB\n"
                f"Est. Peak VRAM/RAM: ~{total_est:.2f} GB"
            )
            self._widget_core.push_display("status", msg)
        except Exception as exc:
            log.warning(f"Failed to estimate VRAM for {path_str}: {exc}")
            self._widget_core.push_display("status", "Could not estimate size.")

    @Slot(str)
    def _on_value_changed(self, port_name: str) -> None:
        self._update_estimation()
        self.on_ui_change()

    @Slot(str, object)
    def _on_port_value_written(self, port_name: str, value: Any) -> None:
        if port_name == "model_path":
            self.path_picker.set_path(value)
        elif port_name == "prompt_cache":
            self.path_picker_prompt_cache.set_path(value)
            
        self._update_estimation()

    def _is_model_loaded(self) -> bool:
        if self.model_pool is not None:
            return True
        cached_val = self._get_cached_value("model_obj")
        if cached_val and isinstance(cached_val, dict):
            return "model" in cached_val or "pool" in cached_val
        return False

    def _unload_model(self) -> None:
        log.info(f"Ejecting model for {self.node_name}...")
        
        if self.model_pool is not None:
            self.model_pool.cleanup()
            self.model_pool = None
            
        cached_val = self._get_cached_value("model_obj")
        if cached_val is not None:
            if "model" in cached_val:
                model = cached_val["model"]
                if hasattr(model, 'close'):
                    try:
                        model.close() 
                    except Exception:
                        pass
                del cached_val["model"]
                
            if "pool" in cached_val:
                del cached_val["pool"]
                
        gc.collect()
        log.info("Model ejected and VRAM cleared.")
        
        self.on_ui_change() 
        self._update_button_idle()

    def execute(self) -> None:
        if self._is_computing:
            log.info("Execute: Cancellation requested by user.")
            self.cancel_compute()
        elif self._is_model_loaded():
            log.info("Execute: User clicked Eject. Unloading model...")
            self._unload_model()
        else:
            log.debug("Execute: Initiating GGUF load process.")
            self.btn_load.set_label("Loading (Click to Cancel)...")
            super().execute()

    def _update_button_idle(self) -> None:
        if self._is_model_loaded():
            self.btn_load.set_label("Eject Model")
        else:
            self.btn_load.set_label("Load GGUF Pool")

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        log.debug("Evaluate Finished: Resetting button state.")
        self._update_button_idle() 

    def _cleanup_after_worker(self) -> None:
        self._update_button_idle()
        super()._cleanup_after_worker()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if not LLAMA_CPP_AVAILABLE:
            err_msg = "llama-cpp-python is not installed. Loading aborted."
            log.error(err_msg)
            self.compute_error.emit(err_msg)
            return {"model_obj": None}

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

        llama_kwargs = {
            "n_ctx": inputs.get("n_ctx", 4096),
            "n_gpu_layers": inputs.get("gpu_layers", -1),
            "n_threads": None if inputs.get("n_threads", -1) == -1 else inputs.get("n_threads"),
            "n_batch": inputs.get("n_batch", 512),
            "flash_attn": inputs.get("flash_attn", False),
            "use_mmap": inputs.get("use_mmap", True),
            "verbose": False,
        }

        # KV-cache quantization: the UI provides type names, llama.cpp
        # expects GGML type enums.  Only forwarded when set away from the
        # f16 default so llama-cpp-python builds without the kwargs keep
        # working (the TypeError fallback below strips them again).
        _kv_type_consts = {"f16": "GGML_TYPE_F16", "bf16": "GGML_TYPE_BF16",
                           "q8_0": "GGML_TYPE_Q8_0", "q4_0": "GGML_TYPE_Q4_0"}
        import llama_cpp as _llama_cpp_mod
        for _key in ("type_k", "type_v"):
            _name = inputs.get(_key, "f16")
            if _name == "f16":
                continue
            _const = getattr(_llama_cpp_mod, _kv_type_consts.get(_name, ""), None)
            if _const is not None:
                llama_kwargs[_key] = _const
            else:
                log.warning(
                    f"KV cache type '{_name}' not supported by this "
                    f"llama_cpp build — '{_key}' ignored."
                )


        if prompt_cache := inputs.get("prompt_cache") or self.path_picker_prompt_cache.get_path():
            llama_kwargs.update({
                "prompt_cache": prompt_cache,
                "prompt_cache_all": inputs.get("prompt_cache_all", False),
                "prompt_cache_ro": inputs.get("prompt_cache_ro", False)
            })
            
        if (cram := inputs.get("cram", 0)) > 0:
            llama_kwargs["cram"] = cram

        try:
            test_instance = Llama(model_path=model_path, **llama_kwargs)
        except TypeError as te:
            log.warning(f"Llama() TypeError (unsupported param?): {te}")
            llama_kwargs.pop("type_k", None)
            llama_kwargs.pop("type_v", None)
            try:
                test_instance = Llama(model_path=model_path, **llama_kwargs)
            except Exception as e2:
                self.compute_error.emit(str(e2))
                return {"model_obj": None}
        except Exception as e:
            self.compute_error.emit(str(e))
            return {"model_obj": None}

        self.model_pool = GGUFModelPool(
            model_path=model_path,
            n_instances=self._pool_size,
            clear_on_return=inputs.get("clear_on_return", True),
            **llama_kwargs
        )
        
        self.model_pool.register_instance(test_instance) 
        self.model_pool.checkin(test_instance)

        return {"model_obj": {"backend": "gguf", "pool": self.model_pool}}

    def cleanup(self) -> None:
        log.info(f"Node Cleanup: Releasing resources for {self.node_name}")
        self.cancel_compute()
        self._unload_model()
        super().cleanup()
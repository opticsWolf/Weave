# -*- coding: utf-8 -*-
"""
GGUF Chat Manual Node

A ThreadedManualNode for inference using llama.cpp (GGUF).
It maintains conversation history, accepts markdown via graph input, and uses 
MarkdownWidget to render a live preview of the AI's streaming response.
Includes terminal-style Enter-to-send, Up/Down history navigation, a 
boolean trigger port for remote execution, and live graph streaming.
"""

import time
import uuid
from typing import Any, Dict, Optional, List, ClassVar

from PySide6.QtCore import Signal, Slot, Qt, QEvent
from PySide6.QtGui import QTextCursor
from PySide6.QtWidgets import (
    QFormLayout, QSpinBox, QComboBox,
    QVBoxLayout, QWidget, QHBoxLayout
)

from weave.widgetcore import WidgetCore, PortRole
from weave.threadednodes import ThreadedManualNode
from weave.noderegistry import register_node
from weave.node import VerticalSizePolicy
from weave.logger import get_logger

from weave.default_widgets.sync_button import SyncButton

# Import the new MarkdownWidget (fallback to local import if needed)
try:
    from weave.default_widgets.markdown_widget import MarkdownWidget
except ImportError:
    from markdown_widget import MarkdownWidget

log = get_logger("GGUFChat")

# ==============================================================================
# GGUF Chat Node 
# ==============================================================================

@register_node
class GGUFChatNode(ThreadedManualNode):
    
    text_generated = Signal(str)
    
    # V6 Custom Signal for bridging the worker thread to the GUI thread safely
    chunk_streamed = Signal(str)

    node_class: ClassVar[str] = "AI"
    node_subclass: ClassVar[str] = "Inference"
    node_name: ClassVar[Optional[str]] = "GGUF Chat Manual"
    node_description: ClassVar[Optional[str]] = "Stateful chat interface with remote trigger and interchangeable caching."
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "GGUF Chat", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # ── State ──
        self._chat_context: List[Dict[str, str]] = []
        self._history: List[str] = []
        self._history_idx: int = 0
        self._draft_text: str = ""
        self._current_kv_state: Optional[Any] = None

        # ── 1. Ports ──
        self.add_input("model_obj", datatype="gguf_model")  
        self.add_input("system_prompt", datatype="string")   
        self.add_input("user_prompt", datatype="string")  
        self.add_input("start_trigger", datatype="bool")     
        self.add_input("max_new_tokens", datatype="int")
        
        self.add_output("generated_text", datatype="string")
        self.add_output("chat_turn", datatype="dict")

        # ── 2. Layout & WidgetCore ──
        layout = QVBoxLayout()
        layout.setContentsMargins(5, 5, 5, 5)
        form = QFormLayout()

        self._widget_core = WidgetCore()
        self._widget_core.set_node(self)

        # ── 3. Widgets ──
        
        # Context Strategy Selection
        self._combo_strategy = QComboBox()
        self._combo_strategy.addItem("Method B: Full Re-Eval (Low RAM, Safe)", userData="re_eval")
        self._combo_strategy.addItem("Method A: State Serialize (Fast, Higher RAM)", userData="serialize")
        form.addRow("Context Strategy:", self._combo_strategy)
        self._widget_core.register_widget(
            "context_strategy", self._combo_strategy,
            role=PortRole.INTERNAL, datatype="str", default="re_eval", add_to_layout=False
        )

        # User Prompt (Using MarkdownWidget in Editor mode)
        self.text_prompt = MarkdownWidget(mode="editor")
        self.text_prompt._text_edit.setPlaceholderText("Type a message (Shift+Enter for newline)...")
        self.text_prompt._text_edit.setMaximumHeight(80)
        self.text_prompt._text_edit.installEventFilter(self) 
        
        form.addRow("Message:", self.text_prompt)
        self._widget_core.register_widget(
            "user_prompt", self.text_prompt, 
            role=PortRole.BIDIRECTIONAL, datatype="string", 
            default="", add_to_layout=False
        )

        # Config & Controls
        controls_layout = QHBoxLayout()
        
        self.spin_max_tokens = QSpinBox()
        self.spin_max_tokens.setRange(1, 16384)
        self.spin_max_tokens.setValue(512)
        controls_layout.addWidget(self.spin_max_tokens)
        
        # Action Widget (Clear)
        self.btn_clear = SyncButton(initial_text="Clear Context")
        self.btn_clear.clicked.connect(self._clear_context)
        controls_layout.addWidget(self.btn_clear)
        
        form.addRow("Tokens:", controls_layout)
        
        self._widget_core.register_widget(
            "max_new_tokens", self.spin_max_tokens, 
            role=PortRole.BIDIRECTIONAL, datatype="int", 
            default=512, add_to_layout=False
        )
        self._widget_core.register_widget("btn_clear", self.btn_clear, role=PortRole.INTERNAL, add_to_layout=False)

        # Live Markdown Display (Using MarkdownWidget in Display mode)
        self.text_preview = MarkdownWidget(mode="display")
        self.text_preview._text_edit.setPlaceholderText("Markdown response preview...")
        form.addRow("Preview:", self.text_preview)
        
        self._widget_core.register_widget(
            "preview_display", self.text_preview, 
            role=PortRole.DISPLAY, datatype="string", 
            default="", add_to_layout=False
        )

        # Action Widget (Execute)
        self.btn_run = SyncButton(initial_text="Send Message")
        self.btn_run.setFixedHeight(30)
        self.btn_run.setStyleSheet("font-weight: bold;")
        self.btn_run.clicked.connect(self.execute) 

        layout.addLayout(form)
        layout.addWidget(self.btn_run)
        self._widget_core.register_widget("btn_run", self.btn_run, role=PortRole.INTERNAL, add_to_layout=False)

        container = QWidget()
        container.setLayout(layout)
        
        # Wire UI signals
        self._widget_core.value_changed.connect(self._on_value_changed)
        self._widget_core.port_value_written.connect(self._on_port_value_written)
        
        # Wire the Custom Stream Signal to the Main Thread Slot
        self.chunk_streamed.connect(self._on_chunk_streamed)
        
        # ── 4. Mount & Patch ──
        self.set_content_widget(container)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    # ── Key Intercepts (History Buffer & Enter-To-Send) ─────────────

    def eventFilter(self, obj: Any, event: QEvent) -> bool:
        if obj == self.text_prompt._text_edit and event.type() == QEvent.Type.KeyPress:
            key = event.key()
            modifiers = event.modifiers()
            
            if key in (Qt.Key_Return, Qt.Key_Enter):
                if modifiers & Qt.ShiftModifier:
                    return False  
                else:
                    self.execute()
                    return True  
                    
            elif key == Qt.Key_Up:
                self._navigate_history(-1)
                return True
                
            elif key == Qt.Key_Down:
                self._navigate_history(1)
                return True
                
        return super().eventFilter(obj, event)

    def _navigate_history(self, direction: int) -> None:
        if not self._history:
            return

        if self._history_idx == len(self._history):
            self._draft_text = self.text_prompt.get_markdown()

        new_idx = self._history_idx + direction

        if new_idx < 0:
            new_idx = 0
        elif new_idx > len(self._history):
            new_idx = len(self._history)

        if new_idx == self._history_idx:
            return

        self._history_idx = new_idx
        text_to_restore = self._draft_text if self._history_idx == len(self._history) else self._history[self._history_idx]

        self._widget_core.apply_port_value("user_prompt", text_to_restore)
        self.text_prompt._text_edit.moveCursor(QTextCursor.MoveOperation.End)

    # ── State Management ────────────────────────────────────────────

    def get_state(self) -> Dict[str, Any]:
        state = super().get_state()
        state["gguf_chat"] = {
            "chat_context": self._chat_context,
            "history": self._history
        }
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        with self._widget_core.suppress_signals():
            super().restore_state(state)
            ns = state.get("gguf_chat", {})
            self._chat_context = ns.get("chat_context", [])
            self._history = ns.get("history", [])
            self._history_idx = len(self._history)
            self._current_kv_state = None

    @Slot(str)
    def _on_value_changed(self, port_name: str) -> None:
        self.on_ui_change()

    @Slot(str, object)
    def _on_port_value_written(self, port_name: str, value: Any) -> None:
        if port_name == "system_prompt":
            self._current_kv_state = None
            
        elif port_name == "start_trigger" and value is True:
            self.execute()

    def _clear_context(self) -> None:
        self._chat_context.clear()
        self._current_kv_state = None
        self._widget_core.push_display("preview_display", "<i>Chat context cleared.</i>")
        log.info("Chat context and node state cleared.")

    @Slot(str)
    def _on_chunk_streamed(self, chunk_text: str) -> None:
        """Runs on the Main Thread. Receives text from the Worker Thread and updates the UI."""
        try:
            self._widget_core.push_display("preview_display", chunk_text)
            # Auto-scroll down
            sb = self.text_preview._text_edit.verticalScrollBar()
            sb.setValue(sb.maximum())
        except Exception as exc:
            log.error(f"Exception in _on_chunk_streamed: {exc}")

    # ── UI State Management ─────────────────────────────────────────

    def execute(self) -> None:
        if self._is_computing:
            self.cancel_compute()
        else:
            current_text = self.text_prompt.get_markdown().strip()
            if current_text:
                if not self._history or self._history[-1] != current_text:
                    self._history.append(current_text)
                    if len(self._history) > 100:  
                        self._history.pop(0)
            
            self._history_idx = len(self._history)
            self._draft_text = ""
            
            self.btn_run.set_label("Cancel Generation")
            
            # Instant feedback that the node heard the click
            self._widget_core.push_display("preview_display", "<i>Thinking...</i>")
            
            super().execute()

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        
        self.btn_run.set_label("Send Message")
        result = self._get_cached_value("generated_text")
        if result:
            self.text_generated.emit(result)
            self._widget_core.apply_port_value("user_prompt", "")

    def _cleanup_after_worker(self) -> None:
        self.btn_run.set_label("Send Message")
        super()._cleanup_after_worker()

    # ── Computation (Worker Thread) ─────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        model_dict = inputs.get("model_obj")
        
        if not model_dict or model_dict.get("backend") != "gguf" or not ("model" in model_dict or "pool" in model_dict):
            self.compute_error.emit("Error: Invalid GGUF model object.")
            return {"generated_text": "Error: No valid GGUF model loaded."}

        try:
            val_prompt = inputs.get("user_prompt")
            prompt = str(val_prompt) if val_prompt is not None else ""
            
            val_sys = inputs.get("system_prompt")
            sys_prompt = str(val_sys) if val_sys is not None else "You are a helpful assistant."
            
            max_tokens = int(inputs.get("max_new_tokens") or 512)
            strategy = inputs.get("context_strategy", "re_eval")

            current_context = list(self._chat_context)
            current_context.append({"role": "user", "content": prompt})
            
            full_messages = [{"role": "system", "content": sys_prompt}] + current_context

            if self.is_compute_cancelled():
                return {"generated_text": "Cancelled"}

            result = self._run_gguf(model_dict, full_messages, max_tokens, strategy)

            self._chat_context.append({"role": "user", "content": prompt})
            self._chat_context.append({"role": "assistant", "content": result})

            chat_turn = {
                "turn_id": str(uuid.uuid4()),
                "timestamp": time.time(),
                "user": prompt,
                "ai": result
            }

            return {
                "generated_text": result, 
                "chat_turn": chat_turn
            }

        except Exception as e:
            log.error(f"Inference error in compute: {e}")
            self.compute_error.emit(str(e))
            return {"generated_text": f"Error: {str(e)}"}

    def _run_gguf(self, model_dict: Dict[str, Any], messages: List[Dict[str, str]], max_tokens: int, strategy: str) -> str:
        pool = model_dict.get("pool")
        
        if pool is not None:
            model = pool.checkout()
            if model is None:
                raise RuntimeError("Model pool exhausted. Increase pool size or wait for active chats to finish.")
            
            try:
                if strategy == "serialize":
                    log.info("Using Method A: KV State Serialization")
                    if self._current_kv_state is not None:
                        try:
                            model.load_state(self._current_kv_state)
                            msgs_to_send = [messages[-1]]
                        except Exception as e:
                            log.warning(f"Failed to load KV state, falling back to full eval: {e}")
                            msgs_to_send = messages
                    else:
                        msgs_to_send = messages
                        
                    response = self._execute_inference(model, msgs_to_send, max_tokens)
                    self._current_kv_state = model.save_state()
                    return response
                    
                else:
                    log.info("Using Method B: Full Context Re-Evaluation")
                    return self._execute_inference(model, messages, max_tokens)
                    
            finally:
                pool.checkin(model)
        else:
            model = model_dict.get("model")
            if model is None:
                raise RuntimeError("No model or pool found in the GGUF dictionary.")
            return self._execute_inference(model, messages, max_tokens)

    def _execute_inference(self, model: Any, messages: List[Dict[str, str]], max_tokens: int) -> str:
        stream = model.create_chat_completion(
            messages=messages,
            max_tokens=max_tokens,
            stream=True,
        )
        
        full_response = ""
        for chunk in stream:
            if self.is_compute_cancelled():
                return full_response + "\n\n*[Cancelled]*"
                
            delta = chunk['choices'][0].get('delta', {})
            if 'content' in delta:
                content = delta['content']
                full_response += content
                
                # 1. Update internal preview window (via Main Thread slot)
                self.chunk_streamed.emit(full_response)
                
                # 2. V6 Stream Emission to downstream graph nodes
                self.emit_stream("generated_text", full_response, throttle_ms=50)
                
        return full_response

    def cleanup(self) -> None:
        self.cancel_compute()
        self._current_kv_state = None
        super().cleanup()
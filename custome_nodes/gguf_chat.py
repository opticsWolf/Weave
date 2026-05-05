# -*- coding: utf-8 -*-
"""
GGUF Chat Manual Node

A ThreadedManualNode for inference using llama.cpp (GGUF).
It maintains conversation history, accepts Markdown input, and uses 
MarkdownConverter to render a live preview of the AI's streaming response.
Includes terminal-style Enter-to-send and Up/Down history navigation.
Now supports Context Strategy selection (Serialization vs Full Re-Evaluation).
"""

import time
import uuid
from typing import Any, Dict, Optional, List, ClassVar

from PySide6.QtCore import Signal, Slot, Qt, QEvent
from PySide6.QtGui import QTextCursor
from PySide6.QtWidgets import (
    QFormLayout, QTextEdit, QSpinBox, QComboBox,
    QPushButton, QVBoxLayout, QWidget, QHBoxLayout
)

from weave.widgetcore import WidgetCore, PortRole
from weave.threadednodes import ThreadedManualNode
from weave.noderegistry import register_node
from weave.node import VerticalSizePolicy
from weave.logger import get_logger

# Assuming this converter exists in your project structure based on original imports
try:
    from weave.default_nodes.markdown_converter import MarkDownConverter
except ImportError:
    # Fallback if the specific path isn't available
    class MarkDownConverter:
        def __init__(self, *args, **kwargs): pass
        def convert(self, text): return f"<pre>{text}</pre>"

log = get_logger("GGUFChat")


@register_node
class GGUFChatNode(ThreadedManualNode):
    
    # Custom signal for downstream nodes to react to final text generation
    text_generated = Signal(str)

    node_class: ClassVar[str] = "AI"
    node_subclass: ClassVar[str] = "Inference"
    node_name: ClassVar[Optional[str]] = "GGUF Chat Manual"
    node_description: ClassVar[Optional[str]] = "Stateful chat interface with interchangeable caching strategies."
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "GGUF Chat", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # ── State ──
        self._chat_context: List[Dict[str, str]] = []
        self._history: List[str] = []
        self._history_idx: int = 0
        self._draft_text: str = ""
        self._converter = MarkDownConverter(safe_mode=True, hard_breaks=True)
        
        # Binary state storage for Context Method A
        self._current_kv_state: Optional[Any] = None

        # ── Ports ──
        self.add_input("model_obj", datatype="gguf_model")  
        self.add_input("user_prompt", datatype="str")  
        self.add_input("system_prompt", datatype="str")  
        self.add_input("max_new_tokens", datatype="int")
        
        self.add_output("generated_text", datatype="str")
        self.add_output("chat_turn", datatype="dict")

        # ── UI Setup ──
        self._widget_core = WidgetCore()
        self._widget_core.set_node(self)
        
        layout = QVBoxLayout()
        layout.setContentsMargins(5, 5, 5, 5)
        form = QFormLayout()

        # Context Strategy Selection
        self._combo_strategy = QComboBox()
        self._combo_strategy.addItem("Method B: Full Re-Eval (Low RAM, Safe)", userData="re_eval")
        self._combo_strategy.addItem("Method A: State Serialize (Fast, Higher RAM)", userData="serialize")
        form.addRow("Context Strategy:", self._combo_strategy)
        self._widget_core.register_widget(
            "context_strategy", self._combo_strategy,
            role=PortRole.INTERNAL, datatype="str", default="re_eval", add_to_layout=False
        )

        # System Prompt
        self.text_system_prompt = QTextEdit()
        self.text_system_prompt.setPlaceholderText("System prompt...")
        self.text_system_prompt.setMaximumHeight(50)
        self.text_system_prompt.setAcceptRichText(False)
        form.addRow("System:", self.text_system_prompt)
        
        self._widget_core.register_widget(
            "system_prompt", self.text_system_prompt, 
            role=PortRole.BIDIRECTIONAL, datatype="str", 
            default="You are a helpful assistant.",
            getter=lambda: self.text_system_prompt.toPlainText(),
            setter=lambda v: self.text_system_prompt.setPlainText(str(v)),
            add_to_layout=False
        )

        # User Prompt (Modified with EventFilter for Key Intercepts)
        self.text_prompt = QTextEdit()
        self.text_prompt.setPlaceholderText("Type a message (Shift+Enter for newline)...")
        self.text_prompt.setMaximumHeight(80)
        self.text_prompt.setAcceptRichText(False)
        self.text_prompt.installEventFilter(self) # <-- Intercepts keys
        form.addRow("Message:", self.text_prompt)
        
        self._widget_core.register_widget(
            "user_prompt", self.text_prompt, 
            role=PortRole.BIDIRECTIONAL, datatype="str", 
            default="",
            getter=lambda: self.text_prompt.toPlainText(),
            setter=lambda v: self.text_prompt.setPlainText(str(v)),
            add_to_layout=False
        )

        # Config & Controls
        controls_layout = QHBoxLayout()
        
        self.spin_max_tokens = QSpinBox()
        self.spin_max_tokens.setRange(1, 16384)
        self.spin_max_tokens.setValue(512)
        controls_layout.addWidget(self.spin_max_tokens)
        
        self.btn_clear = QPushButton("Clear Context")
        self.btn_clear.clicked.connect(self._clear_context)
        controls_layout.addWidget(self.btn_clear)
        
        form.addRow("Tokens:", controls_layout)
        
        self._widget_core.register_widget(
            "max_new_tokens", self.spin_max_tokens, 
            role=PortRole.BIDIRECTIONAL, datatype="int", 
            default=512, add_to_layout=False
        )

        # Live Markdown Display
        self.text_preview = QTextEdit()
        self.text_preview.setReadOnly(True)
        self.text_preview.setMinimumHeight(150)
        self.text_preview.setPlaceholderText("Markdown response preview...")
        form.addRow("Preview:", self.text_preview)
        
        self._widget_core.register_widget(
            "preview_display", self.text_preview, 
            role=PortRole.DISPLAY, datatype="str", 
            default="",
            getter=lambda: self.text_preview.toHtml(),
            setter=lambda v: self.text_preview.setHtml(str(v)),
            add_to_layout=False
        )

        # Execute Button
        self.btn_run = QPushButton("Send Message")
        self.btn_run.setFixedHeight(30)
        self.btn_run.setStyleSheet("font-weight: bold;")
        self.btn_run.clicked.connect(self.execute) 

        layout.addLayout(form)
        layout.addWidget(self.btn_run)

        container = QWidget()
        container.setLayout(layout)
        
        # Wire UI signals
        self._widget_core.value_changed.connect(self._on_value_changed)
        self._widget_core.port_value_written.connect(self._on_port_value_written)
        self.data_updated.connect(self._sync_display)
        
        self.set_content_widget(container)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    # ── Key Intercepts (History Buffer & Enter-To-Send) ─────────────

    def eventFilter(self, obj: Any, event: QEvent) -> bool:
        """Intercept keys on the text_prompt to handle history & enter to send."""
        if obj == self.text_prompt and event.type() == QEvent.Type.KeyPress:
            key = event.key()
            modifiers = event.modifiers()
            
            # Send message on Enter (Shift+Enter bypassed to create newline)
            if key in (Qt.Key_Return, Qt.Key_Enter):
                if modifiers & Qt.ShiftModifier:
                    return False  
                else:
                    self.execute()
                    return True  # Consume the key
                    
            # Navigate History Up
            elif key == Qt.Key_Up:
                self._navigate_history(-1)
                return True
                
            # Navigate History Down
            elif key == Qt.Key_Down:
                self._navigate_history(1)
                return True
                
        return super().eventFilter(obj, event)

    def _navigate_history(self, direction: int) -> None:
        """Moves through the message history and safely displays the text."""
        if not self._history:
            return

        if self._history_idx == len(self._history):
            self._draft_text = self.text_prompt.toPlainText()

        new_idx = self._history_idx + direction

        if new_idx < 0:
            new_idx = 0
        elif new_idx > len(self._history):
            new_idx = len(self._history)

        if new_idx == self._history_idx:
            return

        self._history_idx = new_idx

        if self._history_idx == len(self._history):
            text_to_restore = self._draft_text
        else:
            text_to_restore = self._history[self._history_idx]

        self._widget_core.apply_port_value("user_prompt", text_to_restore)
        self.text_prompt.moveCursor(QTextCursor.MoveOperation.End)


    # ── State Management for Undo & Serialization ───────────────────

    def get_state(self) -> Dict[str, Any]:
        state = super().get_state()
        state["gguf_chat"] = {
            "chat_context": self._chat_context,
            "history": self._history
            # Note: We purposely do NOT serialize the raw KV Cache binary blob here
            # as it's purely ephemeral and would break node JSON saving.
        }
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        super().restore_state(state)
        ns = state.get("gguf_chat", {})
        self._chat_context = ns.get("chat_context", [])
        self._history = ns.get("history", [])
        self._history_idx = len(self._history)
        self._current_kv_state = None # Invalidate cache on graph load

    @Slot(str)
    def _on_value_changed(self, port_name: str) -> None:
        try:
            # If system prompt is changed, we MUST wipe the KV cache state 
            # because the history evaluates differently now
            if port_name == "system_prompt":
                self._current_kv_state = None
            self.on_ui_change()
        except Exception as exc:
            log.error(f"Exception in _on_value_changed: {exc}")

    @Slot(str, object)
    def _on_port_value_written(self, port_name: str, value: Any) -> None:
        pass

    def _clear_context(self) -> None:
        try:
            self._chat_context.clear()
            self._current_kv_state = None
            self._widget_core.apply_port_value("preview_display", "<i>Chat context cleared.</i>")
            log.info("Chat context and node state cleared.")
        except Exception as exc:
            log.error(f"Exception in _clear_context: {exc}")

    @Slot()
    def _sync_display(self) -> None:
        try:
            live_text = self._get_cached_value("live_text")
            if live_text is not None:
                html = self._converter.convert(str(live_text))
                self._widget_core.apply_port_value("preview_display", html)
                
                sb = self.text_preview.verticalScrollBar()
                sb.setValue(sb.maximum())
        except Exception as exc:
            log.error(f"Exception in _sync_display: {exc}")


    # ── UI State Management ─────────────────────────────────────────

    def execute(self) -> None:
        if self._is_computing:
            self.cancel_compute()
        else:
            current_text = self.text_prompt.toPlainText().strip()
            if current_text:
                if not self._history or self._history[-1] != current_text:
                    self._history.append(current_text)
                    if len(self._history) > 100:  
                        self._history.pop(0)
            
            self._history_idx = len(self._history)
            self._draft_text = ""
            
            self.btn_run.setText("Cancel Generation")
            super().execute()

    def on_evaluate_finished(self) -> None:
        self.btn_run.setText("Send Message")
        
        result = self._get_cached_value("generated_text")
        if result:
            self.text_generated.emit(result)
            self._widget_core.apply_port_value("user_prompt", "")
            
        super().on_evaluate_finished()

    def _cleanup_after_worker(self) -> None:
        self.btn_run.setText("Send Message")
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
            
            # The full array of messages up to this turn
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
                "chat_turn": chat_turn,
                "live_text": result
            }

        except Exception as e:
            log.error(f"Inference error in compute: {e}")
            self.compute_error.emit(str(e))
            return {"generated_text": f"Error: {str(e)}"}

    def _run_gguf(self, model_dict: Dict[str, Any], messages: List[Dict[str, str]], max_tokens: int, strategy: str) -> str:
        """
        Routes inference through the model pool, applying the selected context strategy.
        """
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
                            # Restore the memory map specific to THIS chat node
                            model.load_state(self._current_kv_state)
                            # We only need to provide the newest message now
                            msgs_to_send = [messages[-1]]
                        except Exception as e:
                            log.warning(f"Failed to load KV state, falling back to full eval: {e}")
                            msgs_to_send = messages
                    else:
                        msgs_to_send = messages
                        
                    response = self._execute_inference(model, msgs_to_send, max_tokens)
                    
                    # Capture the mutated KV Cache for the next turn BEFORE returning to pool
                    self._current_kv_state = model.save_state()
                    return response
                    
                else:
                    log.info("Using Method B: Full Context Re-Evaluation")
                    return self._execute_inference(model, messages, max_tokens)
                    
            finally:
                pool.checkin(model)
        else:
            # Fallback single-instance mode (assumes no complex multithreaded sharing)
            model = model_dict.get("model")
            if model is None:
                raise RuntimeError("No model or pool found in the GGUF dictionary.")
            return self._execute_inference(model, messages, max_tokens)


    def _execute_inference(self, model: Any, messages: List[Dict[str, str]], max_tokens: int) -> str:
        """Core inference streaming loop."""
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
                self.emit_intermediate({"live_text": full_response})
                
        return full_response


    def cleanup(self) -> None:
        self.cancel_compute()
        self._current_kv_state = None
        super().cleanup()
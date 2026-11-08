# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Advanced Text File Loader for Weave V6.
Supports manual path picking, upstream path injection, manual UI reloading,
and upstream execution triggers.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Signal, QTimer
from PySide6.QtWidgets import ( QComboBox, QCheckBox,
                               QDoubleSpinBox, QFormLayout, QLabel )
from weave.node.base import VerticalSizePolicy
from weave.node.threaded import ThreadedNode, ThreadedManualNode
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import ACTION
from weave.logger import get_logger
from weave.widgets.path_picker import PathPickerWidget
from weave.widgets.sync_button import SyncButton

log = get_logger("AdvancedTextLoader")


@register_node
class AdvancedTextLoaderNode(ThreadedNode):
    """
    Advanced source node that loads text from a file.
    Can be driven manually, by an upstream filepath, or re-triggered dynamically.
    """
    node_state_api = 1   # owns a hand-written state dict

    text_loaded = Signal(str)

    node_class:           ClassVar[str]                 = "IO"
    node_subclass:        ClassVar[str]                 = "File"
    node_name:            ClassVar[Optional[str]]       = "Advanced Text Loader"
    node_description:     ClassVar[Optional[str]]       = "Loads text with dynamic filepath input, trigger, and manual reload capabilities."
    node_tags:            ClassVar[Optional[List[str]]] = ["file", "load", "text", "read", "io", "advanced", "trigger"]
    node_icon:            ClassVar[Optional[str]]       = "file-text"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Advanced Text Loader", initial_path: str = "", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Graph Ports
        self.add_input("filepath", datatype="filepath")
        self.add_input("reload", datatype="exec")  # Pulsing this port forces a reload
        self.add_output("text", datatype="string")
        self.add_output("filepath_out", datatype="filepath")

        # 2. Layout & Core Setup
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Path Picker Widget
        self.path_picker = PathPickerWidget(mode="file")
        if initial_path:
            self.path_picker.set_path(initial_path)
        form.addRow("File:", self.path_picker)

        # 4. Reload Button (Uses SyncButton for semantic styling and mirror contracts)
        self._btn_reload = SyncButton(initial_text="Reload")
        self._btn_reload.clicked.connect(self._on_reload_clicked)
        form.addRow(" ", self._btn_reload)

        # 5. Encoding Selector
        self._combo_encoding = QComboBox()
        self._combo_encoding.addItems(["utf-8", "latin-1", "ascii", "utf-16", "cp1252"])
        form.addRow("Encoding:", self._combo_encoding)

        # 6. Status Readout
        self._label_status = QLabel("Ready")
        self._label_status.setStyleSheet("color: gray; font-style: italic; font-size: 11px;")
        form.addRow("Status:", self._label_status)

        # 7. Register Widgets

        # CRITICAL: Binding the picker to the "filepath" port using PortRole.INPUT.
        # This tells the WidgetCore to auto-disable the widget and overwrite its text
        # visually when an edge is connected to the "filepath" graph port.
        self._widget_core.register_widget(
            "filepath",
            self.path_picker,
            role=PortRole.INPUT,
            datatype="filepath",
            default=str(initial_path),
            add_to_layout=False,
        )

        self._widget_core.register_widget(
            "internal_encoding",
            self._combo_encoding,
            role=PortRole.INTERNAL,
            datatype="string",
            default="utf-8",
            add_to_layout=False,
        )

        self._widget_core.register_widget(
            "btn_reload",
            self._btn_reload,
            role=PortRole.INTERNAL,
            add_to_layout=False,
            policy=ACTION
        )

        self._widget_core.register_widget(
            "status",
            self._label_status,
            role=PortRole.DISPLAY,
            datatype="string",
            default="Ready",
            add_to_layout=False,
        )

        # 8. Mount & Lifecycle
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()
        self.on_ui_change()

        # Thread sync state
        self._sync_status: str = "Ready"
        self._sync_filepath: Optional[str] = None

    def _on_reload_clicked(self) -> None:
        """Fires when the manual UI reload button is clicked."""
        self.set_dirty("Manual reload clicked")

    def on_pulse(self, port_name: str, sender: Any, payload: Any = None) -> None:
        """Fires when an upstream node sends a discrete execution pulse."""
        if port_name == "reload":
            self.set_dirty("Upstream trigger pulsed")
        else:
            super().on_pulse(port_name, sender, payload)

    # ── Computation (Worker Thread) ──────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Reads the file safely from the background thread."""
        self._sync_filepath = None
        if self.is_compute_cancelled():
            return {"text": "", "filepath_out": None}

        # The 'filepath' comes either from the upstream graph node (if connected)
        # or the fallback PathPickerWidget (if disconnected).
        path_str = inputs.get("filepath")
        encoding = inputs.get("internal_encoding", "utf-8")

        # Capture the incoming path to sync back to the main thread UI later
        self._sync_filepath = str(path_str) if path_str else ""

        if not path_str or not str(path_str).strip():
            self._sync_status = "No file selected."
            return {"text": "", "filepath_out": None}

        path = Path(str(path_str))
        if not path.is_file():
            self._sync_status = "File not found."
            return {"text": "", "filepath_out": path}

        try:
            content = path.read_text(encoding=encoding)

            if self.is_compute_cancelled():
                return {"text": "", "filepath_out": None}

            self._sync_status = f"Loaded {len(content):,} chars."
            return {"text": content, "filepath_out": path}

        except UnicodeDecodeError:
            self._sync_status = f"Decode Error ({encoding}). Try another."
            log.error(f"Failed to decode {path.name} using {encoding}")
            return {"text": "", "filepath_out": path}
        except Exception as exc:
            self._sync_status = f"Read Error: {str(exc)[:20]}"
            log.error(f"Error reading file {path}: {exc}")
            return {"text": "", "filepath_out": path}

    # ── Main Thread Hooks ────────────────────────────────────────────────────

    def on_evaluate_finished(self) -> None:
        """Called on main thread when compute() returns."""
        super().on_evaluate_finished()

        # Sync cosmetic UI status via push_display to bypass eval fence
        self._widget_core.push_display("status", self._sync_status)

        # Safely reflect upstream dynamic path in the UI widget
        if getattr(self, "_sync_filepath", None) is not None:
            current_ui_path = str(self._widget_core.get_port_value("filepath") or "")
            if self._sync_filepath != current_ui_path:
                with self._widget_core.suppress_signals():
                    self._widget_core.apply_port_value("filepath", self._sync_filepath)

        val = self._get_cached_value("text")
        if val is not None:
            self.text_loaded.emit(val)

    # ── State Persistence ────────────────────────────────────────────────────

    def get_state(self) -> Dict[str, Any]:
        """Explicitly capture path state."""
        state = super().get_state()
        val = self._widget_core.get_port_value("filepath")
        if not val and hasattr(self.path_picker, 'get_path'):
            val = self.path_picker.get_path()
        state["path_content"] = str(val or "")
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        """Restore path state silently."""
        super().restore_state(state)
        content = state.get("path_content", "")
        with self._widget_core.suppress_signals():
            self._widget_core.apply_port_value("filepath", content)
            if hasattr(self.path_picker, 'set_path'):
                self.path_picker.set_path(content)

    def cleanup(self) -> None:
        """Release resources safely."""
        self.cancel_compute()
        self._btn_reload.cleanup()
        super().cleanup()


@register_node
class AdvancedTextSaverNode(ThreadedManualNode):
    """
    Advanced destination node that saves text content.
    Inherits from ThreadedManualNode to cleanly hijack the evaluation loop,
    allowing robust debouncing and manual triggers using native Weave APIs.
    """
    node_state_api = 1   # owns a hand-written state dict

    file_saved = Signal(Path)

    node_class:           ClassVar[str]                 = "IO"
    node_subclass:        ClassVar[str]                 = "File"
    node_name:            ClassVar[Optional[str]]       = "Advanced Text Saver"
    node_description:     ClassVar[Optional[str]]       = "Saves text to a file manually or automatically with a debounce timer."
    node_tags:            ClassVar[Optional[List[str]]] = ["file", "save", "text", "write", "io", "auto-save", "timer"]
    node_icon:            ClassVar[Optional[str]]       = "file-export"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Advanced Text Saver", initial_path: str = "", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # Track execution intent so we can instantly update UI without triggering disk writes
        self._intent_to_save = False
        self._sync_status_update = True

        # 1. Graph Ports
        self.add_input("text", datatype="string")
        self.add_input("filepath", datatype="filepath")
        self.add_output("saved_path", datatype="filepath")
        self.add_output("on_saved", datatype="exec")  # Fires a pulse when saving finishes

        # 2. Timer Setup
        self._auto_save_timer = QTimer(self)
        self._auto_save_timer.setSingleShot(True)
        # Directly connect the timer to the native framework evaluation
        self._auto_save_timer.timeout.connect(self.execute)

        # 3. Layout & Core Setup
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 4. Widgets
        self.path_picker = PathPickerWidget(mode="save_file")
        if initial_path:
            self.path_picker.set_path(initial_path)
        form.addRow("Destination:", self.path_picker)

        self._chk_autosave = QCheckBox("Enable Auto-Save")
        self._chk_autosave.setChecked(True)
        form.addRow("", self._chk_autosave)

        self._spin_delay = QDoubleSpinBox()
        self._spin_delay.setRange(0.5, 10000.0)
        self._spin_delay.setSuffix(" sec")
        self._spin_delay.setValue(2.0)
        self._spin_delay.setSingleStep(0.5)
        form.addRow("Delay:", self._spin_delay)

        self._btn_save = SyncButton(initial_text="Save Now",
                                    initial_icon="device-floppy")
        # Route directly to the native execute command
        self._btn_save.clicked.connect(self.execute)
        form.addRow(self._btn_save)

        self._label_status = QLabel("Ready")
        self._label_status.setStyleSheet("color: gray; font-style: italic; font-size: 11px;")
        form.addRow("Status:", self._label_status)

        # 5. Widget Registration
        self._widget_core.register_widget(
            "filepath", self.path_picker, role=PortRole.INPUT,
            datatype="filepath", default=str(initial_path), add_to_layout=False
        )
        self._widget_core.register_widget(
            "auto_save", self._chk_autosave, role=PortRole.INTERNAL,
            datatype="bool", default=True, add_to_layout=False
        )
        self._widget_core.register_widget(
            "delay_sec", self._spin_delay, role=PortRole.INTERNAL,
            datatype="float", default=2.0, add_to_layout=False
        )
        self._widget_core.register_widget(
            "btn_save", self._btn_save, role=PortRole.INTERNAL,
            policy=ACTION, add_to_layout=False
        )
        self._widget_core.register_widget(
            "status", self._label_status, role=PortRole.DISPLAY,
            datatype="string", default="Ready", add_to_layout=False
        )

        # 6. Declarative UI Toggling (V6)
        self._widget_core.bind_visibility(
            trigger_port="auto_save",
            mapping={
                True: ["delay_sec"],
                False: ["btn_save"]
            }
        )

        # 7. Mount & Lifecycle
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()
        self.on_ui_change()

        # Cross-thread syncing states
        self._sync_status: str = "Ready"
        self._sync_filepath: Optional[str] = None
        self._sync_text: str = ""

        # Safe main-thread state tracking to avoid redundant saves
        self._last_saved_text: str = ""
        self._last_saved_filepath: str = ""


    # ── Interaction & Gating ─────────────────────────────────────────────────

    def execute(self) -> None:
        """Hijack the native execute sequence to flag this as a true disk write."""
        self._auto_save_timer.stop()
        self._intent_to_save = True  # Tell the worker to write to disk

        if hasattr(self, "_widget_core"):
            self._widget_core.push_display("status", "Evaluating...")

        # Native ThreadedManualNode execution (gathers inputs safely and starts worker)
        super().execute()

    def set_dirty(self, reason: str = "value_change") -> None:
        """
        Since we inherit from ThreadedManualNode, calling super().set_dirty() safely
        flushes the graph cache without automatically spawning evaluation storms.
        We manage our debounce timer here and run UI-syncing dry-runs.
        """
        super().set_dirty(reason)
        if self._is_restoring():
            return

        # 1. Structural graph changes (user connecting a wire) trigger an immediate real save.
        if reason and ("edge" in reason or reason == "pulse"):
            self.execute()
            return

        # 2. Run an immediate background dry-run strictly to update UI components
        #    with the upstream inputs. This bypasses disk-write logic.
        self._intent_to_save = False
        super().execute()

        # 3. For standard data changes, we implement the disk-write debounce
        auto_save = True
        delay_sec = 2.0
        if hasattr(self, "_widget_core"):
            auto_save = bool(self._widget_core.get_port_value("auto_save"))
            delay_sec = float(self._widget_core.get_port_value("delay_sec") or 2.0)

        if auto_save:
            # Restart the timer. When it pops, it calls self.execute() for real.
            self._auto_save_timer.start(int(delay_sec * 1000))
            if hasattr(self, "_widget_core"):
                self._widget_core.push_display("status", f"Saving in {delay_sec:.1f}s...")
        else:
            self._auto_save_timer.stop()
            if hasattr(self, "_widget_core"):
                self._widget_core.push_display("status", "Pending manual save...")


    # ── Computation (Worker Thread) ──────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Writes the file safely from the background thread, avoiding disk if dry-run."""
        self._sync_filepath = None
        if self.is_compute_cancelled():
            return {"saved_path": None}

        text = str(inputs.get("text", "") or "")
        path_str = str(inputs.get("filepath", "") or "")

        # Capture exactly what we are evaluating for main-thread confirmation
        self._sync_filepath = path_str
        self._sync_text = text

        intent = getattr(self, "_intent_to_save", False)

        # Determine the fallback dictionary so output cache is unaffected by dry runs
        prev_path = getattr(self, "_last_saved_filepath", "")
        safe_return = {"saved_path": Path(prev_path) if prev_path else None}

        if not path_str:
            if intent:
                self._sync_status = "Awaiting destination path..."
                self._sync_status_update = True
            else:
                self._sync_status_update = False
            return safe_return

        # If it's just a dry run (initiated by set_dirty), don't touch the disk!
        if not intent:
            self._sync_status_update = False
            return safe_return

        self._sync_status_update = True

        # Safe deduplication on the worker thread. Skips disk I/O if nothing changed.
        if text == getattr(self, "_last_saved_text", "") and path_str == getattr(self, "_last_saved_filepath", ""):
            self._sync_status = "Up to date."
            return {"saved_path": Path(path_str)}

        path = Path(path_str)

        try:
            # Ensure parent directories exist
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")

            if self.is_compute_cancelled():
                return {"saved_path": None}

            self._sync_status = f"Saved {len(text):,} chars."
            return {"saved_path": path}

        except Exception as exc:
            self._sync_status = f"Write Error: {str(exc)[:40]}"
            log.error(f"Error saving file {path}: {exc}")
            return safe_return


    # ── Main Thread Hooks ────────────────────────────────────────────────────

    def on_evaluate_finished(self) -> None:
        """Called on main thread when compute() finishes executing."""
        super().on_evaluate_finished()

        # Update status display only if this was an intended save run (or missing path)
        if getattr(self, "_sync_status_update", True):
            self._widget_core.push_display("status", getattr(self, "_sync_status", "Ready"))

        # ALWAYS safely reflect upstream dynamic path in the UI widget (even on dry runs!)
        if getattr(self, "_sync_filepath", None) is not None:
            current_ui_path = str(self._widget_core.get_port_value("filepath") or "")
            if self._sync_filepath != current_ui_path:
                with self._widget_core.suppress_signals():
                    self._widget_core.apply_port_value("filepath", self._sync_filepath)

        # Emitting graph pulses must only happen when an actual disk write was intended
        if getattr(self, "_intent_to_save", False):
            val = self._get_cached_value("saved_path")
            if val is not None:
                # Only update deduplication tracking memory on successful write
                if getattr(self, "_sync_status", "").startswith("Saved"):
                    self._last_saved_text = self._sync_text
                    self._last_saved_filepath = self._sync_filepath

                self.file_saved.emit(val)
                # Pulse the execution port so downstream loaders know to reload
                self.pulse("on_saved", payload=True)


    # ── State Persistence ────────────────────────────────────────────────────

    def get_state(self) -> Dict[str, Any]:
        """Capture explicit internal state for correct restoration."""
        state = super().get_state()
        val = self._widget_core.get_port_value("filepath")
        if not val and hasattr(self.path_picker, 'get_path'):
            val = self.path_picker.get_path()
        state["path_content"] = str(val or "")
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        """Restore path state silently without triggering evaluation storms."""
        super().restore_state(state)
        content = state.get("path_content", "")
        with self._widget_core.suppress_signals():
            self._widget_core.apply_port_value("filepath", content)

    def cleanup(self) -> None:
        """Release resources safely."""
        self._auto_save_timer.stop()
        self.cancel_compute()
        self._btn_save.cleanup()
        super().cleanup()

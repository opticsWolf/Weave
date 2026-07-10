# -*- coding: utf-8 -*-
"""
Advanced Path Operations Node for Weave V6.
Consolidates Join, Split, Resolve Name, and Resolve Absolute functionality
into a single dynamic node with context-sensitive ports.
"""

from pathlib import Path
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtWidgets import QComboBox, QFormLayout

from weave.node.basenode import ActiveNode, VerticalSizePolicy
from weave.widgetcore import WidgetCore, PortRole
from weave.noderegistry import register_node
from weave.logger import get_logger

log = get_logger("AdvancedPathNode")

@register_node
class AdvancedPathNode(ActiveNode):
    """
    Advanced path manipulator that alters its inputs and outputs dynamically
    based on the selected operation mode.
    """

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Path"
    node_name:            ClassVar[Optional[str]]       = "Advanced Path Ops"
    node_description:     ClassVar[Optional[str]]       = "All-in-one node to join, split, and resolve file paths."
    node_tags:            ClassVar[Optional[List[str]]] = ["path", "join", "split", "resolve", "dynamic"]
    node_icon:            ClassVar[str]                 = "switch-2"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Path Operations", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # Track current mode for port reconstruction and avoid recursion
        self._current_mode = None
        self._active_in_ports: List[str] = []
        self._active_out_ports: List[str] = []

        # 1. Add initial graph ports
        self._rebuild_structure("Join")

        # 2. Build layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)  # CRITICAL: back-reference

        # 3. Create widgets, add to layout, register
        self._mode_combo = QComboBox()
        self._mode_combo.addItems(["Join", "Split", "Resolve Name", "Resolve Absolute"])
        self._mode_combo.currentTextChanged.connect(self._on_mode_changed)
        
        form.addRow("Operation:", self._mode_combo)

        # Register combo box as INTERNAL so its value reaches `compute()` automatically
        self._widget_core.register_widget(
            "mode", 
            self._mode_combo,
            role=PortRole.INTERNAL,
            datatype="string",
            default="Join",
            add_to_layout=False
        )

        # 4. Mount WidgetCore
        self.set_content_widget(self._widget_core)

        # 5. Patch proxy & structural sync
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()
            
        self.on_ui_change()

    def _on_mode_changed(self, mode: str) -> None:
        """Triggered when the user changes the combo box mode."""
        if self._current_mode == mode:
            return
            
        self._rebuild_structure(mode)
        self.on_ui_change() # Trigger graph dirty/eval and UI sizing updates

    def _rebuild_structure(self, mode: str) -> None:
        """Dynamically builds or tears down ports based on the current mode."""
        if getattr(self, '_current_mode', None) == mode:
            return
            
        self._current_mode = mode

        # Cleanly sever and remove previous dynamic input ports
        if hasattr(self, '_active_in_ports') and self._active_in_ports:
            self.remove_ports(self._active_in_ports, is_output=False)
            self._active_in_ports.clear()

        # Cleanly sever and remove previous dynamic output ports
        if hasattr(self, '_active_out_ports') and self._active_out_ports:
            self.remove_ports(self._active_out_ports, is_output=True)
            self._active_out_ports.clear()

        # Add ports dictated by the new mode
        if mode == "Join":
            self.add_input("folder", datatype="pathbase")
            self.add_input("filename", datatype="string")
            self._active_in_ports.extend(["folder", "filename"])
            
            self.add_output("path_out", datatype="filepath")
            self._active_out_ports.append("path_out")
            
        elif mode == "Split":
            self.add_input("path_in", datatype="filepath")
            self._active_in_ports.append("path_in")
            
            self.add_output("folder_out", datatype="dirpath")
            self.add_output("filename_out", datatype="string")
            self._active_out_ports.extend(["folder_out", "filename_out"])
            
        elif mode == "Resolve Name":
            self.add_input("path_in", datatype="filepath")
            self._active_in_ports.append("path_in")
            
            self.add_output("filename_out", datatype="string")
            self.add_output("stem", datatype="string")
            self.add_output("extension", datatype="string")
            self._active_out_ports.extend(["filename_out", "stem", "extension"])
            
        elif mode == "Resolve Absolute":
            self.add_input("path_in", datatype="pathbase")
            self._active_in_ports.append("path_in")
            
            self.add_output("path_out", datatype="pathbase")
            self._active_out_ports.append("path_out")

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Pure compute function. Calculates data safely outside the main thread context."""
        mode = inputs.get("mode", "Join")

        try:
            if mode == "Join":
                folder = inputs.get("folder")
                fname = inputs.get("filename")
                if not folder or not fname:
                    return {"path_out": None}
                
                base_path = folder if isinstance(folder, Path) else Path(str(folder))
                base_dir = base_path.parent if base_path.is_file() else base_path
                return {"path_out": base_dir / str(fname)}

            elif mode == "Split":
                p = inputs.get("path_in")
                if not p:
                    return {"folder_out": None, "filename_out": None}
                
                path_obj = p if isinstance(p, Path) else Path(str(p))
                folder = path_obj.parent
                filename = path_obj.name
                if not filename:
                    filename = path_obj.stem if path_obj.stem else ""
                return {"folder_out": folder, "filename_out": filename}

            elif mode == "Resolve Name":
                in_val = inputs.get("path_in")
                if not in_val:
                    return {"filename_out": None, "stem": None, "extension": None}
                
                p = in_val if isinstance(in_val, Path) else Path(str(in_val))
                name = p.name or p.parent.name
                stem = p.stem if p.stem else name
                suffix = p.suffix
                return {"filename_out": name, "stem": stem, "extension": suffix}

            elif mode == "Resolve Absolute":
                in_val = inputs.get("path_in")
                if not in_val:
                    return {"path_out": None}
                
                p = in_val if isinstance(in_val, Path) else Path(str(in_val))
                return {"path_out": p.resolve()}
                
        except Exception as exc:
            log.error(f"Error executing AdvancedPathNode ({mode}): {exc}")
            
        # Fallback empty return
        return {}

    def get_state(self) -> Dict[str, Any]:
        """R11.1: Capture dynamic structural metadata (the mode) for safe restoration."""
        state = super().get_state()
        state["mode_meta"] = self._widget_core.get_port_value("mode")
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        """R11.1 & R14.2: Rebuild graph ports first, then restore values silently."""
        # 1. Rebuild structure first before restoring values
        target_mode = state.get("mode_meta", "Join")
        if target_mode != self._current_mode:
            self._rebuild_structure(target_mode)

        # 2. Restore values silently (prevents eval storms & false undo history)
        with self._widget_core.suppress_signals():
            super().restore_state(state)
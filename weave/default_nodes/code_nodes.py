# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

code_nodes — Threaded Weave nodes wrapping :class:`CodeWidget`.
================================================================

Mirrors the structure of :mod:`markdown_nodes` and exposes four nodes:

* :class:`CodeDisplayNode`     — read-only syntax-highlighted viewer.
* :class:`CodeInputNode`       — editable code source node.
* :class:`CodeEditInputNode`   — bidirectional editor; upstream wins.
* :class:`CodeDiffNode`        — compares two strings and shows the
                                 unified diff in dual-gutter mode.

Each node embeds a :class:`CodeWidget` (a :class:`CompositeValueWidget`
subclass) so the panel mirror engine can clone via the widget's
``__mirror__`` contract and sync via its inherited USER ``value``
property — the same path :class:`MarkdownWidget` uses.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Signal, QObject, Slot, QTimer, QEvent
from PySide6.QtWidgets import QFormLayout, QPlainTextEdit

from weave.logger import get_logger
log = get_logger("CodeNodes")

try:
    from weave.default_widgets.code_widget import CodeWidget
except ImportError as e:
    log.warning("CodeWidget not found. Falling back to QPlainTextEdit. (Error: %s)", e)
    CodeWidget = None

try:
    from weave.default_widgets.code_widget import make_unified_diff
except ImportError as e:
    log.warning("make_unified_diff not found; using local difflib fallback. (Error: %s)", e)
    import difflib

    def make_unified_diff(  # type: ignore[no-redef]
        old: str,
        new: str,
        *,
        fromfile: str = "a",
        tofile: str = "b",
        n: int = 3,
        fromfiledate: str = "",
        tofiledate: str = "",
    ) -> str:
        diff_iter = difflib.unified_diff(
            old.splitlines(), new.splitlines(),
            fromfile=fromfile, tofile=tofile,
            fromfiledate=fromfiledate, tofiledate=tofiledate,
            n=n, lineterm="",
        )
        return "\n".join(diff_iter)

try:
    from weave.default_widgets.code_syntax.code_syntax_languages import (
        get_language, detect_language_from_filename
    )
except ImportError as e:
    log.warning("code_syntax_languages not found. Language auto-detection may fail. (Error: %s)", e)
    get_language = None
    detect_language_from_filename = None


from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import debounced
from weave.basenode import VerticalSizePolicy


def resolve_language(lang_hint: str, default: str) -> str:
    """Helper to resolve a language name or filename to a canonical language name."""
    if not lang_hint:
        return default
    if get_language is None or detect_language_from_filename is None:
        return lang_hint
        
    # Attempt filename detection first (e.g. "script.js")
    if "." in lang_hint:
        lang_obj = detect_language_from_filename(lang_hint)
        if lang_obj:
            return lang_obj.name
            
    # Attempt direct or alias lookup (e.g. "javascript" or "js")
    lang_obj = get_language(lang_hint)
    if lang_obj:
        return lang_obj.name
        
    return lang_hint


# ══════════════════════════════════════════════════════════════════════
# Node 1: Pure Viewer
# ══════════════════════════════════════════════════════════════════════
@register_node
class CodeDisplayNode(ThreadedNode):
    """Renders code with syntax highlighting in a read-only viewer."""

    display_updated = Signal(str)

    node_class:        ClassVar[str]                 = "Code"
    node_subclass:     ClassVar[str]                 = "Basic"
    node_name:         ClassVar[Optional[str]]       = "Code Display"
    node_description:  ClassVar[Optional[str]]       = "Renders code with syntax highlighting."
    node_tags:         ClassVar[List[str]]           = ["code", "syntax", "display", "threaded"]
    node_icon:         ClassVar[Optional[str]]       = "code"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    def __init__(
        self,
        title: str = "Code Display",
        language: str = "python",
        **kwargs: Any,
    ) -> None:
        """Initialize the code display node."""
        super().__init__(title=title, **kwargs)

        self._language = language

        self.add_input("code", datatype="string")
        self.add_input("language", datatype="string")
        
        # Passthrough output — mirrors MarkdownDisplayNode emitting "html".
        self.add_output("code", datatype="string")
        self.add_output("language", datatype="string")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        if CodeWidget is not None:
            self._display_widget = CodeWidget(mode='display', language=language)
        else:
            self._display_widget = QPlainTextEdit()
            self._display_widget.setReadOnly(True)
            self._display_widget.setLineWrapMode(QPlainTextEdit.LineWrapMode.NoWrap)

        form.addRow(self._display_widget)

        # Register as DISPLAY so we can update it from the main thread safely.
        self._widget_core.register_widget(
            "rendered_code",
            self._display_widget,
            role=PortRole.DISPLAY,
            default="",
            add_to_layout=False,
        )

        self.set_content_widget(self._widget_core)

        # R4.1 Step 5: Patch render proxy & styles (REQUIRED)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Pass code through; the widget itself does the highlighting."""
        try:
            if self.is_compute_cancelled():
                return {"code": "", "language": self._language}
            
            code = str(inputs.get("code", "") or "")
            lang_hint = str(inputs.get("language", "") or "")
            resolved_lang = resolve_language(lang_hint, self._language)

        except Exception as exc:
            log.error("Compute error in CodeDisplayNode: %s", exc)
            code = f"# Error: {exc}"
            resolved_lang = self._language

        # R9.5: Single canonical key; framework caches automatically.
        return {"code": code, "language": resolved_lang}

    def on_evaluate_finished(self) -> None:
        """Update the viewer with computed code on the main thread."""
        super().on_evaluate_finished()
        try:
            # R9.5: Retrieve from framework cache instead of manual dict key.
            code = self._get_cached_value("code") or ""
            resolved_lang = self._get_cached_value("language") or self._language

            # Sync language to the widget if it has changed
            if hasattr(self._display_widget, 'set_language') and self._language != resolved_lang:
                self._language = resolved_lang
                self._display_widget.set_language(resolved_lang)

            # V6 FIX: Use push_display for cosmetic UI states to bypass evaluation fence.
            # Routes through CodeWidget._write → CodeViewer.set_code, preserving syntax
            # highlighting and clearing any prior diff mode.
            self._widget_core.push_display("rendered_code", code)
            self.display_updated.emit(code)
        except RuntimeError:
            pass

    def cleanup(self) -> None:
        """Release resources and cancel pending computations."""
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════
# Node 2: Pure Source Editor
# ══════════════════════════════════════════════════════════════════════
@register_node
class CodeInputNode(ThreadedNode):
    """Interactive code editor acting as a graph source.

    Debouncing is declared on the binding (``debounced(100)``) — the
    framework handles typing-storm coalescing.  No local QTimer.
    """

    edit_changed = Signal(str)

    node_class:        ClassVar[str]                 = "Code"
    node_subclass:     ClassVar[str]                 = "Basic"
    node_name:         ClassVar[Optional[str]]       = "Code Input"
    node_description:  ClassVar[Optional[str]]       = "Editable code source node with syntax highlighting."
    node_tags:         ClassVar[List[str]]           = ["code", "edit", "source", "input"]
    node_icon:         ClassVar[Optional[str]]       = "code"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    def __init__(
        self,
        title: str = "Code Input",
        language: str = "python",
        **kwargs: Any,
    ) -> None:
        super().__init__(title=title, **kwargs)

        self._language = language

        self.add_input("language", datatype="string")
        self.add_output("code", datatype="string")
        self.add_output("language", datatype="string")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        if CodeWidget is not None:
            self._editor_widget = CodeWidget(mode='editor', language=language)
            self._editor_widget.installEventFilter(self)
            for child in self._editor_widget.findChildren(QObject):
                child.installEventFilter(self)
        else:
            self._editor_widget = QPlainTextEdit()
            self._editor_widget.setLineWrapMode(QPlainTextEdit.LineWrapMode.NoWrap)

        form.addRow(self._editor_widget)

        # V6 FIX: Decouple from Output Graph port using INTERNAL to prevent duplication.
        # CodeWidget exposes a USER `value` property (via CompositeValueWidget), so the
        # framework can read/write efficiently and dedup no-op writes — this is what
        # eliminates the round-trip storm that made the previous editor sluggish.
        self._widget_core.register_widget(
            "internal_code",
            self._editor_widget,
            role=PortRole.INTERNAL,
            default="",
            policy=debounced(100),
            add_to_layout=False,
        )

        self.set_content_widget(self._widget_core)

        # R4.1 Step 5: Patch render proxy & styles (REQUIRED)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

    def eventFilter(self, obj: QObject, event: QEvent) -> bool:
        """Force immediate proxy repaints on focus transitions."""
        is_editor = hasattr(self, '_editor_widget') and (
            obj is self._editor_widget
            or (isinstance(obj, QObject) and obj.parent() is self._editor_widget)
        )
        if is_editor and event.type() in (
            QEvent.Type.FocusIn, QEvent.Type.FocusOut,
            QEvent.Type.WindowActivate, QEvent.Type.WindowDeactivate,
        ):
            QTimer.singleShot(0, self._force_visual_update)

        if hasattr(super(), 'eventFilter'):
            return super().eventFilter(obj, event)
        return False

    @Slot()
    def _force_visual_update(self) -> None:
        if hasattr(self, 'update'):
            self.update()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            if self.is_compute_cancelled():
                return {"code": "", "language": self._language}

            # Pre-gathered value comes via the inputs dict.
            result_code = str(inputs.get("internal_code", ""))
            lang_hint = str(inputs.get("language", "") or "")
            resolved_lang = resolve_language(lang_hint, self._language)

        except Exception as exc:
            log.error("CodeInputNode compute error: %s", exc)
            result_code = ""
            resolved_lang = self._language

        return {"code": result_code, "language": resolved_lang}

    def on_evaluate_finished(self) -> None:
        """Apply language changes on the main UI thread."""
        super().on_evaluate_finished()
        try:
            resolved_lang = self._get_cached_value("language") or self._language
            if hasattr(self._editor_widget, 'set_language') and self._language != resolved_lang:
                self._language = resolved_lang
                self._editor_widget.set_language(resolved_lang)
        except RuntimeError:
            pass

    def get_state(self) -> Dict[str, Any]:
        """R14.1: Explicitly capture code state for custom widgets."""
        state = super().get_state()
        val = self._widget_core.get_port_value("internal_code")

        # Fallback to direct widget interrogation if WidgetCore lacks a
        # MirrorContract for the fallback widget type.
        if not val:
            if hasattr(self._editor_widget, 'get_code'):
                val = self._editor_widget.get_code()
            elif hasattr(self._editor_widget, 'toPlainText'):
                val = self._editor_widget.toPlainText()

        state["code_content"] = str(val or "")
        state["language"] = self._language
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        """R14.2: Restore code state silently."""
        super().restore_state(state)
        content = state.get("code_content", "")
        lang = state.get("language")
        if lang and hasattr(self._editor_widget, "set_language"):
            try:
                self._editor_widget.set_language(lang)
                self._language = lang
            except Exception as e:
                log.debug("set_language during restore failed: %s", e)

        with self._widget_core.suppress_signals():
            self._widget_core.apply_port_value("internal_code", content)

            # Direct fallback for safety if the custom widget lacks
            # write contracts via WidgetCore.
            if hasattr(self._editor_widget, 'set_code'):
                self._editor_widget.set_code(content)
            elif hasattr(self._editor_widget, 'setPlainText'):
                self._editor_widget.setPlainText(content)

    def cleanup(self) -> None:
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════
# Node 3: Bidirectional editor
# ══════════════════════════════════════════════════════════════════════
@register_node
class CodeEditInputNode(ThreadedNode):
    """Editable code that lets upstream overwrite local content."""

    edit_changed = Signal(str)

    node_class:        ClassVar[str]                 = "Code"
    node_subclass:     ClassVar[str]                 = "Basic"
    node_name:         ClassVar[Optional[str]]       = "Code Edit"
    node_description:  ClassVar[Optional[str]]       = "Editable code. Upstream input overwrites local content."
    node_tags:         ClassVar[List[str]]           = ["code", "edit", "input", "overwrite"]
    node_icon:         ClassVar[Optional[str]]       = "code"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    def __init__(
        self,
        title: str = "Code Edit (Input)",
        language: str = "python",
        **kwargs: Any,
    ) -> None:
        """Initialize the code edit node with explicit upstream sync."""
        super().__init__(title=title, **kwargs)

        self._language = language

        self.add_input("code_in", datatype="string")
        self.add_input("language", datatype="string")
        
        self.add_output("code_out", datatype="string")
        self.add_output("language", datatype="string")

        # 2. Build layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Create widgets & register with WidgetCore
        if CodeWidget is not None:
            self._editor_widget = CodeWidget(mode='editor', language=language)
            self._editor_widget.installEventFilter(self)
            for child in self._editor_widget.findChildren(QObject):
                child.installEventFilter(self)
        else:
            self._editor_widget = QPlainTextEdit()
            self._editor_widget.setLineWrapMode(QPlainTextEdit.LineWrapMode.NoWrap)

        form.addRow(self._editor_widget)

        # V6 FIX: INTERNAL role ensures local edits feed `inputs` safely before compute.
        self._widget_core.register_widget(
            "internal_code",
            self._editor_widget,
            role=PortRole.INTERNAL,
            default="",
            policy=debounced(100),
            add_to_layout=False,
        )

        # 4. Mount
        self.set_content_widget(self._widget_core)

        # 5. Patch render proxy & styles (R4.1 Step 5 - REQUIRED)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        # State tracking for upstream overwrite logic
        self._last_input_val: Optional[str] = None
        self._pending_overwrite: Optional[str] = None

    def eventFilter(self, obj: QObject, event: QEvent) -> bool:
        """Force immediate proxy repaints on focus transitions."""
        is_editor = hasattr(self, '_editor_widget') and (
            obj is self._editor_widget
            or (isinstance(obj, QObject) and obj.parent() is self._editor_widget)
        )
        if is_editor and event.type() in (
            QEvent.Type.FocusIn, QEvent.Type.FocusOut,
            QEvent.Type.WindowActivate, QEvent.Type.WindowDeactivate,
        ):
            QTimer.singleShot(0, self._force_visual_update)

        if hasattr(super(), 'eventFilter'):
            return super().eventFilter(obj, event)
        return False

    @Slot()
    def _force_visual_update(self) -> None:
        """Yield to event loop and force a repaint."""
        if hasattr(self, 'update'):
            self.update()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Handle upstream overwrites or local widget edits in the thread pool."""
        try:
            if self.is_compute_cancelled():
                return {"code_out": "", "language": self._language}

            incoming = inputs.get("code_in")
            lang_hint = str(inputs.get("language", "") or "")
            resolved_lang = resolve_language(lang_hint, self._language)

            # Upstream change wins — schedule overwrite for main-thread application.
            if incoming is not None and incoming != self._last_input_val:
                self._last_input_val = incoming
                self._pending_overwrite = incoming
                return {"code_out": incoming, "language": resolved_lang}

            # Otherwise reflect local edits from the widget.
            # V6 FIX: Read strictly from `inputs` (Thread safe approach)
            result_code = str(inputs.get("internal_code", ""))
            return {"code_out": result_code, "language": resolved_lang}

        except Exception as exc:
            log.error("CodeEditInputNode error: %s", exc)
            return {"code_out": "", "language": self._language}

    def on_evaluate_finished(self) -> None:
        """Apply pending upstream overwrites on the main UI thread (R9.6)."""
        super().on_evaluate_finished()  # MUST be first per R9.6

        try:
            resolved_lang = self._get_cached_value("language") or self._language
            if hasattr(self._editor_widget, 'set_language') and self._language != resolved_lang:
                self._language = resolved_lang
                self._editor_widget.set_language(resolved_lang)

            if self._pending_overwrite is not None:
                new_text = self._pending_overwrite
                self._pending_overwrite = None

                # V6 FIX: Target the bound internal widget so the UI
                # reflects the overwritten text. CompositeValueWidget's
                # set_value path blocks inner signals during the write,
                # so this does NOT re-trigger the editor's textChanged.
                self._widget_core.apply_port_value("internal_code", new_text)

        except Exception as e:
            log.error("Sync error in CodeEditInputNode: %s", e)

    def get_state(self) -> Dict[str, Any]:
        """R14.1: Explicitly capture code state for custom widgets."""
        state = super().get_state()
        val = self._widget_core.get_port_value("internal_code")

        if not val:
            if hasattr(self._editor_widget, 'get_code'):
                val = self._editor_widget.get_code()
            elif hasattr(self._editor_widget, 'toPlainText'):
                val = self._editor_widget.toPlainText()

        state["code_content"] = str(val or "")
        state["language"] = self._language
        state["last_input_val"] = self._last_input_val
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        """R14.2: Restore code state silently."""
        super().restore_state(state)
        content = state.get("code_content", "")
        self._last_input_val = state.get("last_input_val")

        lang = state.get("language")
        if lang and hasattr(self._editor_widget, "set_language"):
            try:
                self._editor_widget.set_language(lang)
                self._language = lang
            except Exception as e:
                log.debug("set_language during restore failed: %s", e)

        with self._widget_core.suppress_signals():
            self._widget_core.apply_port_value("internal_code", content)

            if hasattr(self._editor_widget, 'set_code'):
                self._editor_widget.set_code(content)
            elif hasattr(self._editor_widget, 'setPlainText'):
                self._editor_widget.setPlainText(content)

    def cleanup(self) -> None:
        """Release resources and cancel pending computations (R15.1)."""
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════
# Node 4: Diff viewer (compute unified diff between two strings)
# ══════════════════════════════════════════════════════════════════════
@register_node
class CodeDiffNode(ThreadedNode):
    """Compute and display a unified diff between two strings.

    Inputs ``old`` and ``new`` are diffed via :func:`make_unified_diff`
    in :meth:`compute`. The resulting unified-diff text is rendered in
    a :class:`CodeWidget` operating in ``diff`` mode (dual gutter plus
    +/- background tinting), and is also exposed as the ``diff``
    output port for downstream consumers.

    Constructor knobs match :func:`make_unified_diff`:

    * ``language``       — used by the highlighter to colourise the
                           non-prefix body of each diff line
    * ``fromfile`` /
      ``tofile``         — labels written into the diff header
    * ``context_lines``  — number of context lines (``n=`` in difflib)
    """

    diff_updated = Signal(str)

    node_class:        ClassVar[str]                 = "Code"
    node_subclass:     ClassVar[str]                 = "Basic"
    node_name:         ClassVar[Optional[str]]       = "Code Diff"
    node_description:  ClassVar[Optional[str]]       = "Compute and display a unified diff of two strings."
    node_tags:         ClassVar[List[str]]           = ["code", "diff", "compare", "display", "threaded"]
    node_icon:         ClassVar[Optional[str]]       = "code"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    def __init__(
        self,
        title: str = "Code Diff",
        language: str = "python",
        fromfile: str = "before",
        tofile: str = "after",
        context_lines: int = 3,
        **kwargs: Any,
    ) -> None:
        """Initialize the code-diff node."""
        super().__init__(title=title, **kwargs)

        self._language = language
        self._fromfile = fromfile
        self._tofile = tofile
        self._context_lines = max(0, int(context_lines))

        self.add_input("old", datatype="string")
        self.add_input("new", datatype="string")
        self.add_input("language", datatype="string")
        
        self.add_output("diff", datatype="string")
        self.add_output("language", datatype="string")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        if CodeWidget is not None:
            # Diff mode → CodeWidget._write routes to set_diff_text on
            # the inner CodeViewer, giving dual gutter + +/- tinting.
            self._display_widget = CodeWidget(mode='diff', language=language)
        else:
            self._display_widget = QPlainTextEdit()
            self._display_widget.setReadOnly(True)
            self._display_widget.setLineWrapMode(QPlainTextEdit.LineWrapMode.NoWrap)

        form.addRow(self._display_widget)

        # Register as DISPLAY so we can update it from the main thread safely.
        self._widget_core.register_widget(
            "rendered_diff",
            self._display_widget,
            role=PortRole.DISPLAY,
            default="",
            add_to_layout=False,
        )

        self.set_content_widget(self._widget_core)

        # R4.1 Step 5: Patch render proxy & styles (REQUIRED)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Build a unified diff in the thread pool."""
        try:
            if self.is_compute_cancelled():
                return {"diff": "", "language": self._language}

            old = str(inputs.get("old", "") or "")
            new = str(inputs.get("new", "") or "")
            
            lang_hint = str(inputs.get("language", "") or "")
            resolved_lang = resolve_language(lang_hint, self._language)

            try:
                diff = make_unified_diff(
                    old, new,
                    fromfile=self._fromfile,
                    tofile=self._tofile,
                    n=self._context_lines,
                )
            except Exception as e:
                log.error("Diff computation failed: %s", e)
                diff = f"# Diff error: {e}"

        except Exception as exc:
            log.error("Compute error in CodeDiffNode: %s", exc)
            diff = f"# Error: {exc}"
            resolved_lang = self._language

        # R9.5: Single canonical key; framework caches automatically.
        return {"diff": diff, "language": resolved_lang}

    def on_evaluate_finished(self) -> None:
        """Push the computed diff into the viewer on the main thread."""
        super().on_evaluate_finished()
        try:
            diff = self._get_cached_value("diff") or ""
            resolved_lang = self._get_cached_value("language") or self._language

            if hasattr(self._display_widget, 'set_language') and self._language != resolved_lang:
                self._language = resolved_lang
                self._display_widget.set_language(resolved_lang)

            # V6 FIX: Use push_display for cosmetic UI states. CodeWidget
            # is in 'diff' mode so _write routes to set_diff_text →
            # diff gutter + tinting.
            self._widget_core.push_display("rendered_diff", diff)
            self.diff_updated.emit(diff)
        except RuntimeError:
            pass

    def get_state(self) -> Dict[str, Any]:
        """R14.1: Persist diff configuration."""
        state = super().get_state()
        state["language"] = self._language
        state["fromfile"] = self._fromfile
        state["tofile"] = self._tofile
        state["context_lines"] = self._context_lines
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        """R14.2: Restore diff configuration."""
        super().restore_state(state)
        self._language = state.get("language", self._language)
        self._fromfile = state.get("fromfile", self._fromfile)
        self._tofile = state.get("tofile", self._tofile)
        self._context_lines = int(state.get("context_lines", self._context_lines))

        if self._language and hasattr(self._display_widget, "set_language"):
            try:
                self._display_widget.set_language(self._language)
            except Exception as e:
                log.debug("set_language during restore failed: %s", e)

    def cleanup(self) -> None:
        """Release resources and cancel pending computations."""
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()
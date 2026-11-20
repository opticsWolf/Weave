# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: AGPL-3.0-only

paths.py
--------
File and folder path sources, and nodes that join, split and resolve
paths.

Declarative nodes (``docs/DECLARATIVE_NODES.md``): this module imports
no Qt.  The canvas renders the controls (a path field with the system's
file dialog); the same definitions run headless via
``weave.spec.headless``.
"""
from __future__ import annotations

from pathlib import Path as FsPath
from typing import Any, ClassVar, Dict, List, Optional

from weave.engine.enums import VerticalSizePolicy
from weave.logger import get_logger
from weave.registry import register_node
from weave.spec import (ComputeContext, Execution, Input, NodeDef, Output,
                        Path)

log = get_logger("PathInputNodes")


def _picked(val: Any) -> Optional[FsPath]:
    """The path typed or picked, or ``None`` while the field is empty."""
    return FsPath(str(val)) if val and str(val).strip() else None


def _as_path(val: Any) -> FsPath:
    return val if isinstance(val, FsPath) else FsPath(str(val))


@register_node
class FilePathInputNode(NodeDef):
    """Source node emitting a file path picked in a path field."""

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Path"
    node_name:            ClassVar[Optional[str]]       = "File Path"
    node_description:     ClassVar[Optional[str]]       = "Single file path source with native browse dialog"
    node_tags:            ClassVar[Optional[List[str]]] = ["path", "file", "input", "primitive"]
    node_icon:            ClassVar[str]                 = "file-import"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    outputs = (Output("path", "filepath"),)
    controls = (Path("internal_path", "Path", mode="file"),)

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        return {"path": _picked(inputs.get("internal_path"))}


@register_node
class FolderPathInputNode(NodeDef):
    """Source node emitting a directory path picked in a path field."""

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Path"
    node_name:            ClassVar[Optional[str]]       = "Folder Path"
    node_description:     ClassVar[Optional[str]]       = "Single directory path source with native browse dialog"
    node_tags:            ClassVar[Optional[List[str]]] = ["path", "folder", "directory", "input", "primitive"]
    node_icon:            ClassVar[str]                 = "folder-open"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    outputs = (Output("path", "dirpath"),)
    controls = (Path("internal_path", "Path", mode="folder"),)

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        return {"path": _picked(inputs.get("internal_path"))}


@register_node
class PathJoinNode(NodeDef):
    """Combines a base path and a string filename into a full path."""

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "Path"
    node_name:         ClassVar[Optional[str]]       = "Join Path"
    node_description:  ClassVar[Optional[str]]       = "Joins a base path and a file name into a new path. Automatically extracts parent folder if a file path is provided."
    node_tags:         ClassVar[List[str]]           = ["path", "join", "filename", "concat", "utility"]
    node_icon:         ClassVar[str]                 = "arrows-join"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    execution = Execution.THREADED
    # "pathbase" also takes a file path or a folder path (the port
    # registry's type inheritance).
    inputs = (Input("folder", "pathbase"), Input("filename", "string"))
    outputs = (Output("path_out", "filepath"),)

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        try:
            folder, fname = inputs.get("folder"), inputs.get("filename")
            if not folder or not fname:
                return {"path_out": None}
            base = _as_path(folder)
            # An existing file stands for its folder.
            base_dir = base.parent if base.is_file() else base
            return {"path_out": base_dir / str(fname)}
        except Exception as exc:
            log.error(f"Error joining path: {exc}")
            return {"path_out": None}


@register_node
class PathSplitNode(NodeDef):
    """Splits a path into its parent directory and filename components."""

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "Path"
    node_name:         ClassVar[Optional[str]]       = "Split Path"
    node_description:  ClassVar[Optional[str]]       = "Separates a full path into its parent folder and filename components."
    node_tags:         ClassVar[List[str]]           = ["path", "split", "folder", "filename", "utility"]
    node_icon:         ClassVar[str]                 = "arrows-split"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    execution = Execution.THREADED
    inputs = (Input("path_in", "filepath"),)
    outputs = (Output("folder", "dirpath"), Output("filename", "string"))

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        try:
            p = inputs.get("path_in")
            if p is None:
                return {"folder": None, "filename": None}
            path_obj = _as_path(p)
            # A path ending in a separator, or a root, has no name.
            filename = path_obj.name or path_obj.stem or ""
            return {"folder": path_obj.parent, "filename": filename}
        except Exception as exc:
            log.error(f"Error splitting path: {exc}")
            return {"folder": None, "filename": None}


@register_node
class FileNameResolverNode(NodeDef):
    """Extracts the filename, stem, and file extension from a given path."""

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "Path"
    node_name:         ClassVar[Optional[str]]       = "File Name Resolver"
    node_description:  ClassVar[Optional[str]]       = "Parses a path into its filename, stem (no extension), and suffix components."
    node_tags:         ClassVar[List[str]]           = ["path", "filename", "resolver", "string", "utility"]
    node_icon:         ClassVar[str]                 = "file-dots"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    execution = Execution.THREADED
    inputs = (Input("path_in", "filepath"),)
    outputs = (Output("filename", "string"), Output("stem", "string"), Output("extension", "string"))

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        try:
            in_val = inputs.get("path_in")
            if in_val is None:
                return {"filename": None, "stem": None, "extension": None}
            p = _as_path(in_val)
            # A trailing separator or a root: the parent's name.
            name = p.name or p.parent.name
            return {"filename": name, "stem": p.stem or name, "extension": p.suffix}
        except Exception as exc:
            log.error(f"Error resolving filename: {exc}")
            return {"filename": None, "stem": None, "extension": None}


@register_node
class PathResolverNode(NodeDef):
    """Resolve any incoming Path to its absolute filesystem form."""

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "Path"
    node_name:         ClassVar[Optional[str]]       = "Path Resolver"
    node_description:  ClassVar[Optional[str]]       = "Resolves relative paths to absolute paths"
    node_tags:         ClassVar[List[str]]           = ["path", "resolve", "absolute", "utility"]
    node_icon:         ClassVar[str]                 = "folder-question"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    execution = Execution.THREADED
    inputs = (Input("path_in", "pathbase"),)
    outputs = (Output("path_out", "pathbase"),)

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        try:
            in_val = inputs.get("path_in")
            if in_val is None:
                return {"path_out": None}
            return {"path_out": _as_path(in_val).resolve()}
        except Exception as exc:
            log.error(f"Error resolving path: {exc}")
            return {"path_out": None}
